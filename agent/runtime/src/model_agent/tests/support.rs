use super::server::Server;
use crate::{
    journal::{CheckpointDecision, RunJournal},
    outcome_tests::{journal_path, task},
};
use platform_agent_sdk::{
    AgentClient, AgentContext, AgentError, AgentTool, CancellationToken, CheckpointWriter,
    ModelAccess, TaskInput, ToolDefinition, ToolPermission, ToolRegistry, async_trait,
};
use serde_json::{Value, json};
use std::{
    format,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

/// 在指定阶段模拟写入失败；成功保存仍经过正式账本的作用域和大小门。
pub(super) struct Writer {
    pub inner: Arc<dyn CheckpointWriter>,
    pub saved: Mutex<Vec<Value>>,
    pub fail_phase: Mutex<Option<&'static str>>,
}

#[async_trait]
impl CheckpointWriter for Writer {
    async fn save(&self, value: Value) -> Result<(), AgentError> {
        // 指定阶段先注入故障；成功分支仍经过正式账本写入器，避免内存夹具绕开持久化约束。
        let phase = value["phase"]["phase"].as_str();
        if phase == *self.fail_phase.lock().unwrap() {
            return Err(AgentError::Journal("明确注入的落盘故障".to_owned()));
        }
        self.inner.save(value.clone()).await?;
        self.saved.lock().unwrap().push(value);
        Ok(())
    }
}

pub(super) struct CountTool(pub Arc<AtomicUsize>);
#[async_trait]
impl AgentTool for CountTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            tool_key: "count".to_owned(),
            description: "本机确定性计数".to_owned(),
            permission_level: "read".to_owned(),
            input_schema: json!({"type":"object", "additionalProperties":false}),
        }
    }
    async fn execute(&self, _: Value) -> Result<Value, AgentError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"count":1}))
    }
}

pub(super) fn reply(calls: Vec<Value>) -> Value {
    json!({"content":"已完成公开报告", "tool_calls":calls,
        "usage":{"input_tokens":10,"output_tokens":3,"usage_status":"pending_reconciliation"}})
}

pub(super) fn tool(id: &str) -> Value {
    json!({"id":id,"name":"count","arguments":"{}"})
}

pub(super) struct Fixture {
    pub server: Server,
    pub context: AgentContext,
    pub writer: Arc<Writer>,
    pub journal: RunJournal,
    pub effects: Arc<AtomicUsize>,
}

impl Fixture {
    pub async fn new(replies: Vec<Value>) -> Self {
        let server = Server::start(replies).await;
        let client = AgentClient::new(
            &server.base,
            "agent",
            "fixture-platform-access",
            "model-agent.test",
        )
        .unwrap();
        let mut task = task();
        task.model_access = Some(ModelAccess {
            execution_id: task.execution_id.clone(),
            logical_model: "text".to_owned(),
            call_url: format!("{}/chat", server.base),
            access_token: "fixture-model-access".to_owned(),
            expires_at: None,
        });
        let effects = Arc::new(AtomicUsize::new(0));
        let implementation = CountTool(effects.clone());
        let definition = implementation.definition();
        task.tool_permissions.push(ToolPermission {
            tool_key: definition.tool_key,
            permission_level: definition.permission_level,
            input_schema: definition.input_schema,
        });
        task.input_sha256 = task.calculate_input_sha256().unwrap();
        let mut tools = ToolRegistry::default();
        tools.register(implementation).unwrap();
        let journal = RunJournal::open(&journal_path("flow")).await.unwrap();
        journal.begin(&task).await.unwrap();
        let writer = Arc::new(Writer {
            inner: journal.checkpoint_writer(&task),
            saved: Mutex::new(Vec::new()),
            fail_phase: Mutex::new(None),
        });
        let context = AgentContext {
            task: task.clone(),
            files: client.file_client(),
            model: task
                .model_access
                .clone()
                .map(|access| client.model_client(access)),
            tools,
            cancellation: CancellationToken::new(),
            checkpoints: writer.clone(),
        };
        Self {
            server,
            context,
            writer,
            journal,
            effects,
        }
    }

    pub fn task(&self) -> TaskInput {
        self.context.task.clone()
    }
    pub fn counts(&self) -> (usize, usize, usize) {
        // 同时返回模型请求、工具效果和上传次数，让每项恢复断言都能核对真实动作是否重复。
        (
            self.server.traffic.requests.lock().unwrap().len(),
            self.effects.load(Ordering::SeqCst),
            self.server.traffic.uploads.lock().unwrap().len(),
        )
    }
    /// 新代次从磁盘读正式业务摘要匹配的检查点，不直接把内存副本当恢复证据。
    pub async fn retry(&self) -> (AgentContext, Value) {
        let mut context = self.context.clone();
        context.task.execution_id.push_str("-retry");
        context.task.attempt += 1;
        let access = context.task.model_access.as_mut().unwrap();
        access.execution_id = context.task.execution_id.clone();
        let client = AgentClient::new(
            &self.server.base,
            "agent",
            "fixture-platform-access",
            "model-agent.test",
        )
        .unwrap();
        context.model = Some(client.model_client(access.clone()));
        context.task.input_sha256 = context.task.calculate_input_sha256().unwrap();
        let CheckpointDecision::Resume(saved) = self
            .journal
            .checkpoint_for_retry(&context.task)
            .await
            .unwrap()
        else {
            panic!("必须实际读到上一代次检查点");
        };
        self.journal.begin(&context.task).await.unwrap();
        context.checkpoints = self.journal.checkpoint_writer(&context.task);
        (context, saved)
    }
}
