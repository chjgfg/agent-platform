//! 显式两次付费文本请求：验证生产 ModelAgent、调度、模型代理、文件交接与签名回执。
pub(super) mod config;
mod task;
use super::{Harness, RunningAgent, TestAgent, dispatch, json_response, wait_delivered};
use platform_agent_runtime::{AgentRuntime, ModelAgent};
use platform_agent_sdk::{
    AgentContext, AgentError, AgentHandler, AgentResult, FileGrant, TaskInput, async_trait,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::{format, path::PathBuf, println, time::Duration};
use tokio::sync::mpsc;

/// 从实际账本读取已保存的生产模型正文与提示，不能用预设答案替代内容交接证据。
async fn saved_progress(journal: &std::path::Path) -> serde_json::Value {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(journal)
                .read_only(true),
        )
        .await
        .unwrap();
    let text: String = sqlx::query_scalar("SELECT checkpoint_text FROM runtime_checkpoints")
        .fetch_one(&pool)
        .await
        .unwrap();
    pool.close().await;
    serde_json::from_str(&text).unwrap()
}

/// 仅观察生产 Handler 的输入和结果，不替代提示构造、模型调用、上传或签名。
struct ObservedModel(mpsc::UnboundedSender<(TaskInput, AgentResult)>);
#[async_trait]
impl AgentHandler for ObservedModel {
    async fn handle(
        &self,
        input: TaskInput,
        context: AgentContext,
    ) -> Result<AgentResult, AgentError> {
        let result = ModelAgent.handle(input.clone(), context).await?;
        self.0
            .send((input, result.clone()))
            .expect("专项应持续接收交付观察");
        Ok(result)
    }
}

#[tokio::test]
#[ignore = "显式本机 MySQL、AMD URL/模型与内存密钥来源；会产生两次真实文本调用，资金仍为夹具"]
async fn agent_live_delivery_two_model_agents_exchange_files_and_complete() {
    // 此专项需要显式付费运行；资金为夹具，文件交接与通用模型 Agent 仍用生产实现。
    let config = config::LiveConfig::load().await;
    let test = Harness::new().await;
    let mut backend = test
        .start_backend_with_environment(&[
            ("MODEL_SECRET_LIVE_VALIDATION", &config.key),
            ("PLATFORM_DNS_RESOLVER", &config.resolver),
        ])
        .await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let source = TestAgent::register(&test, "live.source").await;
    let report = TestAgent::register(&test, "live.report").await;
    config.install(&test, &[&source, &report]).await;
    let (task, version) = task::create(&test, token, &[&source, &report]).await;
    let (sender, mut results) = mpsc::unbounded_channel();
    let mut upstream_text = String::new();
    for (index, agent) in [&source, &report].iter().enumerate() {
        let execution = dispatch(&test, &task).await;
        if index == 0 {
            assert!(
                report.client.poll_task().await.unwrap().is_none(),
                "上游尚未交付，下游不能领取"
            );
        }
        let journal = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/platform-file-e2e")
            .join(&test.database_name)
            .join(format!("live-agent-{index}.sqlite"));
        let worker = AgentRuntime::open(
            agent.client.clone(),
            ObservedModel(sender.clone()),
            agent.key.clone(),
            &journal,
        )
        .await
        .unwrap()
        .with_poll_interval(Duration::from_millis(50));
        let runtime = RunningAgent(tokio::spawn(worker.run()));
        let (input, result) = tokio::time::timeout(Duration::from_secs(180), results.recv())
            .await
            .expect("真实模型应在 180 秒内交付；超时不重试付费调用")
            .expect("运行时应给出一次交付");
        assert_eq!(input.execution_id, execution);
        assert_eq!(
            input.input_files.len(),
            index,
            "下游必须拿到恰好一份上游授权文件"
        );
        if index == 1 {
            let text = agent
                .client
                .file_client()
                .read_text(&input.input_files[0])
                .await
                .unwrap();
            assert_eq!(
                text, upstream_text,
                "下游输入必须逐字节等于上游实际交付正文"
            );
        }
        assert_eq!(result.artifacts.len(), 1);
        assert!(result.usage.input_tokens.is_some());
        assert!(result.usage.output_tokens.is_some());
        wait_delivered(&runtime, &journal, &execution).await;
        runtime.stop().await;
        let progress = saved_progress(&journal).await;
        assert_eq!(progress["phase"]["phase"], "output_ready");
        if index == 1 {
            assert!(
                progress["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .contains(&upstream_text),
                "下游实际模型提示必须包含已核对的上游正文"
            );
        }
        let grant: FileGrant = serde_json::from_value(
            json_response(
                test.http
                    .post(format!(
                        "{}/api/v1/tasks/{task}/files/{}/grant",
                        test.base, result.artifacts[0].file_id
                    ))
                    .bearer_auth(token)
                    .send()
                    .await
                    .unwrap(),
            )
            .await,
        )
        .unwrap();
        let delivered_text = agent.client.file_client().read_text(&grant).await.unwrap();
        assert!(!delivered_text.trim().is_empty());
        assert_eq!(
            delivered_text,
            progress["phase"]["content"].as_str().unwrap(),
            "实际下载正文必须逐字节等于生产 Handler 保存的模型结果"
        );
        if index == 0 {
            upstream_text = delivered_text;
        }
        let record: (String, String, i64) = sqlx::query_as(
            "SELECT status, usage_status, COUNT(*) OVER () FROM model_calls WHERE execution_id = ?",
        )
        .bind(&execution)
        .fetch_one(&test.pool)
        .await
        .unwrap();
        assert_eq!(
            record,
            (
                "completed".to_owned(),
                "pending_reconciliation".to_owned(),
                1
            )
        );
        println!(
            "Live delivery agent={index}; model call=1; file=1; signed receipt delivered; input/output={:?}/{:?}",
            result.usage.input_tokens, result.usage.output_tokens
        );
        if index == 0 {
            // 后端重启后依赖和上游文件应仍可读取；不重做已经结束的模型调用。
            drop(backend);
            backend = test
                .start_backend_with_environment(&[
                    ("MODEL_SECRET_LIVE_VALIDATION", &config.key),
                    ("PLATFORM_DNS_RESOLVER", &config.resolver),
                ])
                .await;
        }
    }
    task::approve(&test, token, &task, &version).await;
    let counts: (i64,i64,i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM model_calls), (SELECT COUNT(*) FROM model_selections), (SELECT COUNT(*) FROM artifacts)")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(counts, (2, 2, 2));
    let database_hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let expected: String = test
        .database_name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(database_hex, expected);
    println!(
        "Live collaboration Completed; calls=2 files=2; backend restarted; fixture funding only; database={} hex={database_hex}",
        test.database_name
    );
    drop(backend);
}
