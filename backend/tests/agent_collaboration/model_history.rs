//! 模型历史 API 的权限、分页和精确数值验收，明确区分生产记录与协议夹具。
use super::{Harness, TestAgent, json_response};
use platform_agent_sdk::{AgentError, ModelClient};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{collections::BTreeSet, format, matches};

/// 查询同时覆盖真实调用和显式历史夹具；夹具不冒称已向供应商发送请求。
pub(super) async fn verify_history(
    test: &Harness,
    token: &str,
    agent: &TestAgent,
    model: &ModelClient,
    task: &str,
    execution: &str,
) {
    // 用真实记录与明确夹具分别检验权限、游标和大整数精度，不把夹具当成供应商请求。
    let path = format!("{}/api/v1/tasks/{task}/model-calls", test.base);
    assert_eq!(
        test.http.get(&path).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let other_user = test.login().await;
    assert_eq!(
        test.http
            .get(&path)
            .bearer_auth(other_user["token"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let other_agent = TestAgent::register(test, "history.other").await;
    let lookup = format!("{}/api/v1/agent/model/calls", test.base);
    assert_eq!(
        test.http
            .get(&lookup)
            .bearer_auth(&other_agent.token)
            .query(&[("execution_id", execution), ("request_id", "before-cancel")])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        test.http
            .get(&lookup)
            .bearer_auth(&agent.token)
            .header("x-agent-version-id", "wrong-version")
            .query(&[("execution_id", execution), ("request_id", "before-cancel")])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert!(matches!(
        model.call_status("missing-request").await.unwrap_err(),
        AgentError::Http {
            status: StatusCode::NOT_FOUND,
            ..
        }
    ));
    let status = model.call_status("before-cancel").await.unwrap();
    assert_eq!(status.status, "failed");
    assert_eq!(status.reserved_amount.as_deref(), Some("2"));
    assert_eq!(status.reservation_status.as_deref(), Some("released"));
    assert_eq!(status.actual_cost, None);
    // 取消不撤销历史读取权限；同一条记录的 request_id 采用精确大小写匹配。
    assert!(matches!(
        model.call_status("BEFORE-CANCEL").await.unwrap_err(),
        AgentError::Http {
            status: StatusCode::NOT_FOUND,
            ..
        }
    ));
    let first = json_response(
        test.http
            .get(&path)
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    let serialized = serde_json::to_string(&first).unwrap();
    for forbidden in [
        "secret_ref",
        "secret_ciphertext",
        "credential_id",
        "credential_version",
        "base_url",
        "access_token",
        "error_text",
        "messages",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "公开账本不得含 {forbidden}"
        );
    }
    for bad in ["0", "101"] {
        assert_eq!(
            test.http
                .get(&path)
                .bearer_auth(token)
                .query(&[("limit", bad)])
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        test.http
            .get(&path)
            .bearer_auth(token)
            .query(&[("before", "foreign-or-missing")])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    // 三种状态与大整数夹具，创建时间故意相同，证明第二排序键不会漏行或重复。
    for (suffix, state) in [("x", "pending"), ("y", "unknown"), ("z", "completed")] {
        insert_history_fixture(test, suffix, state, false).await;
    }
    let page = json_response(
        test.http
            .get(&path)
            .bearer_auth(token)
            .query(&[("limit", "2")])
            .send()
            .await
            .unwrap(),
    )
    .await;
    let mut ids = BTreeSet::new();
    for item in page["items"].as_array().unwrap() {
        assert!(ids.insert(item["call_id"].as_str().unwrap().to_owned()));
        assert_eq!(item["input_tokens"], "9007199254740993");
        assert_eq!(item["actual_cost"], "9007199254740993");
    }
    let cursor = page["next_cursor"].as_str().unwrap();
    // 新记录到达后继续向旧记录翻页，不把新记录混进旧页，也不跳过原记录。
    insert_history_fixture(test, "newer", "pending", true).await;
    let next = json_response(
        test.http
            .get(&path)
            .bearer_auth(token)
            .query(&[("limit", "2"), ("before", cursor)])
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(next["items"].as_array().unwrap().len(), 2);
    for item in next["items"].as_array().unwrap() {
        assert!(ids.insert(item["call_id"].as_str().unwrap().to_owned()));
    }
    assert_eq!(ids.len(), 4);
    assert!(!ids.contains("history-newer"));
    assert_eq!(next["next_cursor"], Value::Null);
    let admin = json_response(
        test.http
            .get(&path)
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(admin["items"].as_array().unwrap().len(), 5);
    verify_organization_access(test, token, &other_user).await;
    println!(
        "Model history: owner/admin allowed; foreign user/Agent=404; wrong version=409; exact request ID; SDK retained failed request; same-second cursor 4 records once; concurrent newer excluded; bigint exact/null preserved; secret fields absent"
    );
}

/// 邀请、接受和撤权都经过生产 API；只读成员可以读组织任务，停用后立即失去读取权限。
async fn verify_organization_access(test: &Harness, owner_token: &str, viewer: &Value) {
    let organization = json_response(
        test.http
            .post(format!("{}/api/v1/organizations", test.base))
            .bearer_auth(owner_token)
            .header("Idempotency-Key", "history-org-create")
            .json(&json!({"name":"模型账本只读权限专项"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let organization_id = organization["organization_id"].as_str().unwrap();
    let viewer_token = viewer["token"].as_str().unwrap();
    let viewer_id = viewer["user_id"].as_str().unwrap();
    let invitation = json_response(test.http.post(format!("{}/api/v1/organizations/{organization_id}/invitations", test.base))
        .bearer_auth(owner_token).header("Idempotency-Key", "history-org-invite")
        .json(&json!({"expected_version":organization["version"],"recipient_user_id":viewer_id,"role":"viewer"}))
        .send().await.unwrap()).await;
    let accepted = test
        .http
        .post(format!(
            "{}/api/v1/organization-invitations/{}/accept",
            test.base,
            invitation["invitation_id"].as_str().unwrap()
        ))
        .bearer_auth(viewer_token)
        .header("Idempotency-Key", "history-org-accept")
        .send()
        .await
        .unwrap();
    assert!(accepted.status().is_success());
    let task = json_response(test.http.post(format!("{}/api/v1/tasks", test.base))
        .bearer_auth(owner_token).header("Idempotency-Key", "history-org-task")
        .json(&json!({"organization_id":organization_id,"title":"组织模型账本任务","goal":"只验证组织读取权限",
            "budget_total":"1","input_file_ids":[],"output_requirements":{}})).send().await.unwrap()).await;
    let task_id = task["task_id"].as_str().unwrap();
    let path = format!("{}/api/v1/tasks/{task_id}/model-calls", test.base);
    let page = json_response(
        test.http
            .get(&path)
            .bearer_auth(viewer_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(page["items"], json!([]));
    let detail = json_response(
        test.http
            .get(format!(
                "{}/api/v1/organizations/{organization_id}",
                test.base
            ))
            .bearer_auth(owner_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let revoked = test.http.put(format!("{}/api/v1/organizations/{organization_id}/members/{viewer_id}", test.base))
        .bearer_auth(owner_token).header("Idempotency-Key", "history-org-disable")
        .json(&json!({"expected_version":detail["organization"]["version"],"role":"viewer","active":false}))
        .send().await.unwrap();
    assert!(revoked.status().is_success());
    assert_eq!(
        test.http
            .get(&path)
            .bearer_auth(viewer_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    println!(
        "Model history organization: real invite/accept; viewer allowed; member disabled then history=404"
    );
}

async fn insert_history_fixture(test: &Harness, suffix: &str, status: &str, newer: bool) {
    sqlx::query("INSERT INTO model_calls (call_id, selection_id, task_id, step_id, execution_id, agent_id, channel_id, model_name, request_id, status, input_tokens, actual_cost, usage_status, error_text, created_at) SELECT ?, selection_id, task_id, step_id, execution_id, agent_id, channel_id, model_name, ?, ?, 9007199254740993, 9007199254740993, 'unknown', 'fixture-sensitive-error-must-not-leak', TIMESTAMPADD(SECOND, ?, created_at) FROM model_calls WHERE request_id = 'before-cancel'")
        .bind(format!("history-{suffix}")).bind(format!("fixture-{suffix}")).bind(status).bind(if newer {1} else {0}).execute(&test.pool).await.unwrap();
}
