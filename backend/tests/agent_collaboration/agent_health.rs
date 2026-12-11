//! 健康探测安全门、持久化与调度联动；恢复调度采用明确健康夹具，不冒称公网探测成功。
use super::cancellation::create_funded_task;
use super::{Harness, TestAgent, allow_next_check, dispatch, json_response};
use platform_backend::scheduler::{self, DispatchOutcome};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{format, matches, println};

async fn probe(test: &Harness, agent: &TestAgent) -> Value {
    json_response(
        test.http
            .post(format!("{}/api/v1/agents/{}/health", test.base, agent.id))
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await
}

async fn availability(test: &Harness, agent: &TestAgent, enabled: bool) {
    let response = test
        .http
        .put(format!(
            "{}/api/v1/agents/{}/availability",
            test.base, agent.id
        ))
        .bearer_auth(&test.admin_token)
        .json(&json!({"enabled":enabled}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；资金/恢复健康为隔离夹具，不访问公网模型或链"]
async fn agent_health_rejection_blocks_dispatch_and_survives_restart() {
    // 先用可调度对照，再验证真实地址安全拒绝；显式健康夹具只用于验证恢复调度。
    let test = Harness::new().await;
    let backend = test.start_backend().await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let path = format!("{}/api/v1/agents/{}/health", test.base, agent.id);
    let unknown = json_response(
        test.http
            .get(&path)
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(unknown["status"], "unknown");
    assert_eq!(
        test.http.post(&path).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        test.http
            .post(&path)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // 先对照 unknown 可调度，再得到真实安全拒绝；已有 Running 不会因健康变差被取消。
    let running = create_funded_task(&test, token, &agent, "health-running").await;
    let execution = dispatch(&test, &running.task).await;
    assert_eq!(
        agent
            .client
            .poll_task()
            .await
            .unwrap()
            .unwrap()
            .execution_id,
        execution
    );
    let first = probe(&test, &agent).await;
    assert_eq!(first["status"], "unhealthy");
    assert_eq!(first["error_code"], "unsafe_endpoint");
    assert_eq!(first["agent_version_id"], agent.version);
    assert!(first["http_status"].is_null());
    assert!(first["last_success_at"].is_null());
    assert_eq!(first["consecutive_failures"], 1);
    let second = probe(&test, &agent).await;
    assert_eq!(second["consecutive_failures"], 2);
    assert!(
        !agent
            .client
            .heartbeat(&execution)
            .await
            .unwrap()
            .cancellation_requested
    );
    availability(&test, &agent, false).await;
    assert!(
        !agent
            .client
            .heartbeat(&execution)
            .await
            .unwrap()
            .cancellation_requested
    );
    availability(&test, &agent, true).await;

    // 当前执行仍为 Running；下一项用独立身份验证调度，排除并发额度造成的假阻断。
    let input_snapshot: String =
        sqlx::query_scalar("SELECT status FROM execution_runs WHERE execution_id = ?")
            .bind(&execution)
            .fetch_one(&test.pool)
            .await
            .unwrap();
    assert_eq!(input_snapshot, "Running");
    // 独立身份验证新调度，避免直接改动已有执行或删除其预算释放并发。
    let waiting_agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let waiting = create_funded_task(&test, token, &waiting_agent, "health-waiting").await;
    // 保存计划时已预留报价；健康拒绝不能增加、释放或改写这笔计划预算。
    let budget_before = budget_snapshot(&test, &waiting.task).await;
    assert_eq!(budget_before.len(), 1);
    assert_eq!(probe(&test, &waiting_agent).await["status"], "unhealthy");
    allow_next_check(&test, &waiting.task).await;
    assert!(matches!(
        scheduler::dispatch_one(&test.database()).await.unwrap(),
        DispatchOutcome::NoCapableAgent
    ));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution_runs WHERE task_id = ?")
        .bind(&waiting.task)
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    assert_eq!(budget_snapshot(&test, &waiting.task).await, budget_before);
    drop(backend);
    let _restarted = test.start_backend().await;
    let persisted = json_response(
        test.http
            .get(&path)
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(persisted, second);
    assert!(
        !agent
            .client
            .heartbeat(&execution)
            .await
            .unwrap()
            .cancellation_requested
    );

    // 明确注入成功健康事实只验证调度恢复，不能用本机 HTTP 绕过生产公网策略。
    sqlx::query("UPDATE agent_health_status SET status = 'healthy', consecutive_failures = 0, error_code = NULL, error_message = NULL WHERE agent_id = ?")
        .bind(&waiting_agent.id).execute(&test.pool).await.unwrap();
    availability(&test, &waiting_agent, false).await;
    allow_next_check(&test, &waiting.task).await;
    assert!(matches!(
        scheduler::dispatch_one(&test.database()).await.unwrap(),
        DispatchOutcome::NoCapableAgent
    ));
    availability(&test, &waiting_agent, true).await;
    let resumed = dispatch(&test, &waiting.task).await;
    assert_eq!(
        waiting_agent
            .client
            .poll_task()
            .await
            .unwrap()
            .unwrap()
            .execution_id,
        resumed
    );
    let counts:(i64,i64)=sqlx::query_as("SELECT (SELECT COUNT(*) FROM agent_health_status WHERE agent_id = ?), (SELECT COUNT(*) FROM audit_events WHERE resource_id = ? AND action_code = 'agent_health_checked')")
        .bind(&agent.id).bind(&agent.id).fetch_one(&test.pool).await.unwrap();
    assert_eq!(counts, (1, 2));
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
        "agent health database={} hex={database_hex}; private probes rejected; running preserved; fixture recovery dispatched",
        test.database_name
    );
}

/// 将预算身份、数额和状态一起比较，避免只数行数漏掉原记录被改写。
async fn budget_snapshot(test: &Harness, task: &str) -> Vec<(String, String, String, String)> {
    sqlx::query_as("SELECT reservation_id, CAST(amount AS CHAR), status, reason_code FROM budget_reservations WHERE task_id = ? ORDER BY reservation_id")
        .bind(task).fetch_all(&test.pool).await.unwrap()
}
