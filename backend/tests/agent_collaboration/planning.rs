//! 草稿规划权限/策略/幂等/预算走真实 API，回环渠道明确在发送前被拒绝。
use super::{Harness, TestAgent, json_response, model_calls::channel};
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use std::{format, println};

async fn generate(test: &Harness, token: &str, task: &str, key: &str, body: &Value) -> Response {
    test.http
        .post(format!("{}/api/v1/tasks/{task}/plan-proposals", test.base))
        .bearer_auth(token)
        .header("Idempotency-Key", key)
        .json(body)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "显式本机 PLATFORM_TEST_MYSQL_URL；规划回环拒绝专项，不调用模型或链"]
async fn planning_http_enforces_draft_privacy_idempotency_and_recovery() {
    // 用真实权限和预算入口验证草稿规划，出站被安全门拒绝后检查原意图可恢复查询。
    let test = Harness::new().await;
    let fake = format!("test-only-{}", uuid::Uuid::new_v4().simple());
    let mut backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake)])
        .await;
    let owner = test.login().await;
    let other = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let agent = TestAgent::register(&test, "text.dynamic").await;
    let task = json_response(
        test.http
            .post(format!("{}/api/v1/tasks", test.base))
            .bearer_auth(token)
            .header("Idempotency-Key", "planning-task")
            .json(&json!({"title":"规划专项","goal":"整理需求并生成报告",
            "budget_total":"10","input_file_ids":[],"output_requirements":{"format":"text"}}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let id = task["task_id"].as_str().unwrap();
    let path = format!("{}/api/v1/tasks/{id}/plan-proposals", test.base);
    let body = json!({"task_version_id":task["task_version_id"],"planner_agent_id":agent.id,"max_cost":"2"});
    assert_eq!(
        test.http.get(&path).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        test.http
            .get(&path)
            .bearer_auth(other["token"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        generate(
            &test,
            other["token"].as_str().unwrap(),
            id,
            "foreign",
            &body
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let public = channel(&test, "planning-public", false).await;
    set_policy(&test, &agent.id, &public).await;
    assert_eq!(
        generate(&test, token, id, "private-refused", &body)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let allowed = channel(&test, "planning-private", true).await;
    set_policy(&test, &agent.id, &allowed).await;
    let mut changed = body.clone();
    changed["max_cost"] = json!("1");
    assert_eq!(
        generate(&test, token, id, "cap", &changed).await.status(),
        StatusCode::CONFLICT
    );
    changed = body.clone();
    changed["task_version_id"] = json!("old-version");
    assert_eq!(
        generate(&test, token, id, "version", &changed)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM model_calls")
            .fetch_one(&test.pool)
            .await
            .unwrap(),
        0
    );
    let first = json_response(generate(&test, token, id, "original", &body).await).await;
    assert_eq!(first["status"], "failed");
    assert!(first["plan"].is_null());
    assert_eq!(first["available_budget"], "8");
    let (a, b) = tokio::join!(
        generate(&test, token, id, "original", &body),
        generate(&test, token, id, "original", &body)
    );
    assert_eq!(json_response(a).await, first);
    assert_eq!(json_response(b).await, first);
    changed = body.clone();
    changed["max_cost"] = json!("3");
    assert_eq!(
        generate(&test, token, id, "original", &changed)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let state: (i64,i64,i64,i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM model_calls), (SELECT COUNT(*) FROM model_selections), (SELECT COUNT(*) FROM budget_reservations), (SELECT COUNT(*) FROM execution_runs)")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(state, (1, 1, 1, 0), "草稿规划不能伪造执行或重复计费意图");
    let budget: String = sqlx::query_scalar("SELECT status FROM budget_reservations")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(budget, "released");
    drop(backend);
    backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake)])
        .await;
    let history = json_response(
        test.http
            .get(&path)
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(history, json!([first]));
    // 明确在途夹具模拟意图提交后进程退出；复用生产恢复函数，不放宽真实出站门。
    sqlx::query("UPDATE model_calls SET status = 'pending', finished_at = NULL, started_at = CURRENT_TIMESTAMP, error_code = NULL").execute(&test.pool).await.unwrap();
    sqlx::query("UPDATE budget_reservations SET status = 'reserved', released_at = NULL")
        .execute(&test.pool)
        .await
        .unwrap();
    assert_eq!(
        generate(&test, token, id, "new-inflight", &body)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let pending = json_response(generate(&test, token, id, "original", &body).await).await;
    assert_eq!(pending["status"], "pending");
    sqlx::query(
        "UPDATE model_calls SET started_at = DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 600 SECOND)",
    )
    .execute(&test.pool)
    .await
    .unwrap();
    let report = platform_backend::models::recover_expired_calls(&test.database())
        .await
        .unwrap();
    assert_eq!(report.recovered, 1);
    let unknown = json_response(generate(&test, token, id, "original", &body).await).await;
    assert_eq!(unknown["status"], "unknown");
    let dump = serde_json::to_string(&unknown).unwrap();
    for forbidden in ["secret_ref", "ciphertext", "base_url", "input_text"] {
        assert!(!dump.contains(forbidden));
    }
    let hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(
        hex,
        test.database_name
            .bytes()
            .map(|b| format!("{b:02X}"))
            .collect::<String>()
    );
    println!(
        "Planning HTTP: privacy/cap/version rejected; original retry 1/1/1/0; restart retained; recovered unknown; database={}",
        test.database_name
    );
    drop(backend);
}

async fn set_policy(test: &Harness, agent: &str, channel: &str) {
    assert_eq!(test.http.put(format!("{}/api/v1/agents/{agent}/model-policy", test.base)).bearer_auth(&test.admin_token)
        .json(&json!({"candidates":[{"channel_id":channel,"model_name":"fixture-text","max_cost":"2"}]})).send().await.unwrap().status(), StatusCode::NO_CONTENT);
}
