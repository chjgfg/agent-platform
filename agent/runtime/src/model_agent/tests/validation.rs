use super::support::{Fixture, reply, tool};
use crate::ModelAgent;
use platform_agent_sdk::{AgentError, AgentHandler};
use serde_json::json;
use std::{matches, vec};

#[tokio::test]
async fn repeated_tool_ids_are_rejected_before_second_effect() {
    // 同轮及跨轮重复 ID 都必须在第二次工具效果之前拒绝，不能只比较最终错误。
    for (responses, expected_calls, expected_effects) in [
        (vec![reply(vec![tool("same"), tool("same")])], 1, 0),
        (
            vec![reply(vec![tool("same")]), reply(vec![tool("same")])],
            2,
            1,
        ),
    ] {
        let fixture = Fixture::new(responses).await;
        assert!(matches!(
            ModelAgent
                .handle(fixture.task(), fixture.context.clone())
                .await,
            Err(AgentError::ExecutionUncertain(_))
        ));
        assert_eq!(fixture.counts(), (expected_calls, expected_effects, 0));
    }
}

#[tokio::test]
async fn unapproved_or_invalid_tools_have_no_effect() {
    // 模型提出未授权名称或错误参数时，真实注册工具的调用计数仍为零。
    let mut unauthorized = tool("one");
    unauthorized["name"] = json!("unapproved");
    let mut invalid = tool("one");
    invalid["arguments"] = json!("not-json");
    let mut wrong_schema = tool("one");
    wrong_schema["arguments"] = json!("{\"extra\":true}");
    for call in [unauthorized, invalid, wrong_schema] {
        let fixture = Fixture::new(vec![reply(vec![call])]).await;
        assert!(matches!(
            ModelAgent
                .handle(fixture.task(), fixture.context.clone())
                .await,
            Err(AgentError::ExecutionUncertain(_))
        ));
        assert_eq!(fixture.counts(), (1, 0, 0));
    }
}

#[tokio::test]
async fn malformed_checkpoint_never_falls_back_to_new_model_request() {
    // 故意破坏检查点结构或游标，恢复必须停下，不能把损坏状态当成首次运行。
    let fixture = Fixture::new(vec![]).await;
    let progress = super::super::progress::Progress::new(
        &fixture.task(),
        super::super::prompt::build(&fixture.task(), &fixture.context)
            .await
            .unwrap(),
    )
    .unwrap();
    let original = serde_json::to_value(progress).unwrap();
    let mut version = original.clone();
    version["schema_version"] = json!(2);
    let mut digest = original.clone();
    digest["business_sha256"] = json!("bad");
    let mut round = original.clone();
    round["round"] = json!(6);
    let mut cursor = original.clone();
    cursor["phase"] = json!({"phase":"tools_ready","calls":[tool("one")],"next":2});
    let mut empty = original.clone();
    empty["phase"] = json!({"phase":"output_ready","content":""});
    for saved in [
        version,
        digest,
        round,
        cursor,
        empty,
        json!({"other_handler":true}),
    ] {
        assert!(matches!(
            ModelAgent
                .resume(fixture.task(), fixture.context.clone(), saved)
                .await,
            Err(AgentError::ExecutionUncertain(_))
        ));
    }
    assert_eq!(fixture.counts(), (0, 0, 0));
}
