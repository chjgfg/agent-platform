//! 后端已经接受回执而 Agent 没收到响应：两端重启后重传相同回执，业务与入库均不重复。
use std::{
    format,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use platform_agent_sdk::AgentClient;
use reqwest::StatusCode;
use serde_json::{Value, json};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

use super::{
    Harness, Observations, RunningAgent, TestAgent, dispatch, json_response,
    response_loss_proxy::ResponseLossProxy, wait_delivered, wait_journal_status,
};

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；隔离资金夹具，不连接链或模型"]
async fn agent_receipt_response_loss_survives_backend_and_runtime_restart() {
    // 故障发生在后端已提交之后；重启后重传原签名，核对业务次数、产物和事件均未增加。
    let test = Harness::new().await;
    let mut backend = test.start_backend().await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let task = json_response(test.http.post(format!("{}/api/v1/tasks", test.base))
        .bearer_auth(token).header("Idempotency-Key", "accepted-response-loss")
        .json(&json!({"title":"回执响应丢失恢复", "goal":"交付一次，确认可重试", "budget_total":"10",
            "input_file_ids":[], "output_requirements":{"format":"text"}}))
        .send().await.unwrap()).await;
    let task_id = task["task_id"].as_str().unwrap();
    let version = task["task_version_id"].as_str().unwrap();
    let agent = TestAgent::register(&test, "response.loss.dynamic").await;
    let saved = test
        .http
        .post(format!("{}/api/v1/tasks/{task_id}/steps", test.base))
        .bearer_auth(token)
        .json(&json!({"task_version_id":version,"steps":[
            {"step_key":"research","title":"单次交付","description":"产生一份确定性文本",
            "capability_key":"response.loss.dynamic","budget_limit":"10","depends_on":[]}
        ]}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);
    let steps = json_response(
        test.http
            .get(format!("{}/api/v1/tasks/{task_id}/steps", test.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    // 资金只用隔离夹具；不启动 RPC worker，不声称链上托管已通过。
    let evidence =
        json!({"source":"integration_fixture_only", "state":{"milestones":[{"status":"Pending"}]}});
    sqlx::query("INSERT INTO chain_projections (task_version_id, chain_slot, chain_status, execution_allowed, execution_deadline, evidence_text, verified_at) VALUES (?, 1, 'FixtureOnly', 1, UNIX_TIMESTAMP(CURRENT_TIMESTAMP) + 3600, ?, CURRENT_TIMESTAMP)")
        .bind(version).bind(evidence.to_string()).execute(&test.pool).await.unwrap();
    sqlx::query("INSERT INTO chain_step_bindings (step_id, task_version_id, milestone_index, agent_id, agent_version_id, beneficiary) VALUES (?, ?, 0, ?, ?, ?)")
        .bind(steps[0]["step_id"].as_str().unwrap()).bind(version).bind(&agent.id).bind(&agent.version)
        .bind(bs58::encode(agent.key.verifying_key().to_bytes()).into_string())
        .execute(&test.pool).await.unwrap();
    sqlx::query("UPDATE tasks SET status = 'Funded' WHERE task_id = ?")
        .bind(task_id)
        .execute(&test.pool)
        .await
        .unwrap();

    let proxy = ResponseLossProxy::start(&test.base, test.http.clone()).await;
    let client = AgentClient::new(
        &proxy.base_url,
        &agent.id,
        &agent.token,
        "integration.agent-platform.local",
    )
    .unwrap()
    .with_agent_version_id(&agent.version)
    .unwrap();
    let observations: Observations = Arc::new(Mutex::new(Vec::new()));
    let journal = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("target/platform-file-e2e")
        .join(&test.database_name)
        .join("response-loss-runtime.sqlite");
    let execution = dispatch(&test, task_id).await;
    let runtime =
        RunningAgent::start_with_client(&agent, client.clone(), observations.clone(), &journal)
            .await;
    for _ in 0..200 {
        if proxy.dropped_responses() > 0 {
            break;
        }
        assert!(!runtime.0.is_finished(), "运行时不能在确认前退出");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        proxy.dropped_responses() > 0,
        "必须先证明后端成功后实际断开了返回连接"
    );
    wait_journal_status(&runtime, &journal, &execution, "pending").await;
    let original = journal_payload(&journal, &execution).await;
    let receipt: Value = serde_json::from_slice(&proxy.receipts()[0]).unwrap();
    let request_id = receipt["request_id"].as_str().unwrap();
    assert_accepted_once(&test, &execution, request_id).await;
    assert_eq!(observations.lock().unwrap().len(), 1);
    runtime.stop().await;

    // 数据库已有交付和幂等记录，但 Agent 账本仍 pending；两端都重启后必须可重放。
    drop(backend);
    backend = test.start_backend().await;
    proxy.allow_responses();
    let runtime =
        RunningAgent::start_with_client(&agent, client, observations.clone(), &journal).await;
    wait_delivered(&runtime, &journal, &execution).await;
    assert_eq!(
        original,
        journal_payload(&journal, &execution).await,
        "恢复不能改写持久化结果或签名"
    );
    proxy.assert_identical_replay();
    assert_eq!(
        observations.lock().unwrap().len(),
        1,
        "业务 Handler 只能执行一次"
    );
    assert_accepted_once(&test, &execution, request_id).await;
    runtime.stop().await;

    let artifacts = json_response(
        test.http
            .get(format!("{}/api/v1/tasks/{task_id}/artifacts", test.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(artifacts.as_array().unwrap().len(), 1);
    let reviewed = test.http.post(format!("{}/api/v1/tasks/{task_id}/review", test.base))
        .bearer_auth(token).header("Idempotency-Key", "response-loss-review")
        .json(&json!({"task_version_id":version,"expected_review_count":0,
            "decision":"approve","artifact_ids":[artifacts[0]["artifact_id"]],"feedback":"恢复确认后验收"}))
        .send().await.unwrap();
    assert_eq!(reviewed.status(), StatusCode::NO_CONTENT);
    let status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE task_id = ?")
        .bind(task_id)
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(status, "Completed");
    let database_hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let expected_hex: String = test
        .database_name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(database_hex, expected_hex);
    println!(
        "Accepted receipt response lost over TCP; backend and runtime restarted; same bytes/signature; Handler=1 artifacts=1 receipt_events=1 idempotency=1; Completed; database={}",
        test.database_name
    );
    drop(backend);
}

/// 读本机账本，不改状态。前后逐字节比较结果和签名，避免只比较投递成功标志。
async fn journal_payload(journal: &Path, execution: &str) -> (String, String) {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(journal)
                .read_only(true),
        )
        .await
        .unwrap();
    let payload =
        sqlx::query_as("SELECT result_text, receipt_text FROM runtime_runs WHERE execution_id = ?")
            .bind(execution)
            .fetch_one(&pool)
            .await
            .unwrap();
    pool.close().await;
    payload
}

/// 同时检查业务结果、回执事件及幂等记录；任一重复都不能视作恰好交付一次。
async fn assert_accepted_once(test: &Harness, execution: &str, request: &str) {
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM artifacts WHERE execution_id = ?), (SELECT COUNT(*) FROM execution_events WHERE execution_id = ? AND event_type = 'agent_result_submitted'), (SELECT COUNT(*) FROM idempotency_keys WHERE idempotency_key = ? AND operation_code = 'agent_result')")
        .bind(execution).bind(execution).bind(request).fetch_one(&test.pool).await.unwrap();
    assert_eq!(counts, (1, 1, 1), "重传不能新增交付、事件或幂等记录");
    let status: String =
        sqlx::query_scalar("SELECT status FROM execution_runs WHERE execution_id = ?")
            .bind(execution)
            .fetch_one(&test.pool)
            .await
            .unwrap();
    assert_eq!(
        status, "Submitted",
        "关闭返回连接前，后端必须已经提交执行状态"
    );
}
