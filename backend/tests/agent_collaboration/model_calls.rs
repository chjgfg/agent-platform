//! 真实 HTTP 验证取消前后的支出门、隐私筛选、凭证选择和未发送时释放预算。
use std::{format, matches, vec};

use platform_agent_sdk::{AgentError, ChatMessage, ModelClient};
use reqwest::StatusCode;
use serde_json::json;

use super::cancellation::create_funded_task_with_budget;
use super::model_history::verify_history;
use super::{Harness, TestAgent, dispatch, json_response};

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；公网安全门拒绝地址，不发送模型请求"]
async fn agent_model_cancellation_blocks_new_spending_before_heartbeat() {
    // 保留运行中执行并通过用户 API 取消，验证心跳尚未传达时也无法新增模型支出。
    let test = Harness::new().await;
    let fake_key = format!("test-only-{}", uuid::Uuid::new_v4().simple());
    let _backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake_key)])
        .await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let task =
        create_funded_task_with_budget(&test, token, &agent, "model-boundaries", "100", "10").await;
    let execution = dispatch(&test, &task.task).await;
    let input = agent.client.poll_task().await.unwrap().unwrap();
    assert_eq!(input.execution_id, execution);
    assert!(
        input.model_access.is_some(),
        "SDK 应注入平台模型代理访问能力"
    );

    let disallowed = channel(&test, "public-only", false).await;
    let allowed = channel(&test, "approved-private", true).await;
    let policy = json!({"candidates":[
        {"channel_id":disallowed,"model_name":"fixture-text","max_cost":"2"},
        {"channel_id":allowed,"model_name":"fixture-text","max_cost":"2"}
    ]});
    let saved = test
        .http
        .put(format!(
            "{}/api/v1/agents/{}/model-policy",
            test.base, agent.id
        ))
        .bearer_auth(&test.admin_token)
        .json(&policy)
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);

    // 对照：同一执行在取消前确实能通过预算/隐私门，直到生产公网安全检查拒绝。
    let model = ModelClient::new(
        test.http.clone(),
        input.model_access.clone().unwrap(),
        Some(agent.version.clone()),
    );
    let before = model
        .chat_with_request_id(
            "before-cancel",
            vec![ChatMessage {
                role: "user".to_owned(),
                content: "协议夹具，不应发到上游".to_owned(),
                tool_call_id: None,
                tool_calls: Vec::new(),
            }],
            Vec::new(),
        )
        .await
        .unwrap_err();
    let AgentError::ModelRequest { request_id, source } = before else {
        panic!("失败必须保留请求 ID")
    };
    assert_eq!(request_id, "before-cancel");
    assert!(matches!(
        *source,
        AgentError::Http {
            status: StatusCode::BAD_REQUEST,
            ..
        }
    ));
    let selected: (String, String, String, String) = sqlx::query_as("SELECT c.channel_id, c.status, c.usage_status, b.status FROM model_calls c JOIN budget_reservations b ON b.reservation_id = c.call_id WHERE c.request_id = 'before-cancel'")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(
        selected,
        (
            allowed.clone(),
            "failed".to_owned(),
            "not_applicable".to_owned(),
            "released".to_owned()
        )
    );

    // 错误版本和同键重发都必须在登记新意图前被拒绝。
    assert_eq!(
        chat_version(
            &test,
            &agent,
            &execution,
            "wrong-version",
            "unknown-version"
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        chat(&test, &agent, &execution, "before-cancel")
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let expensive =
        json!({"candidates":[{"channel_id":allowed,"model_name":"fixture-text","max_cost":"91"}]});
    let saved = test
        .http
        .put(format!(
            "{}/api/v1/agents/{}/model-policy",
            test.base, agent.id
        ))
        .bearer_auth(&test.admin_token)
        .json(&expensive)
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        chat(&test, &agent, &execution, "over-budget")
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let saved = test
        .http
        .put(format!(
            "{}/api/v1/agents/{}/model-policy",
            test.base, agent.id
        ))
        .bearer_auth(&test.admin_token)
        .json(&policy)
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);

    // 使用真实用户取消接口；不心跳，保留 execution=Running，精确覆盖停止传播前的窗口。
    let cancelled = test
        .http
        .post(format!(
            "{}/api/v1/executions/{execution}/cancel",
            test.base
        ))
        .bearer_auth(token)
        .header("Idempotency-Key", "model-cancel")
        .json(&json!({"expected_task_version_id":task.version,"reason":"停止后不能再花模型预算"}))
        .send()
        .await
        .unwrap();
    assert_eq!(cancelled.status(), StatusCode::ACCEPTED);
    let status: String =
        sqlx::query_scalar("SELECT status FROM execution_runs WHERE execution_id = ?")
            .bind(&execution)
            .fetch_one(&test.pool)
            .await
            .unwrap();
    assert_eq!(status, "Running", "不能靠心跳改 Unknown 掩盖取消门缺失");
    let after = chat(&test, &agent, &execution, "after-cancel").await;
    assert_eq!(
        after.status(),
        StatusCode::CONFLICT,
        "取消已提交而心跳未确认时也必须拒绝模型支出"
    );
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM model_calls WHERE execution_id = ?), (SELECT COUNT(*) FROM model_selections WHERE execution_id = ?), (SELECT COUNT(*) FROM budget_reservations WHERE execution_id = ? AND reason_code = 'model_call')")
        .bind(&execution).bind(&execution).bind(&execution).fetch_one(&test.pool).await.unwrap();
    assert_eq!(counts, (1, 1, 1), "取消后的请求不能登记新意图、选择或预留");
    verify_history(&test, token, &agent, &model, &task.task, &execution).await;
    let actual_hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let expected_hex: String = test
        .database_name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(actual_hex, expected_hex);
    println!(
        "Model cancellation: SDK proxy access; private policy selected; pre-send rejected/released; wrong version/duplicate/over-budget=409; cancelled while Running=409; no new calls/selections/reservations; database={}",
        test.database_name
    );
}

