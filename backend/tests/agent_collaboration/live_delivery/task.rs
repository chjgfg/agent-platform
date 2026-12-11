//! 平台任务和依赖走正式 API；链资金是明确隔离夹具，不调用 RPC。
use super::super::{Harness, TestAgent, json_response, seed_projection};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::format;

pub(super) async fn create(test: &Harness, token: &str, agents: &[&TestAgent]) -> (String, String) {
    // 任务与依赖通过正式 API 创建，资金证明仅在隔离库注入，不发送链上交易。
    let created = json_response(test.http.post(format!("{}/api/v1/tasks",test.base))
        .bearer_auth(token).header("Idempotency-Key","live-delivery-task")
        .json(&json!({"title":"真实模型双 Agent 文件协作", "goal":"生成公开事实后根据文件汇总",
            "budget_total":"100", "input_file_ids":[],"output_requirements":{"format":"text","max_sentences":3}}))
        .send().await.unwrap()).await;
    let task = created["task_id"].as_str().unwrap().to_owned();
    let version = created["task_version_id"].as_str().unwrap().to_owned();
    let saved = test.http.post(format!("{}/api/v1/tasks/{task}/steps",test.base)).bearer_auth(token)
        .json(&json!({"task_version_id":version,"steps":[
            {"step_key":"source","title":"公开资料", "description":"请用一句中文说明水的化学式是 H2O。只输出这一句。",
                "capability_key":"live.source","budget_limit":"10","depends_on":[]},
            {"step_key":"report","title":"文件汇总", "description":"请根据上游文件写一句中文结论，并原样保留 H2O。只输出这一句。",
                "capability_key":"live.report","budget_limit":"10","depends_on":["source"]}
        ]})).send().await.unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);
    let steps = json_response(
        test.http
            .get(format!("{}/api/v1/tasks/{task}/steps", test.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    seed_projection(test, &version).await;
    for (index, agent) in agents.iter().enumerate() {
        sqlx::query("INSERT INTO chain_step_bindings (step_id, task_version_id, milestone_index, agent_id, agent_version_id, beneficiary) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(steps[index]["step_id"].as_str().unwrap()).bind(&version).bind(index as i32)
            .bind(&agent.id).bind(&agent.version).bind(bs58::encode(agent.key.verifying_key().to_bytes()).into_string())
            .execute(&test.pool).await.unwrap();
    }
    // 所有提示都是本测试固定的公开内容；不把默认私有任务发送到公开渠道。
    sqlx::query(
        "UPDATE tasks SET status = 'Funded', privacy_policy_text = 'public' WHERE task_id = ?",
    )
    .bind(&task)
    .execute(&test.pool)
    .await
    .unwrap();
    (task, version)
}

pub(super) async fn approve(test: &Harness, token: &str, task: &str, version: &str) {
    let artifacts = json_response(
        test.http
            .get(format!("{}/api/v1/tasks/{task}/artifacts", test.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(artifacts.as_array().unwrap().len(), 2);
    let ids: Vec<Value> = artifacts
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["artifact_id"].clone())
        .collect();
    let response = test
        .http
        .post(format!("{}/api/v1/tasks/{task}/review", test.base))
        .bearer_auth(token)
        .header("Idempotency-Key", "live-delivery-review")
        .json(
            &json!({"task_version_id":version,"expected_review_count":0,"artifact_ids":ids,
            "decision":"approve","feedback":"公开事实与交付文件验收通过"}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE task_id = ?")
        .bind(task)
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(status, "Completed");
}
