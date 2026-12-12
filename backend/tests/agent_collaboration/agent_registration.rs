//! Agent 首次注册和重试共用唯一幂等账本，确保网络不确定时不会复制身份。
use super::super::support::Harness;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{format, matches};

/// 保留失败响应正文，令调用方能分别核对新建、冲突和原键重试结果。
async fn register(test: &Harness, key: Option<&str>, body: &Value) -> (StatusCode, Value) {
    let mut request = test
        .http
        .post(format!("{}/api/v1/agents", test.base))
        .bearer_auth(&test.admin_token)
        .json(body);
    if let Some(key) = key {
        request = request.header("Idempotency-Key", key);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.json().await.unwrap();
    (status, body)
}

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL 后运行；创建隔离数据库并保留证据"]
async fn agent_registration_is_idempotent_under_replay_and_concurrency() {
    let test = Harness::new().await;
    let _backend = test.start_backend().await;
    let name = format!("Agent 注册幂等验收 {}", uuid::Uuid::new_v4());
    let request = json!({
        "name": name,
        "description": "检查 Agent 身份不会因响应重试而复制",
        "endpoint": "http://127.0.0.1:9999",
        "public_key": "01".repeat(32),
        "version_label": "1.0",
        "capabilities": [{"capability_key": "registration.check"}]
    });
    let key = format!("agent-register-{}", uuid::Uuid::new_v4());

    // 缺少原键时不能写入任何身份或初始版本。
    let (missing_status, _) = register(&test, None, &request).await;
    assert_eq!(missing_status, StatusCode::BAD_REQUEST);

    // 两个 HTTP 请求同时提交，允许败者收到 409 后按同键重试。
    let (left, right) = tokio::join!(
        register(&test, Some(&key), &request),
        register(&test, Some(&key), &request),
    );
    assert!(matches!(left.0, StatusCode::CREATED | StatusCode::CONFLICT));
    assert!(matches!(
        right.0,
        StatusCode::CREATED | StatusCode::CONFLICT
    ));
    assert!(left.0 == StatusCode::CREATED || right.0 == StatusCode::CREATED);
    let first_response = if left.0 == StatusCode::CREATED {
        left.1
    } else {
        right.1
    };

    // 无论首次并发返回哪一支，原键重试都返回相同 Agent 和首版 ID。
    let (replay_status, replay) = register(&test, Some(&key), &request).await;
    assert_eq!(replay_status, StatusCode::CREATED);
    assert_eq!(replay, first_response);

    // 原键不能改指另一份声明；拒绝后原正文依然能取得首次创建结果。
    let mut changed = request.clone();
    changed["name"] = json!("改写后的 Agent 名称");
    let (changed_status, _) = register(&test, Some(&key), &changed).await;
    assert_eq!(changed_status, StatusCode::CONFLICT);
    let (original_status, original) = register(&test, Some(&key), &request).await;
    assert_eq!(original_status, StatusCode::CREATED);
    assert_eq!(original, first_response);

    let agent_id = first_response["agent_id"].as_str().unwrap();
    let (agents, versions, capabilities, idempotency_rows): (i64, i64, i64, i64) =
        sqlx::query_as("SELECT (SELECT COUNT(*) FROM agents WHERE agent_id = ?), (SELECT COUNT(*) FROM agent_versions WHERE agent_id = ?), (SELECT COUNT(*) FROM agent_capabilities WHERE agent_id = ?), (SELECT COUNT(*) FROM idempotency_keys WHERE actor_id = 'bootstrap_admin' AND idempotency_key = ? AND operation_code = 'register_agent')")
            .bind(agent_id)
            .bind(agent_id)
            .bind(agent_id)
            .bind(&key)
            .fetch_one(&test.pool)
            .await
            .unwrap();
    assert_eq!(
        (agents, versions, capabilities, idempotency_rows),
        (1, 1, 1, 1)
    );

    println!(
        "Agent registration idempotency: missing key=400; concurrent create/replay stable; changed body=409; agents/versions/capabilities/keys=1/1/1/1; database={}",
        test.database_name
    );
}
