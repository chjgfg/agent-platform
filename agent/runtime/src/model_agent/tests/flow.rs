use super::support::{Fixture, reply, tool};
use crate::ModelAgent;
use platform_agent_sdk::{AgentError, AgentHandler, ResultStatus};
use std::{matches, vec};

#[tokio::test]
async fn model_tool_model_upload_persists_each_boundary_and_accumulates_usage() {
    // 用本机 HTTP 夹具走两轮模型、一次工具和一次上传，核对每个保存阶段与累计用量。
    let fixture = Fixture::new(vec![reply(vec![tool("one")]), reply(vec![])]).await;
    let result = ModelAgent
        .handle(fixture.task(), fixture.context.clone())
        .await
        .unwrap();
    assert!(matches!(result.status, ResultStatus::Submitted));
    assert_eq!(fixture.counts(), (2, 1, 1));
    assert_eq!(result.usage.input_tokens, Some(20));
    assert_eq!(result.usage.output_tokens, Some(6));
    assert_eq!(result.usage.estimated_cost, None);
    let requests = fixture.server.traffic.requests.lock().unwrap();
    assert_eq!(requests[0]["tools"][0]["function"]["name"], "count");
    assert_eq!(requests[1]["messages"][2]["tool_call_id"], "one");
    let saved = fixture.writer.saved.lock().unwrap();
    let phases: Vec<_> = saved
        .iter()
        .map(|item| item["phase"]["phase"].as_str().unwrap())
        .collect();
    assert_eq!(
        phases,
        [
            "ready",
            "model_started",
            "model_returned",
            "tools_ready",
            "tool_started",
            "tools_ready",
            "ready",
            "model_started",
            "model_returned",
            "output_ready"
        ]
    );
    let text = serde_json::to_string(&*saved).unwrap();
    assert!(!text.contains("fixture-model-access"));
    assert!(!text.contains("fixture-platform-access"));
    assert!(!text.contains(&fixture.server.base));
}

#[tokio::test]
async fn unknown_usage_is_not_replaced_with_zero_or_reservation() {
    // 缺少上游计数时必须保留 None 和 unknown，不能把缺失用量写成零。
    let mut unknown = reply(vec![]);
    unknown["usage"]["input_tokens"] = serde_json::Value::Null;
    let fixture = Fixture::new(vec![reply(vec![tool("one")]), unknown]).await;
    let result = ModelAgent
        .handle(fixture.task(), fixture.context.clone())
        .await
        .unwrap();
    assert_eq!(result.usage.input_tokens, None);
    assert_eq!(result.usage.output_tokens, None);
    assert_eq!(result.usage.usage_status, "unknown");
}

#[tokio::test]
async fn sixth_tool_round_stops_without_seventh_request() {
    // 不只检查报错，还检查实际请求恰好六次，证明轮次门阻止第七次调用。
    let replies = (0..6)
        .map(|index| reply(vec![tool(&std::format!("call-{index}"))]))
        .collect();
    let fixture = Fixture::new(replies).await;
    let result = ModelAgent
        .handle(fixture.task(), fixture.context.clone())
        .await;
    assert!(matches!(result, Err(AgentError::ExecutionUncertain(_))));
    assert_eq!(fixture.counts(), (6, 6, 0));
}

#[tokio::test]
async fn cancellation_before_start_has_no_external_requests() {
    // 进入业务前取消时，三类外部动作的计数都必须为零。
    let fixture = Fixture::new(vec![reply(vec![])]).await;
    fixture.context.cancellation.cancel();
    let result = ModelAgent
        .handle(fixture.task(), fixture.context.clone())
        .await;
    assert!(matches!(result, Err(AgentError::ExecutionUncertain(_))));
    assert_eq!(fixture.counts(), (0, 0, 0));
}
