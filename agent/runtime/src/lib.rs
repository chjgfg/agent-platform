use std::{path::Path, time::Duration};

use ed25519_dalek::SigningKey;
use platform_agent_sdk::{
    AgentClient, AgentContext, AgentError, AgentHandler, AgentResult, CancellationToken,
    ResultStatus, SignedReceipt, ToolRegistry, UsageSummary,
};
use tokio::time::{sleep, timeout};

mod journal;
use journal::{RunJournal, StartDecision};

/// 平台 Agent 的通用执行循环。业务 Agent 只实现 AgentHandler，不需要重复编写轮询、签名和重试。
pub struct AgentRuntime<H> {
    client: AgentClient,
    handler: H,
    signing_key: SigningKey,
    poll_interval: Duration,
    journal: RunJournal,
    tools: ToolRegistry,
}

impl<H> AgentRuntime<H>
where
    H: AgentHandler,
{
    pub async fn open(
        client: AgentClient,
        handler: H,
        signing_key: SigningKey,
        journal_path: &Path,
    ) -> Result<Self, AgentError> {
        Ok(Self {
            client,
            handler,
            signing_key,
            poll_interval: Duration::from_secs(2),
            journal: RunJournal::open(journal_path).await?,
            tools: ToolRegistry::default(),
        })
    }

    pub fn with_poll_interval(mut self, poll_interval: Duration) -> Self {
        self.poll_interval = poll_interval;
        self
    }

    /// 注入 Agent 自己实现的工具；能否调用仍由任务快照中的平台授权决定。
    pub fn with_tools(mut self, tools: ToolRegistry) -> Self {
        self.tools = tools;
        self
    }

    pub async fn run(self) -> Result<(), AgentError> {
        // running 记录没有完整回执，重启后无法知道业务是否产生了外部副作用。
        if let Some(execution_id) = self.journal.uncertain_run().await? {
            // 不重做旧 execution_id；仍允许等待平台人工核对后发出新代次。
            tracing::warn!(%execution_id, "存在待人工核对的旧执行，将只接受平台发放的新执行代次");
        }
        loop {
            if self.deliver_pending().await? {
                continue;
            }
            match self.client.poll_task().await {
                Ok(Some(task)) => self.handle_once(task).await?,
                Ok(None) | Err(AgentError::Network(_)) => sleep(self.poll_interval).await,
                Err(AgentError::Http { status, .. }) if status.is_server_error() => {
                    sleep(self.poll_interval).await
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn handle_once(&self, task: platform_agent_sdk::TaskInput) -> Result<(), AgentError> {
        match self.journal.begin(&task).await? {
            StartDecision::AlreadyDelivered => return Ok(()),
            StartDecision::Uncertain => {
                return Err(AgentError::ExecutionUncertain(task.execution_id));
            }
            StartDecision::Execute => {}
        }
        let checkpoint = self.journal.checkpoint_for_retry(&task).await?;
        let cancellation = CancellationToken::new();
        let context = AgentContext {
            files: self.client.file_client(),
            model: task
                .model_access
                .clone()
                .map(|access| self.client.model_client(access)),
            tools: self.tools.clone(),
            task: task.clone(),
            cancellation: cancellation.clone(),
            checkpoints: self.journal.checkpoint_writer(&task),
        };
        // 旧 execution_id 绝不重进 Handler；新代次只有在输入完全一致且实现 resume 时才续跑。
        let work = async {
            match checkpoint {
                Some(saved) => self.handler.resume(task.clone(), context, saved).await,
                None => self.handler.handle(task.clone(), context).await,
            }
        };
        tokio::pin!(work);
        let mut heartbeat = tokio::time::interval(Duration::from_secs(30));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut lease_lost = false;
        let mut cancellation_requested = false;
        // 心跳失败不重建 Handler。已发出的外部请求可能仍在执行，先收集结果并落账。
        let outcome = loop {
            tokio::select! {
                result = &mut work => break result,
                _ = heartbeat.tick(), if !lease_lost => {
                    match self.client.heartbeat(&task.execution_id).await {
                        Ok(response) if response.cancellation_requested => {
                            // 后端已将执行标为 Unknown；通知 Handler 在安全边界停止。
                            cancellation.cancel();
                            cancellation_requested = true;
                            break Err(AgentError::ExecutionUncertain(task.execution_id.clone()));
                        }
                        Ok(_) | Err(AgentError::Network(_)) => {}
                        Err(AgentError::Http { status, .. }) if status.is_server_error() => {}
                        Err(_) => lease_lost = true,
                    }
                }
            }
        };
        if cancellation_requested {
            // 给 Agent 清理本地资源的时间；不提交结果，也不自动重复可能已发生的副作用。
            let stopped = timeout(Duration::from_secs(30), &mut work).await.is_ok();
            self.journal.mark_uncertain(&task.execution_id).await?;
            if !stopped {
                tracing::warn!(execution_id = %task.execution_id, "Agent 未在 30 秒内响应取消，执行保留为待核对");
            }
            return Ok(());
        }
        let result = match outcome {
            Ok(result) => result,
            Err(_) => AgentResult {
                status: ResultStatus::Failed,
                summary: "Agent 处理失败，需要通过执行记录核对；未自动重做业务".to_owned(),
                artifacts: Vec::new(),
                usage: UsageSummary {
                    usage_status: "unknown".to_owned(),
                    ..UsageSummary::default()
                },
            },
        };
        let receipt = SignedReceipt::sign(&task, &result, &self.signing_key)?;
        self.journal.stage(&task, &result, &receipt).await?;
        if lease_lost {
            return Err(AgentError::ExecutionUncertain(task.execution_id.clone()));
        }
        Ok(())
    }

    async fn deliver_pending(&self) -> Result<bool, AgentError> {
        let Some(pending) = self.journal.pending().await? else {
            return Ok(false);
        };
        match self
            .client
            .submit_result(&pending.task, &pending.result, &pending.receipt)
            .await
        {
            Ok(()) => self.journal.delivered(&pending.task.execution_id).await?,
            Err(AgentError::Network(_)) => {
                // 网络故障仅重传持久化回执，保留相同 request_id。
                sleep(self.poll_interval).await;
            }
            Err(AgentError::Http { status, .. }) if status.is_server_error() => {
                // 服务暂时不可用也只重传同一回执，不进入 Handler。
                sleep(self.poll_interval).await;
            }
            Err(AgentError::Http { status, .. }) if status.as_u16() == 409 => {
                // 平台明确拒绝旧回执时停止重传，留下账本供人工检查。
                self.journal
                    .mark_uncertain(&pending.task.execution_id)
                    .await?;
                tracing::warn!(execution_id = %pending.task.execution_id, "平台拒绝执行回执，已保留待核对状态");
            }
            Err(error) => return Err(error),
        }
        Ok(true)
    }
}
