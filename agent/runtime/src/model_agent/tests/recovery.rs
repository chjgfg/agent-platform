use super::support::{Fixture, reply, tool};
use crate::ModelAgent;
use platform_agent_sdk::{AgentError, AgentHandler};
use serde_json::Value;
use std::{matches, sync::atomic::Ordering, vec};

#[tokio::test]
async fn lost_model_response_is_not_resent_on_resume() {
    // 请求已被夹具接收但正文响应丢失；从落盘检查点恢复后模型请求总数仍只能为一。
    let fixture = Fixture::new(vec![Value::Null]).await;
    assert!(matches!(
        ModelAgent
            .handle(fixture.task(), fixture.context.clone())
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    let (context, saved) = fixture.retry().await;
    assert_eq!(saved["phase"]["phase"], "model_started");
    let id = saved["phase"]["request_id"].as_str().unwrap();
    assert_eq!(
        fixture.server.traffic.requests.lock().unwrap()[0]["request_id"],
        id
    );
    assert!(matches!(
        ModelAgent
            .resume(context.task.clone(), context, saved)
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    assert_eq!(fixture.counts(), (1, 0, 0));
}

#[tokio::test]
async fn tool_completed_but_checkpoint_failed_is_not_executed_again() {
    let fixture = Fixture::new(vec![reply(vec![tool("one")])]).await;
    // 工具执行后才返回一条 tool 消息；在这个保存点注入故障。
    *fixture.writer.fail_phase.lock().unwrap() = Some("tools_ready");
    // 先手动推进到工具调用前的确认阶段，保证故障点不会误落在首个 ToolsReady。
    let mut progress = super::super::progress::Progress::new(
        &fixture.task(),
        super::super::prompt::build(&fixture.task(), &fixture.context)
            .await
            .unwrap(),
    )
    .unwrap();
    progress.save(&fixture.context).await.unwrap();
    super::super::model_step::call(&fixture.task(), &fixture.context, &mut progress)
        .await
        .unwrap();
    *fixture.writer.fail_phase.lock().unwrap() = None;
    super::super::model_step::accept_response(&fixture.context, &mut progress)
        .await
        .unwrap();
    *fixture.writer.fail_phase.lock().unwrap() = Some("tools_ready");
    assert!(
        super::super::tool_step::execute(&fixture.task(), &fixture.context, &mut progress)
            .await
            .is_err()
    );
    assert_eq!(fixture.counts(), (1, 1, 0));
    let (context, saved) = fixture.retry().await;
    assert_eq!(saved["phase"]["phase"], "tool_started");
    assert!(matches!(
        ModelAgent
            .resume(context.task.clone(), context, saved)
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    assert_eq!(fixture.counts(), (1, 1, 0));
}

#[tokio::test]
async fn returned_model_is_reused_after_output_checkpoint_failure() {
    // 已保存的回包可以重新消费，恢复只生成交付阶段和上传，不再请求模型。
    let fixture = Fixture::new(vec![reply(vec![])]).await;
    *fixture.writer.fail_phase.lock().unwrap() = Some("output_ready");
    assert!(matches!(
        ModelAgent
            .handle(fixture.task(), fixture.context.clone())
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    let (context, saved) = fixture.retry().await;
    assert_eq!(saved["phase"]["phase"], "model_returned");
    let result = ModelAgent
        .resume(context.task.clone(), context, saved)
        .await
        .unwrap();
    assert_eq!(
        result.usage.input_tokens,
        Some(10),
        "恢复不能重复累计同一回包"
    );
    assert_eq!(fixture.counts(), (1, 0, 1));
}

#[tokio::test]
async fn output_ready_resume_only_retries_upload() {
    // 正文已落盘而上传失败时复用原正文；两次上传内容应一致，模型调用不增加。
    let fixture = Fixture::new(vec![reply(vec![])]).await;
    fixture
        .server
        .traffic
        .upload_fails
        .store(true, Ordering::SeqCst);
    assert!(matches!(
        ModelAgent
            .handle(fixture.task(), fixture.context.clone())
            .await,
        Err(AgentError::ExecutionUncertain(_))
    ));
    let (context, saved) = fixture.retry().await;
    assert_eq!(saved["phase"]["phase"], "output_ready");
    fixture
        .server
        .traffic
        .upload_fails
        .store(false, Ordering::SeqCst);
    ModelAgent
        .resume(context.task.clone(), context, saved)
        .await
        .unwrap();
    assert_eq!(fixture.counts(), (1, 0, 2));
    let uploads = fixture.server.traffic.uploads.lock().unwrap();
    assert_eq!(uploads[0], uploads[1]);
}

#[tokio::test]
async fn completed_tool_cursor_resumes_without_repeating_tool() {
    // 工具游标已保存后故障，恢复从下一阶段继续；工具效果数不能随着恢复增加。
    let fixture = Fixture::new(vec![reply(vec![tool("one")]), reply(vec![])]).await;
    let mut progress = super::super::progress::Progress::new(
        &fixture.task(),
        super::super::prompt::build(&fixture.task(), &fixture.context)
            .await
            .unwrap(),
    )
    .unwrap();
    progress.save(&fixture.context).await.unwrap();
    super::super::model_step::call(&fixture.task(), &fixture.context, &mut progress)
        .await
        .unwrap();
    super::super::model_step::accept_response(&fixture.context, &mut progress)
        .await
        .unwrap();
    super::super::tool_step::execute(&fixture.task(), &fixture.context, &mut progress)
        .await
        .unwrap();
    let (context, saved) = fixture.retry().await;
    assert_eq!(saved["phase"]["next"], 1);
    let mut rewound = saved.clone();
    rewound["phase"]["next"] = serde_json::json!(0);
    assert!(
        matches!(
            ModelAgent
                .resume(context.task.clone(), context.clone(), rewound)
                .await,
            Err(AgentError::ExecutionUncertain(_))
        ),
        "已保存工具结果时，游标后退必须拒绝"
    );
    assert_eq!(fixture.counts(), (1, 1, 0));
    ModelAgent
        .resume(context.task.clone(), context, saved)
        .await
        .unwrap();
    assert_eq!(fixture.counts(), (2, 1, 1));
}