pub(super) async fn channel(test: &Harness, name: &str, allow_private: bool) -> String {
    // 回环地址只用于触发生产拒绝分支；没有本机上游服务或绕行安全校验的开关。
    let created = json_response(
        test.http
            .post(format!("{}/api/v1/model-channels", test.base))
            .bearer_auth(&test.admin_token)
            .json(&json!({"name":name,"provider_name":"integration-only",
            "base_url":"https://127.0.0.1/v1","protocol_type":"openai_chat",
            "privacy_level":"test","allow_private_data":allow_private}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let id = created["channel_id"].as_str().unwrap().to_owned();
    let saved = test
        .http
        .post(format!("{}/api/v1/model-credentials", test.base))
        .bearer_auth(&test.admin_token)
        .json(&json!({"channel_id":id,
            "secret_ref":"env:MODEL_SECRET_INTEGRATION_ONLY","key_version":"fixture-v1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);
    // 已有模型专项也按生产规则先登记目录，不能绕过新增的模型能力门。
    for model in ["fixture-text", "fixture-model"] {
        super::model_catalog::save_definition(
            test,
            &id,
            super::model_catalog::definition(model, 4096, false),
        )
        .await;
    }
    id
}

pub(super) async fn chat(
    test: &Harness,
    agent: &TestAgent,
    execution: &str,
    request: &str,
) -> reqwest::Response {
    chat_version(test, agent, execution, request, &agent.version).await
}

async fn chat_version(
    test: &Harness,
    agent: &TestAgent,
    execution: &str,
    request: &str,
    version: &str,
) -> reqwest::Response {
    test.http.post(format!("{}/api/v1/agent/model/chat", test.base))
        .bearer_auth(&agent.token).header("x-agent-version-id", version)
        .json(&json!({"execution_id":execution,"request_id":request,
            "messages":[{"role":"user","content":"协议夹具，不应发到上游"}],"max_output_tokens":16}))
        .send().await.unwrap()
}
