//! 真实管理 API 与隔离 MySQL 验收；所有渠道为回环拒绝夹具，不访问模型或链。
use super::{Harness, json_response, model_calls::channel};
use reqwest::StatusCode;
use serde_json::json;
use std::{format, println};

#[tokio::test]
#[ignore = "显式本机 PLATFORM_TEST_MYSQL_URL；渠道限流专项不访问模型或链"]
async fn model_limits_api_persists_and_replays_configuration() {
    // 先验证公开接口确实存在；原实现应在此返回 404，不能凭新增测试绿色就宣称门已生效。
    let test = Harness::new().await;
    let fake = format!("test-only-{}", uuid::Uuid::new_v4().simple());
    let backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake)])
        .await;
    let channel = channel(&test, "limits-fixture", true).await;
    let path = format!("{}/api/v1/model-channels/{channel}/limits", test.base);
    let response = test
        .http
        .get(&path)
        .bearer_auth(&test.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "管理员必须能够读取渠道限流配置"
    );
    let original = json_response(response).await;
    assert_eq!(original["max_in_flight"], 4);
    assert_eq!(original["requests_per_minute"], 60);
    assert_eq!(original["revision"], "default");
    let body = json!({"max_in_flight":1,"requests_per_minute":2,"expected_revision":"default"});
    for _ in 0..2 {
        let response = test
            .http
            .put(&path)
            .bearer_auth(&test.admin_token)
            .header("Idempotency-Key", "limits-original")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
    let persisted = json_response(
        test.http
            .get(&path)
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(persisted["max_in_flight"], 1);
    assert_ne!(persisted["revision"], "default");
    let owner = test.login().await;
    for token in [None, Some(owner["token"].as_str().unwrap())] {
        let read = test.http.get(&path);
        let read = match token {
            Some(token) => read.bearer_auth(token),
            None => read,
        };
        assert_eq!(
            read.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    // 原键换正文、旧版本、新键非法值都不能修改原配置或增加审计。
    for (key, body, status) in [
        (
            "limits-original",
            json!({"max_in_flight":2,"requests_per_minute":2,"expected_revision":"default"}),
            StatusCode::CONFLICT,
        ),
        ("limits-stale", body.clone(), StatusCode::CONFLICT),
        (
            "limits-invalid",
            json!({"max_in_flight":0,"requests_per_minute":2,"expected_revision":persisted["revision"]}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(
            test.http
                .put(&path)
                .bearer_auth(&test.admin_token)
                .header("Idempotency-Key", key)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            status
        );
    }
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action_code='channel_limits_saved'",
    )
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(audit, 1);
    drop(backend);
    let _backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake)])
        .await;
    assert_eq!(
        json_response(
            test.http
                .get(&path)
                .bearer_auth(&test.admin_token)
                .send()
                .await
                .unwrap()
        )
        .await,
        persisted
    );
    // 同版本不同意图竞争只有一个成功；同键并发重传都确认同一结果。
    let update = |key: &str, value: i32| {
        test.http.put(&path).bearer_auth(&test.admin_token).header("Idempotency-Key",key)
        .json(&json!({"max_in_flight":value,"requests_per_minute":10,"expected_revision":persisted["revision"]})).send()
    };
    let (a, b) = tokio::join!(update("limits-race-a", 2), update("limits-race-b", 3));
    let a = a.unwrap().status();
    let b = b.unwrap().status();
    assert!(
        (a == StatusCode::NO_CONTENT && b == StatusCode::CONFLICT)
            || (b == StatusCode::NO_CONTENT && a == StatusCode::CONFLICT)
    );
    let current = json_response(
        test.http
            .get(&path)
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let repeat = || {
        test.http.put(&path).bearer_auth(&test.admin_token).header("Idempotency-Key","limits-same-key")
        .json(&json!({"max_in_flight":1,"requests_per_minute":1,"expected_revision":current["revision"]})).send()
    };
    let (a, b) = tokio::join!(repeat(), repeat());
    assert_eq!(a.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(b.unwrap().status(), StatusCode::NO_CONTENT);
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action_code='channel_limits_saved'",
    )
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(audit, 3, "初始保存、竞争成功、同键保存共三条审计");
    println!(
        "Limits API: default/read/save/replay/auth/stale/invalid/restart/concurrent revisions+keys database={}",
        test.database_name
    );
}

/// 真实规划与执行共用同一窗口；回环地址拒绝也必须保留已登记的速率占用。
#[tokio::test]
#[ignore = "显式本机 PLATFORM_TEST_MYSQL_URL；回环拒绝，不调用模型或链"]
async fn model_limits_execution_and_planning_share_channel_window() {
    use super::cancellation::create_funded_task_with_budget;
    use super::{TestAgent, dispatch, model_calls};
    let test = Harness::new().await;
    let fake = format!("test-only-{}", uuid::Uuid::new_v4().simple());
    let _backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake)])
        .await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let channel = channel(&test, "shared-window", true).await;
    let policy =
        json!({"candidates":[{"channel_id":channel,"model_name":"fixture-text","max_cost":"2"}]});
    assert_eq!(
        test.http
            .put(format!(
                "{}/api/v1/agents/{}/model-policy",
                test.base, agent.id
            ))
            .bearer_auth(&test.admin_token)
            .json(&policy)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    let limits = format!("{}/api/v1/model-channels/{channel}/limits", test.base);
    assert_eq!(
        test.http
            .put(limits)
            .bearer_auth(&test.admin_token)
            .header("Idempotency-Key", "shared-limit")
            .json(&json!({"max_in_flight":1,"requests_per_minute":1,"expected_revision":"default"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    let funded =
        create_funded_task_with_budget(&test, token, &agent, "limited-execution", "100", "10")
            .await;
    let execution = dispatch(&test, &funded.task).await;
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
    assert_eq!(
        model_calls::chat(&test, &agent, &execution, "limits-execution")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    // 执行第一次经过预算门并登记，随后才被地址门拒绝；第二次新请求必须在登记前限流。
    assert_eq!(
        model_calls::chat(&test, &agent, &execution, "limits-blocked")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        model_calls::chat(&test, &agent, &execution, "limits-execution")
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let draft=json_response(test.http.post(format!("{}/api/v1/tasks",test.base)).bearer_auth(token).header("Idempotency-Key","limits-draft")
        .json(&json!({"title":"限流规划","goal":"按目标生成建议","budget_total":"10","input_file_ids":[],"output_requirements":{"format":"text"}})).send().await.unwrap()).await;
    let path = format!(
        "{}/api/v1/tasks/{}/plan-proposals",
        test.base,
        draft["task_id"].as_str().unwrap()
    );
    let body = json!({"task_version_id":draft["task_version_id"],"planner_agent_id":agent.id,"max_cost":"2"});
    let propose = || {
        test.http
            .post(&path)
            .bearer_auth(token)
            .header("Idempotency-Key", "limits-proposal")
            .json(&body)
            .send()
    };
    assert_eq!(
        propose().await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let calls: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_calls")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let proposals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM plan_proposals")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!((calls, proposals), (1, 0), "限流不得登记新的调用或提案");
    // 用数据库时间移动明确夹具，免等一分钟；生产窗口条件本身不变。
    sqlx::query("UPDATE model_calls SET created_at=DATE_SUB(CURRENT_TIMESTAMP,INTERVAL 61 SECOND)")
        .execute(&test.pool)
        .await
        .unwrap();
    let proposed = json_response(propose().await.unwrap()).await;
    assert_eq!(proposed["status"], "failed");
    assert_eq!(
        json_response(propose().await.unwrap()).await,
        proposed,
        "原提案键回读不消耗第二个窗口名额"
    );
    assert_eq!(
        model_calls::chat(&test, &agent, &execution, "limits-after-planning")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let state:(i64,i64,i64)=sqlx::query_as("SELECT (SELECT COUNT(*) FROM model_calls),(SELECT COUNT(*) FROM model_selections),(SELECT COUNT(*) FROM budget_reservations WHERE reason_code='model_call')").fetch_one(&test.pool).await.unwrap();
    assert_eq!(
        state,
        (2, 2, 2),
        "执行和规划分别只登记一次，所有满额拒绝零新增"
    );
    println!(
        "Limits HTTP: execution+planning shared window; 429 zero intents; original keys stable; window advance accepts planning; database={}",
        test.database_name
    );
}
