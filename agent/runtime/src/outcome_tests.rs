//! 不确定的外部结果不能伪装成已确认失败，更不能自动提交失败回执。
use super::*;
use platform_agent_sdk::{TaskInput, async_trait};
use std::{
    format,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

static JOURNAL_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct UncertainHandler;

#[async_trait]
impl AgentHandler for UncertainHandler {
    async fn handle(&self, task: TaskInput, _: AgentContext) -> Result<AgentResult, AgentError> {
        // 模拟模型或工具已经开始，但本机没有拿到可确认的结果。
        Err(AgentError::ExecutionUncertain(task.execution_id))
    }
}

pub(super) fn task() -> TaskInput {
    let mut task = TaskInput {
        platform_domain: "model-agent.test".to_owned(),
        input_sha256: String::new(),
        task_id: "task".to_owned(),
        task_version_id: "version".to_owned(),
        step_id: "step".to_owned(),
        execution_id: "execution".to_owned(),
        attempt: 1,
        goal: "生成公开文本报告".to_owned(),
        input_files: Vec::new(),
        output_requirements: serde_json::json!({"format":"text"}),
        feedback: None,
        model_access: None,
        tool_permissions: Vec::new(),
    };
    task.input_sha256 = task.calculate_input_sha256().unwrap();
    task
}

pub(super) fn journal_path(label: &str) -> PathBuf {
    // Windows 时间戳分辨率不足以区分并发夹具；序号保证同进程不会打开同一账本。
    let sequence = JOURNAL_SEQUENCE.fetch_add(1, Ordering::SeqCst);
    PathBuf::from("target/model-agent-tests")
        .join(format!(
            "{label}-{}-{}-{sequence}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
        .join("runtime.sqlite")
}

#[test]
fn journal_fixture_paths_are_unique_without_clock_precision_assumptions() {
    let paths: std::collections::HashSet<_> =
        (0..1000).map(|_| journal_path("same-label")).collect();
    assert_eq!(paths.len(), 1000);
}

#[tokio::test]
async fn uncertain_handler_keeps_review_state_without_failure_receipt() {
    // Handler 返回不确定时，本地必须记 uncertain 且没有 pending 回执；不能把它转换成确定失败上传。
    // 无模型或文件服务；本例只验证运行时对 Handler 返回值的真实处理。
    let client =
        AgentClient::new("http://127.0.0.1:1", "agent", "fixture", "model-agent.test").unwrap();
    let runtime = AgentRuntime::open(
        client,
        UncertainHandler,
        SigningKey::from_bytes(&[7; 32]),
        &journal_path("uncertain"),
    )
    .await
    .unwrap();
    let task = task();
    let outcome = runtime.handle_once(task.clone()).await;
    assert!(
        runtime.journal.pending().await.unwrap().is_none(),
        "没有确认外部失败，不能生成 Failed 回执"
    );
    assert!(outcome.is_ok());
    assert_eq!(
        runtime.journal.begin(&task).await.unwrap(),
        StartDecision::Uncertain
    );
}
