//! 真实管理和 Agent API 验证凭证撤销后不再创建执行或规划费用意图。
use super::cancellation::create_funded_task_with_budget;
use super::model_calls::{channel, chat};
use super::{Harness, TestAgent, dispatch, json_response};
use reqwest::StatusCode;
use serde_json::json;
use std::{format, println};

#[tokio::test]
#[ignore = "显式本机 PLATFORM_TEST_MYSQL_URL；本地回环凭证夹具，不访问模型或链"]
async fn revoked_model_credential_blocks_new_execution_and_planning_intents() {
    let test = Harness::new().await;
    let fake_key = format!("test-only-{}", uuid::Uuid::new_v4().simple());
    let _backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake_key)])
        .await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    // 复用的资助任务夹具固定要求 cancellation.dynamic，Agent 能力必须与任务步骤一致。
    let agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let channel = channel(&test, "credential-revocation", true).await;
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
    let draft = json_response(
        test.http
            .post(format!("{}/api/v1/tasks", test.base))
            .bearer_auth(token)
            .header("Idempotency-Key", "credential-draft")
            .json(&json!({"title":"凭证撤销规划","goal":"验证调用授权边界",
                "budget_total":"20","input_file_ids":[],"output_requirements":{"format":"text"}}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let draft_id = draft["task_id"].as_str().unwrap();
    let draft_version = draft["task_version_id"].as_str().unwrap();
    let funded =
        create_funded_task_with_budget(&test, token, &agent, "credential-execution", "20", "10")
            .await;
    let execution = dispatch(&test, &funded.task).await;
    let credential_id: String = sqlx::query_scalar(
        "SELECT credential_id FROM model_credentials WHERE channel_id = ? AND key_version = 'fixture-v1'",
    )
    .bind(&channel)
    .fetch_one(&test.pool)
    .await
    .unwrap();

    // 列表只披露标签字段；密文、环境引用和 API Key 均不能进入页面响应。
    let listed = test
        .http
        .get(format!("{}/api/v1/model-credentials", test.base))
        .bearer_auth(&test.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.text().await.unwrap();
    for private_field in ["secret_ref", "secret_ciphertext", "api_key"] {
        assert!(!listed.contains(private_field));
    }

    // 管理员凭证撤销路由不能被匿名请求或普通任务用户调用。
    let revoke_url = format!("{}/api/v1/model-credentials/{credential_id}", test.base);
    assert_eq!(
        test.http.delete(&revoke_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        test.http
            .delete(&revoke_url)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    for _ in 0..2 {
        assert_eq!(
            test.http
                .delete(&revoke_url)
                .bearer_auth(&test.admin_token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT,
            "重复撤销应可安全重试"
        );
    }
    let status: (String, Option<String>) = sqlx::query_as(
        "SELECT status, CAST(revoked_at AS CHAR) FROM model_credentials WHERE credential_id = ?",
    )
    .bind(&credential_id)
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(status.0, "revoked");
    assert!(status.1.is_some());
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action_code = 'model_credential_revoked' AND resource_id = ?",
    )
    .bind(&credential_id)
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(audit_count, 1, "同一凭证的重复 DELETE 不重复写撤销审计");

    // 执行与草稿规划都必须在登记预算、选择和调用前确认凭证仍有效。
    assert_eq!(
        chat(&test, &agent, &execution, "after-credential-revoke")
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let proposal = test
        .http
        .post(format!(
            "{}/api/v1/tasks/{}/plan-proposals",
            test.base, draft_id
        ))
        .bearer_auth(token)
        .header("Idempotency-Key", "revoked-planning")
        .json(&json!({"task_version_id":draft_version,
            "planner_agent_id":agent.id,"max_cost":"2"}))
        .send()
        .await
        .unwrap();
    assert_eq!(proposal.status(), StatusCode::CONFLICT);
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM model_calls), (SELECT COUNT(*) FROM model_selections), (SELECT COUNT(*) FROM budget_reservations WHERE reason_code IN ('model_call','plan_proposal')), (SELECT COUNT(*) FROM plan_proposals)",
    )
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(
        counts,
        (0, 0, 0, 0),
        "撤销后的请求不能留下模型意图、选择或预算"
    );
    println!(
        "Credential revoke API: admin-only, repeat=204, audit=1, execution/planning create zero intents and reservations; database={}",
        test.database_name
    );
}
