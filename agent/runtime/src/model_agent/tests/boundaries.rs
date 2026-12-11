//! 限制与失败边界必须阻止下一次外部请求，不能只检查返回错误。
use super::support::{Fixture, reply};
use crate::ModelAgent;
use platform_agent_sdk::{AgentError, AgentHandler};
use serde_json::json;
use std::{matches, vec};

#[tokio::test]
async fn failure_saving_started_prevents_request() {
    // 在请求开始标记处注入落盘失败，实际模型请求、工具效果和上传次数都必须为零。
    let fixture = Fixture::new(vec![reply(vec![])]).await;
    *fixture.writer.fail_phase.lock().unwrap() = Some("model_started");
    assert!(matches!(
        ModelAgent
            .handle(fixture.task(), fixture.context.clone())
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    assert_eq!(fixture.counts(), (0, 0, 0));
    let (_, saved) = fixture.retry().await;
    assert_eq!(saved["phase"]["phase"], "ready");
}

#[tokio::test]
async fn failure_saving_model_return_keeps_original_request_id() {
    // 模型回包已到而保存失败时，恢复保留原 ModelStarted；确认请求次数没有增加。
    let fixture = Fixture::new(vec![reply(vec![])]).await;
    *fixture.writer.fail_phase.lock().unwrap() = Some("model_returned");
    assert!(matches!(
        ModelAgent
            .handle(fixture.task(), fixture.context.clone())
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    let (context, saved) = fixture.retry().await;
    assert_eq!(saved["phase"]["phase"], "model_started");
    assert!(matches!(
        ModelAgent
            .resume(context.task.clone(), context, saved)
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    assert_eq!(fixture.counts(), (1, 0, 0));
}

#[tokio::test]
async fn mismatched_response_id_is_not_accepted_or_resent() {
    // 返回另一请求的 ID 时拒绝采用；恢复不能用第二次请求掩盖错配。
    let mut response = reply(vec![]);
    response["request_id"] = json!("another-request");
    let fixture = Fixture::new(vec![response]).await;
    assert!(matches!(
        ModelAgent
            .handle(fixture.task(), fixture.context.clone())
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    let (context, saved) = fixture.retry().await;
    assert!(matches!(
        ModelAgent
            .resume(context.task.clone(), context, saved)
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    assert_eq!(fixture.counts(), (1, 0, 0));
}

#[tokio::test]
async fn oversized_prompt_has_no_model_request_and_invalid_digest_has_no_save() {
    // 分别破坏文本上限与输入摘要，确认拒绝发生在外部请求及不合法检查点写入之前。
    let fixture = Fixture::new(vec![]).await;
    let mut context = fixture.context.clone();
    context.task.goal = "x".repeat(128 * 1024 + 1);
    context.task.input_sha256 = context.task.calculate_input_sha256().unwrap();
    assert!(matches!(
        ModelAgent.handle(context.task.clone(), context).await,
        Err(AgentError::Invalid(_))
    ));
    let mut task = fixture.task();
    task.goal.push_str("被篡改");
    assert!(
        ModelAgent
            .handle(task, fixture.context.clone())
            .await
            .is_err()
    );
    assert_eq!(fixture.counts(), (0, 0, 0));
    assert!(fixture.writer.saved.lock().unwrap().is_empty());
}
