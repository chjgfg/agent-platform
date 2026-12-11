//! 真实 API/数据库目录与路由验收；回环上游由公网安全门拒绝，不调用供应商。
use std::{format, println, vec};

use reqwest::StatusCode;
use serde_json::{Value, json};

use super::cancellation::create_funded_task_with_budget;
use super::{Harness, TestAgent, dispatch, json_response};

pub(super) fn definition(name: &str, output: u32, tools: bool) -> Value {
    json!({"model_name":name,"input_modalities":["text"],"output_modalities":["text"],
        "context_tokens":null,"max_output_tokens":output,"tool_calling":tools,"structured_output":false,"status":"active"})
}

fn path(test: &Harness, channel: &str) -> String {
    format!("{}/api/v1/model-channels/{channel}/models", test.base)
}

async fn list(test: &Harness, channel: &str) -> Value {
    json_response(
        test.http
            .get(path(test, channel))
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await
}

/// 只通过公开 API 改能力；修改携原内容摘要，每次新意图使用新的幂等键。
pub(super) async fn save_definition(test: &Harness, channel: &str, definition: Value) {
    let rows = list(test, channel).await;
    let revision = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["definition"]["model_name"] == definition["model_name"])
        .map(|row| row["revision"].clone());
    let response = test
        .http
        .put(path(test, channel))
        .bearer_auth(&test.admin_token)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({"definition":definition,"expected_revision":revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

async fn policy(
    test: &Harness,
    agent: &TestAgent,
    channel: &str,
    names: &[&str],
) -> reqwest::Response {
    let candidates: Vec<_> = names
        .iter()
        .map(|name| json!({"channel_id":channel,"model_name":name,"max_cost":"2"}))
        .collect();
    test.http
        .put(format!(
            "{}/api/v1/agents/{}/model-policy",
            test.base, agent.id
        ))
        .bearer_auth(&test.admin_token)
        .json(&json!({"candidates":candidates}))
        .send()
        .await
        .unwrap()
}

async fn call(
    test: &Harness,
    agent: &TestAgent,
    execution: &str,
    request: &str,
    output: u32,
    tools: Vec<Value>,
) -> reqwest::Response {
    test.http.post(format!("{}/api/v1/agent/model/chat",test.base)).bearer_auth(&agent.token)
        .header("x-agent-version-id",&agent.version)
        .json(&json!({"execution_id":execution,"request_id":request,"messages":[{"role":"user","content":"本地协议夹具，不发送上游"}],"max_output_tokens":output,"tools":tools}))
        .send().await.unwrap()
}

async fn selected(test: &Harness, request: &str) -> (String, String, String) {
    sqlx::query_as("SELECT c.model_name,c.status,b.status FROM model_calls c JOIN budget_reservations b ON b.reservation_id=c.call_id WHERE c.request_id=?")
        .bind(request).fetch_one(&test.pool).await.unwrap()
}

async fn counts(test: &Harness) -> (i64, i64, i64) {
    sqlx::query_as("SELECT (SELECT COUNT(*) FROM model_calls),(SELECT COUNT(*) FROM model_selections),(SELECT COUNT(*) FROM budget_reservations WHERE reason_code='model_call')")
        .fetch_one(&test.pool).await.unwrap()
}

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；目录专项不调用模型或区块链"]
async fn agent_model_catalog_filters_capabilities_and_survives_restart() {
    // 目录与策略均走真实 API；回环候选只到生产拒绝门，不能算真实供应商成功调用。
    let test = Harness::new().await;
    let fake_key = format!("test-only-{}", uuid::Uuid::new_v4().simple());
    let backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake_key)])
        .await;
    let channel = json_response(test.http.post(format!("{}/api/v1/model-channels", test.base))
        .bearer_auth(&test.admin_token)
        .json(&json!({"name":"catalog-fixture","provider_name":"fixture","base_url":"https://127.0.0.1/v1",
            "protocol_type":"openai_chat","privacy_level":"test","allow_private_data":true}))
        .send().await.unwrap()).await;
    let channel = channel["channel_id"].as_str().unwrap();
    let response = test
        .http
        .get(path(&test, channel))
        .bearer_auth(&test.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "管理员必须能读取渠道模型目录"
    );
    assert_eq!(response.json::<Value>().await.unwrap(), json!([]));
    let owner = test.login().await;
    let user_token = owner["token"].as_str().unwrap();
    // 管理目录的权限不能因为前端隐藏了按钮就被当作已经生效。
    for token in [None, Some(user_token)] {
        let request = test.http.get(path(&test, channel));
        let request = match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        };
        assert_eq!(
            request.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        test.http
            .put(path(&test, channel))
            .bearer_auth(user_token)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let model = definition("short", 8, false);
    let body = json!({"definition":model,"expected_revision":null});
    for _ in 0..2 {
        assert_eq!(
            test.http
                .put(path(&test, channel))
                .bearer_auth(&test.admin_token)
                .header("Idempotency-Key", "catalog-create-original")
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    let original = list(&test, channel).await;
    assert_eq!(original.as_array().unwrap().len(), 1);
    let mut changed = body.clone();
    changed["definition"]["max_output_tokens"] = json!(9);
    assert_eq!(
        test.http
            .put(path(&test, channel))
            .bearer_auth(&test.admin_token)
            .header("Idempotency-Key", "catalog-create-original")
            .json(&changed)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    for (index, field, value) in [
        (0, "max_output_tokens", json!(0)),
        (1, "input_modalities", json!(["image"])),
        (2, "context_tokens", json!(1)),
    ] {
        let mut invalid = body.clone();
        invalid["definition"][field] = value;
        assert_eq!(
            test.http
                .put(path(&test, channel))
                .bearer_auth(&test.admin_token)
                .header("Idempotency-Key", format!("invalid-{index}"))
                .json(&invalid)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(list(&test, channel).await, original);
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action_code='channel_model_saved'",
    )
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(audit, 1, "原键重试只留一次审计");
    let stale = json!({"definition":definition("short",16,false),"expected_revision":original[0]["revision"]});
    save_definition(&test, channel, definition("short", 9, false)).await;
    assert_eq!(
        test.http
            .put(path(&test, channel))
            .bearer_auth(&test.admin_token)
            .header("Idempotency-Key", "stale-write")
            .json(&stale)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    save_definition(&test, channel, definition("text", 32, false)).await;
    save_definition(&test, channel, definition("tools", 32, true)).await;
    verify_concurrent_catalog_writes(&test, channel).await;
    let saved = test.http.post(format!("{}/api/v1/model-credentials",test.base)).bearer_auth(&test.admin_token)
        .json(&json!({"channel_id":channel,"secret_ref":"env:MODEL_SECRET_INTEGRATION_ONLY","key_version":"fixture-v1"})).send().await.unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);
    let schema =
        json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]});
    let agent = TestAgent::register_with_tools(&test,"cancellation.dynamic",vec![json!({"tool_key":"word_count","description":"统计文本","permission_level":"read","input_schema":schema})]).await;
    assert_eq!(
        policy(&test, &agent, channel, &["missing"]).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        policy(&test, &agent, channel, &["Short"]).await.status(),
        StatusCode::CONFLICT,
        "模型名精确比较，不受数据库忽略大小写影响"
    );
    assert_eq!(
        policy(&test, &agent, channel, &["short", "text", "tools"])
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let task =
        create_funded_task_with_budget(&test, user_token, &agent, "catalog-routing", "100", "10")
            .await;
    let execution = dispatch(&test, &task.task).await;
    let input = agent.client.poll_task().await.unwrap().unwrap();
    assert_eq!(input.execution_id, execution);
    assert_eq!(input.tool_permissions.len(), 1);
    let tool = json!({"type":"function","function":{"name":"word_count","description":"统计文本","parameters":schema}});
    assert_eq!(
        call(&test, &agent, &execution, "catalog-text", 16, vec![])
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        selected(&test, "catalog-text").await,
        (
            "text".to_owned(),
            "failed".to_owned(),
            "released".to_owned()
        )
    );
    assert_eq!(
        call(
            &test,
            &agent,
            &execution,
            "catalog-tools",
            16,
            vec![tool.clone()]
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(selected(&test, "catalog-tools").await.0, "tools");
    let before = counts(&test).await;
    assert_eq!(
        call(&test, &agent, &execution, "catalog-too-large", 33, vec![])
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let mut disabled = definition("tools", 32, true);
    disabled["status"] = json!("disabled");
    save_definition(&test, channel, disabled).await;
    assert_eq!(
        call(
            &test,
            &agent,
            &execution,
            "catalog-disabled",
            16,
            vec![tool]
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        counts(&test).await,
        before,
        "能力拒绝不登记调用、选择或预留"
    );
    assert_eq!(
        policy(&test, &agent, channel, &["tools"]).await.status(),
        StatusCode::CONFLICT
    );
    // 失败策略保存必须整笔回滚，旧候选仍可读；停用不删除旧选择及审计证据。
    let persisted_policy = json_response(
        test.http
            .get(format!(
                "{}/api/v1/agents/{}/model-policy",
                test.base, agent.id
            ))
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(persisted_policy["candidates"].as_array().unwrap().len(), 3);
    let persisted = list(&test, channel).await;
    drop(backend);
    let _backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake_key)])
        .await;
    assert_eq!(list(&test, channel).await, persisted);
    assert_eq!(
        call(
            &test,
            &agent,
            &execution,
            "catalog-after-restart",
            16,
            vec![]
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(selected(&test, "catalog-after-restart").await.0, "text");
    let hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(
        hex,
        test.database_name
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>()
    );
    println!(
        "Catalog: create/retry/stale/invalid/auth; concurrent revision conflict and same-key replay; exact names; text/tools/output/disable selection; rejected calls leave counts unchanged; restart preserved; database={} hex={hex}",
        test.database_name
    );
}

/// 同一内容版本的竞争只能成功一次；相同业务请求并发重传只能新增一条审计。
async fn verify_concurrent_catalog_writes(test: &Harness, channel: &str) {
    save_definition(test, channel, definition("concurrent", 8, false)).await;
    let rows = list(test, channel).await;
    let revision = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["definition"]["model_name"] == "concurrent")
        .unwrap()["revision"]
        .clone();
    let write = |key: &str, output| {
        test.http.put(path(test, channel))
        .bearer_auth(&test.admin_token).header("Idempotency-Key", key)
        .json(&json!({"definition":definition("concurrent",output,false),"expected_revision":revision})).send()
    };
    let (first, second) = tokio::join!(write("race-first", 16), write("race-second", 24));
    let statuses = [first.unwrap().status(), second.unwrap().status()];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::NO_CONTENT)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::CONFLICT)
            .count(),
        1
    );
    let model = list(test, channel)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["definition"]["model_name"] == "concurrent")
        .unwrap()
        .clone();
    assert_eq!(
        model["definition"]["max_output_tokens"],
        if statuses[0] == StatusCode::NO_CONTENT {
            json!(16)
        } else {
            json!(24)
        }
    );
    let replay = || {
        test.http.put(path(test, channel)).bearer_auth(&test.admin_token)
        .header("Idempotency-Key", "race-same-request")
        .json(&json!({"definition":definition("concurrent",32,false),"expected_revision":model["revision"]})).send()
    };
    let (first, second) = tokio::join!(replay(), replay());
    assert_eq!(first.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(second.unwrap().status(), StatusCode::NO_CONTENT);
    let audits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action_code='channel_model_saved' AND resource_id=?")
        .bind(model["channel_model_id"].as_str().unwrap()).fetch_one(&test.pool).await.unwrap();
    assert_eq!(
        audits, 3,
        "一次新增、一次竞争成功、一次同键提交，共三条审计"
    );
}
