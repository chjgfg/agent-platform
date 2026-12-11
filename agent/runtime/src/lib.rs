use std::{path::Path, time::Duration};

use ed25519_dalek::SigningKey;
use platform_agent_sdk::{
    AgentClient, AgentContext, AgentError, AgentHandler, AgentResult, CancellationToken,
    ResultStatus, SignedReceipt, ToolRegistry, UsageSummary,
};
use tokio::time::{sleep, timeout};

mod journal;
use journal::{CheckpointDecision, RunJournal, StartDecision};
pub mod model_agent;
pub use model_agent::ModelAgent;

#[cfg(test)]
mod outcome_tests;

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
            // 先打开持久运行账本，轮询前就具备登记执行和保存回执的能力。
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
            // 先投递已保存的原结果，再接新任务；投递失败只重传回执，不重跑 Handler。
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
        // 执行前先登记唯一 execution_id；同一代次的旧记录不能直接当成一份新任务。
        match self.journal.begin(&task).await? {
            StartDecision::AlreadyDelivered => return Ok(()),
            StartDecision::Uncertain => {
                return Err(AgentError::ExecutionUncertain(task.execution_id));
            }
            StartDecision::Execute => {}
        }
        // 新代次只有业务输入摘要相同才能恢复旧进度；输入改变则留待核对。
        let checkpoint = self.journal.checkpoint_for_retry(&task).await?;
        if let CheckpointDecision::ReviewRequired { execution_id } = &checkpoint {
            // 旧进度或变化后的业务输入不能被当作“没有检查点”而自动重做。
            self.journal.mark_uncertain(&task.execution_id).await?;
            tracing::warn!(previous_execution = %execution_id, execution_id = %task.execution_id, "检查点缺少可验证业务摘要或输入已变化，需要人工核对");
            return Ok(());
        }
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
                CheckpointDecision::Resume(saved) => {
                    self.handler.resume(task.clone(), context, saved).await
                }
                CheckpointDecision::StartFresh => self.handler.handle(task.clone(), context).await,
                CheckpointDecision::ReviewRequired { .. } => {
                    unreachable!("待核对检查点已在业务开始前处理")
                }
            }
        };
        tokio::pin!(work);
        // 心跳与业务 Future 同时推进，不重新创建业务请求；漏过的心跳跳过以免集中补发。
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
            Err(AgentError::ExecutionUncertain(_)) => {
                // 模型或工具可能已产生费用/副作用；没有证据时不能提交确定失败的回执。
                self.journal.mark_uncertain(&task.execution_id).await?;
                tracing::warn!(execution_id = %task.execution_id, "业务结果不确定，保留检查点等待核对，不重做或提交失败回执");
                return Ok(());
            }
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
        // 先签名并持久保存完整回执，再尝试网络提交；进程退出后可以重传同一份结果。
        let receipt = SignedReceipt::sign(&task, &result, &self.signing_key)?;
        self.journal.stage(&task, &result, &receipt).await?;
        if lease_lost {
            return Err(AgentError::ExecutionUncertain(task.execution_id.clone()));
        }
        Ok(())
    }

    async fn deliver_pending(&self) -> Result<bool, AgentError> {
        // 没有发件箱记录才返回 false，让外层继续轮询；读取账本失败不能冒充没有待发结果。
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

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use platform_agent_sdk::{TaskInput, async_trait};
    use std::{
        format,
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct CountHandler(Arc<AtomicUsize>);

    #[async_trait]
    impl AgentHandler for CountHandler {
        async fn handle(&self, _: TaskInput, _: AgentContext) -> Result<AgentResult, AgentError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("输入不匹配时绝不能从头执行业务");
        }
    }

    #[tokio::test]
    async fn changed_business_checkpoint_never_falls_back_to_handler() {
        let path = PathBuf::from("target/runtime-checkpoint-tests")
            .join(format!(
                "review-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ))
            .join("runtime.sqlite");
        let mut first = TaskInput {
            platform_domain: "checkpoint.test".to_owned(),
            input_sha256: String::new(),
            task_id: "task".to_owned(),
            task_version_id: "v1".to_owned(),
            step_id: "step".to_owned(),
            execution_id: "old".to_owned(),
            attempt: 1,
            goal: "原业务输入".to_owned(),
            input_files: Vec::new(),
            output_requirements: serde_json::json!({}),
            feedback: None,
            model_access: None,
            tool_permissions: Vec::new(),
        };
        first.input_sha256 = first.calculate_input_sha256().unwrap();
        let journal = RunJournal::open(&path).await.unwrap();
        journal.begin(&first).await.unwrap();
        journal
            .checkpoint_writer(&first)
            .save(serde_json::json!({"next":2}))
            .await
            .unwrap();
        let mut changed = first.clone();
        changed.execution_id = "new".to_owned();
        changed.attempt = 2;
        changed.goal = "变化后的业务输入".to_owned();
        changed.input_sha256 = changed.calculate_input_sha256().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        // 故意不启动 HTTP 服务：待核对分支必须在任何业务处理及外部请求之前结束。
        let client = AgentClient::new(
            "http://127.0.0.1:1",
            "agent",
            "test-token",
            "checkpoint.test",
        )
        .unwrap();
        let runtime = AgentRuntime::open(
            client,
            CountHandler(calls.clone()),
            SigningKey::from_bytes(&[1; 32]),
            &path,
        )
        .await
        .unwrap();
        runtime.handle_once(changed.clone()).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            runtime.journal.begin(&changed).await.unwrap(),
            StartDecision::Uncertain
        );
        assert!(runtime.journal.pending().await.unwrap().is_none());
        println!("review gate evidence={}", path.display());
    }
}
