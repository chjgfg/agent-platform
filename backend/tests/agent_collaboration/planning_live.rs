//! 一次显式 AMD 规划请求，验证草稿建议、重启读取和用户确认保存；不执行任务或链上交易。
use super::{Harness, TestAgent, json_response, live_delivery::config::LiveConfig};
use reqwest::{Client, StatusCode};
use serde_json::json;
use std::{format, println, time::Duration};

#[tokio::test]
#[ignore = "显式本机 MySQL 与 AMD 内存凭据；会产生一次真实规划模型请求"]
async fn planning_live_suggestion_survives_restart_and_needs_explicit_confirmation() {
    // 一次真实建议先持久保存；后端重启后仍须用户明确确认，不能自动转成正式步骤。
    let config = LiveConfig::load().await;
    let test = Harness::new().await;
    let environment = [
        ("MODEL_SECRET_LIVE_VALIDATION", config.key.as_str()),
        ("PLATFORM_DNS_RESOLVER", config.resolver.as_str()),
    ];
    let mut backend = test.start_backend_with_environment(&environment).await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let agent = TestAgent::register(&test, "text.dynamic").await;
    config.install(&test, &[&agent]).await;
    let task = json_response(test.http.post(format!("{}/api/v1/tasks", test.base))
        .bearer_auth(token).header("Idempotency-Key", "live-planning-task")
        .json(&json!({"title":"公开需求规划验证","goal":"只用一个 text.dynamic 步骤写一份三句的天气常识介绍。无需外部数据。",
            "budget_total":"100","privacy_policy":"public","input_file_ids":[],
            "output_requirements":{"format":"text","language":"中文"}})).send().await.unwrap()).await;
    let id = task["task_id"].as_str().unwrap();
    let path = format!("{}/api/v1/tasks/{id}", test.base);
    let body = json!({"task_version_id":task["task_version_id"],"planner_agent_id":agent.id,"max_cost":"2"});
    // 上游最长 120 秒，专项客户端允许收尾；若结果未知，测试失败而不重发收费请求。
    let http = Client::builder()
        .timeout(Duration::from_secs(150))
        .build()
        .unwrap();
    let proposal = json_response(
        http.post(format!("{path}/plan-proposals"))
            .bearer_auth(token)
            .header("Idempotency-Key", "live-planning-original")
            .json(&body)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        proposal["status"], "ready",
        "真实模型必须给出合规建议；失败不自动追加模型请求"
    );
    assert_eq!(proposal["available_budget"], "98");
    assert!(!proposal.to_string().contains(&config.key));
    let count: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM task_steps), (SELECT COUNT(*) FROM execution_runs)",
    )
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(count, (0, 0), "模型建议不能自己变成执行计划");
    let ledger: (String, String, String) = sqlx::query_as("SELECT c.status, c.usage_status, b.status FROM model_calls c JOIN budget_reservations b ON b.reservation_id = c.call_id")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(
        ledger,
        (
            "completed".to_owned(),
            "pending_reconciliation".to_owned(),
            "reserved".to_owned()
        )
    );
    drop(backend);
    backend = test.start_backend_with_environment(&environment).await;
    let history = json_response(
        test.http
            .get(format!("{path}/plan-proposals"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(history, json!([proposal]));
    let replay = json_response(
        test.http
            .post(format!("{path}/plan-proposals"))
            .bearer_auth(token)
            .header("Idempotency-Key", "live-planning-original")
            .json(&body)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        replay, proposal,
        "原请求重放必须读取持久化结果，不能再发一次模型请求"
    );
    let mut edited = proposal["plan"].clone();
    assert!(!edited["steps"].as_array().unwrap().is_empty());
    let mut excessive = edited.clone();
    for step in excessive["steps"].as_array_mut().unwrap() {
        step["budget_limit"] = json!("0");
    }
    excessive["steps"][0]["budget_limit"] = json!("99");
    assert_eq!(
        test.http
            .post(format!("{path}/steps"))
            .bearer_auth(token)
            .header("Idempotency-Key", "too-expensive")
            .json(&excessive)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT,
        "正式计划必须为已有规划费用留出预算"
    );
    // 用户逐项编辑报价和标题，再明确提交正式计划；这里的编辑不能改写原建议。
    for step in edited["steps"].as_array_mut().unwrap() {
        step["budget_limit"] = json!("1");
    }
    edited["steps"][0]["title"] = json!("用户审核后的天气常识介绍");
    let saved = test
        .http
        .post(format!("{path}/steps"))
        .bearer_auth(token)
        .header("Idempotency-Key", "explicit-reviewed-plan")
        .json(&edited)
        .send()
        .await
        .unwrap();
    assert!(saved.status().is_success());
    let steps = json_response(
        test.http
            .get(format!("{path}/steps"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let title = steps
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["step_key"] == edited["steps"][0]["step_key"])
        .unwrap();
    assert_eq!(title["title"], edited["steps"][0]["title"]);
    let final_state: (String, i64, i64, i64) = sqlx::query_as("SELECT t.status, (SELECT COUNT(*) FROM model_calls), (SELECT COUNT(*) FROM execution_runs), (SELECT COUNT(*) FROM task_steps) FROM tasks t WHERE task_id = ?")
        .bind(id).fetch_one(&test.pool).await.unwrap();
    assert_eq!(
        final_state,
        (
            "Draft".to_owned(),
            1,
            0,
            edited["steps"].as_array().unwrap().len() as i64
        )
    );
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
        "Planning live: one real AMD suggestion; restart/replay retained; explicit edited plan; one call/zero executions; database={}",
        test.database_name
    );
    drop(backend);
}
