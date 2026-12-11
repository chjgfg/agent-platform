//! 显式联网验收：用户授权的真实模型，资金仍为隔离夹具，密钥仅经进程环境传递。
use super::cancellation::create_funded_task_with_budget;
use super::{Harness, TestAgent, dispatch, json_response};
use platform_agent_sdk::ChatMessage;
use reqwest::StatusCode;
use serde_json::json;
use std::{env, format, println, vec};

#[tokio::test]
#[ignore = "需显式配置本机数据库、LIVE_MODEL_BASE_URL、LIVE_MODEL_NAME 与 MODEL_SECRET_LIVE_VALIDATION；会产生一次模型请求"]
async fn agent_live_model_chat_uses_gateway_and_persists_usage() {
    // 一次固定公开文本探针产生真实费用，结果未知就失败退出，不能自动补发第二次。
    let base = env::var("LIVE_MODEL_BASE_URL").expect("需要已授权的模型 URL");
    let name = env::var("LIVE_MODEL_NAME").expect("需要模型名");
    let key = env::var("MODEL_SECRET_LIVE_VALIDATION").expect("密钥仅通过进程环境提供");
    let resolver = env::var("PLATFORM_DNS_RESOLVER").unwrap_or_else(|_| "system".to_owned());
    let test = Harness::new().await;
    let _backend = test
        .start_backend_with_environment(&[
            ("MODEL_SECRET_LIVE_VALIDATION", &key),
            ("PLATFORM_DNS_RESOLVER", &resolver),
        ])
        .await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let task =
        create_funded_task_with_budget(&test, token, &agent, "live-model", "100", "10").await;
    let execution = dispatch(&test, &task.task).await;
    let input = agent.client.poll_task().await.unwrap().unwrap();
    assert_eq!(input.execution_id, execution);
    let channel = json_response(test.http.post(format!("{}/api/v1/model-channels", test.base))
        .bearer_auth(&test.admin_token).json(&json!({"name":"explicit-live-validation","provider_name":"user-authorized",
            "base_url":base,"protocol_type":"openai_chat","privacy_level":"public_only","allow_private_data":false}))
        .send().await.unwrap()).await;
    let channel = channel["channel_id"].as_str().unwrap();
    // 这里只确认公开文本能力；不因为名称存在就宣称真实模型工具能力已验收。
    super::model_catalog::save_definition(
        &test,
        channel,
        super::model_catalog::definition(&name, 4096, false),
    )
    .await;
    let response = test.http.post(format!("{}/api/v1/model-credentials",test.base)).bearer_auth(&test.admin_token)
        .json(&json!({"channel_id":channel,"secret_ref":"env:MODEL_SECRET_LIVE_VALIDATION","key_version":"live-v1"}))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = test
        .http
        .put(format!(
            "{}/api/v1/agents/{}/model-policy",
            test.base, agent.id
        ))
        .bearer_auth(&test.admin_token)
        .json(&json!({"candidates":[{"channel_id":channel,"model_name":name,"max_cost":"2"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    // 本次仅发送固定公开探针；默认私有任务仍不能经过 public_only 渠道。
    sqlx::query("UPDATE tasks SET privacy_policy_text = 'public' WHERE task_id = ?")
        .bind(&task.task)
        .execute(&test.pool)
        .await
        .unwrap();
    let model = agent.client.model_client(input.model_access.unwrap());
    let result = model
        .chat_with_request_id(
            "explicit-live-probe",
            vec![ChatMessage {
                role: "user".to_owned(),
                content: "Reply only OK.".to_owned(),
                tool_call_id: None,
                tool_calls: Vec::new(),
            }],
            Vec::new(),
        )
        .await
        .expect("生产 SDK、后端安全客户端与真实上游应完成一次调用");
    assert!(!result.content.trim().is_empty());
    let record = model.call_status("explicit-live-probe").await.unwrap();
    assert_eq!(record.status, "completed");
    assert_eq!(record.usage_status, "pending_reconciliation");
    assert!(record.input_tokens.is_some());
    assert!(record.output_tokens.is_some());
    assert!(
        record.actual_cost.is_none(),
        "供应商自报 cost 未经计价核对，不能直接改写平台额度"
    );
    let counts:(i64,i64,i64)=sqlx::query_as("SELECT (SELECT COUNT(*) FROM model_calls WHERE execution_id = ?), (SELECT COUNT(*) FROM model_selections WHERE execution_id = ?), (SELECT COUNT(*) FROM budget_reservations WHERE execution_id = ? AND reason_code = 'model_call' AND status = 'reserved')")
        .bind(&execution).bind(&execution).bind(&execution).fetch_one(&test.pool).await.unwrap();
    assert_eq!(counts, (1, 1, 1));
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
        "Live model: model={name}; completed; input_tokens={:?}; output_tokens={:?}; exactly one call/selection/reservation; database={} hex={database_hex}",
        record.input_tokens, record.output_tokens, test.database_name
    );
}
