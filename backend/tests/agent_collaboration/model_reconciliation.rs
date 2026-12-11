//! 费用核对专项：真实 HTTP 与 MySQL，供应商账单和资金仍明确使用协议夹具。
use std::format;

use reqwest::StatusCode;
use serde_json::{Value, json};

use super::{Harness, TestAgent, json_response};

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；不调用供应商或区块链"]
async fn agent_model_reconciliation_is_atomic_and_preserves_budget_truth() {
    // 账单证据为夹具，API 与改账事务使用生产入口，核对并发重放和预算实际变化。
    let test = Harness::new().await;
    let fake_key = format!("test-only-{}", uuid::Uuid::new_v4().simple());
    let backend = test
        .start_backend_with_environment(&[("MODEL_SECRET_INTEGRATION_ONLY", &fake_key)])
        .await;
    let user = test.login().await;
    let token = user["token"].as_str().unwrap();
    let agent = TestAgent::register(&test, "reconciliation.fixture").await;
    let task = json_response(
        test.http
            .post(format!("{}/api/v1/tasks", test.base))
            .bearer_auth(token)
            .header("Idempotency-Key", "reconciliation-task")
            .json(
                &json!({"title":"模型费用专项","goal":"明确夹具，不发送供应商请求",
            "budget_total":"10","input_file_ids":[],"output_requirements":{}}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    let task_id = task["task_id"].as_str().unwrap();
    for (call, status, usage, budget) in [
        ("lower", "completed", "pending_reconciliation", "reserved"),
        ("zero", "unknown", "unknown", "unknown"),
        ("over", "completed", "pending_reconciliation", "reserved"),
        ("pending", "pending", "unknown", "reserved"),
        ("not-sent", "failed", "not_applicable", "released"),
    ] {
        fixture(&test, &task, &agent.id, call, status, usage, budget).await;
    }
    let path = format!("{}/api/v1/model-calls/lower/reconciliation", test.base);
    let body = evidence("1");
    let send = |auth: Option<&str>, key: &str, body: &Value| {
        let request = test
            .http
            .post(&path)
            .header("Idempotency-Key", key)
            .json(body);
        if let Some(token) = auth {
            request.bearer_auth(token)
        } else {
            request
        }
    };
    assert_eq!(
        send(None, "denied", &body).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    for supplied in [token, &agent.token] {
        assert_eq!(
            send(Some(supplied), "denied", &body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    // 两个同键请求真正并发；成功只能落一笔对账、一笔审计和一条幂等记录。
    let (left, right) = tokio::join!(
        send(Some(&test.admin_token), "reconcile-lower", &body).send(),
        send(Some(&test.admin_token), "reconcile-lower", &body).send()
    );
    assert_eq!(left.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(right.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(
        send(Some(&test.admin_token), "reconcile-lower", &evidence("2"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(Some(&test.admin_token), "another-key", &body)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    for call in ["pending", "not-sent"] {
        assert_eq!(
            reconcile(&test, call, &evidence("0"), call).await,
            StatusCode::CONFLICT
        );
    }
    for (key, bad) in [
        ("fraction", evidence("1.5")),
        ("negative", evidence("-1")),
        (
            "missing-proof",
            json!({"actual_cost":"0","evidence_sha256":"","pricing_sha256":"a".repeat(64)}),
        ),
    ] {
        assert_eq!(
            reconcile(&test, "zero", &bad, key).await,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        reconcile(&test, "missing", &body, "missing").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        reconcile(&test, "zero", &evidence("0"), "zero").await,
        StatusCode::NO_CONTENT
    );
    // 超过单次预留和整个任务预算，必须记录真实金额；不能截断账单或伪装为零。
    assert_eq!(
        reconcile(&test, "over", &evidence("9007199254740993"), "over").await,
        StatusCode::NO_CONTENT
    );
    let page = json_response(
        test.http
            .get(format!("{}/api/v1/tasks/{task_id}/model-calls", test.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let rows = page["items"].as_array().unwrap();
    let lower = rows.iter().find(|row| row["call_id"] == "lower").unwrap();
    assert_eq!(lower["reserved_amount"], "2");
    assert_eq!(lower["actual_cost"], "1");
    assert_eq!(lower["accounted_amount"], "1");
    assert_eq!(lower["usage_status"], "reconciled");
    assert_eq!(lower["reservation_status"], "spent");
    let zero = rows.iter().find(|row| row["call_id"] == "zero").unwrap();
    assert_eq!(zero["status"], "unknown", "确认费用不能伪造模型结果");
    assert_eq!(zero["actual_cost"], "0");
    assert_eq!(zero["reservation_status"], "released");
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM model_cost_reconciliations), (SELECT COUNT(*) FROM audit_events WHERE action_code = 'model_cost_reconciled'), (SELECT COUNT(*) FROM idempotency_keys WHERE operation_code = 'reconcile_model_cost')")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(counts, (3, 3, 3));
    let over: (String, String) = sqlx::query_as("SELECT CAST(r.original_reserved_amount AS CHAR), CAST(b.amount AS CHAR) FROM model_cost_reconciliations r JOIN budget_reservations b ON b.reservation_id = r.call_id WHERE r.call_id = 'over'")
        .fetch_one(&test.pool).await.unwrap();
    assert!(over.0.starts_with("2."));
    assert!(over.1.starts_with("9007199254740993."));
    let audited: String = sqlx::query_scalar("SELECT details_text FROM audit_events WHERE resource_id = 'over' AND action_code = 'model_cost_reconciled'")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&audited).unwrap()["budget_exceeded"],
        true
    );
    let record = json_response(
        test.http
            .get(&path)
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(record["actual_cost"], "1");
    assert_eq!(record["original_reserved_amount"], "2");
    assert_eq!(record["evidence_sha256"], "a".repeat(64));
    assert_eq!(record["pricing_sha256"], "b".repeat(64));
    assert_eq!(
        test.http
            .get(&path)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    verify_live_budget(&test, token).await;
    // 重启后读回同一核对记录，原幂等键仍返回 204，费用没有再次变化。
    drop(backend);
    let _restarted = test.start_backend().await;
    let reopened = json_response(
        test.http
            .get(&path)
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(record, reopened);
    assert_eq!(
        reconcile(&test, "lower", &body, "reconcile-lower").await,
        StatusCode::NO_CONTENT
    );
    let hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let expected: String = test
        .database_name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(hex, expected);
    let metadata: (i64, i64, i64, i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM information_schema.tables WHERE table_schema=DATABASE() AND table_name='model_cost_reconciliations' AND table_comment <> ''), (SELECT COUNT(*) FROM information_schema.columns WHERE table_schema=DATABASE() AND table_name='model_cost_reconciliations'), (SELECT COUNT(*) FROM information_schema.columns WHERE table_schema=DATABASE() AND table_name='model_cost_reconciliations' AND column_comment <> ''), (SELECT COUNT(*) FROM information_schema.referential_constraints WHERE constraint_schema=DATABASE()), (SELECT COUNT(*) FROM platform_schema_migrations WHERE migration_id='platform_schema_v9_model_reconciliation' AND status='completed')")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(metadata, (1, 11, 11, 0, 1));
    println!(
        "Model reconciliation: same-key concurrent=204/204; changed/new key=409; pending/not-sent=409; proof/amount=400; lower=spent1/original2; unknown zero=released; bigint overrun preserved; records/audits/keys=3/3/3; database={}",
        test.database_name
    );
}

/// 真实 Running 执行中验证核对释放额度和超额阻断，不能只断言数据库算式。
async fn verify_live_budget(test: &Harness, token: &str) {
    use super::{
        cancellation::create_funded_task_with_budget,
        dispatch,
        model_calls::{channel, chat},
    };
    let agent = TestAgent::register(test, "cancellation.dynamic").await;
    let task = create_funded_task_with_budget(
        test,
        token,
        &agent,
        "reconciliation-live-budget",
        "100",
        "10",
    )
    .await;
    let execution = dispatch(test, &task.task).await;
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
    let channel_id = channel(test, "reconciliation-private", true).await;
    let saved = test.http.put(format!("{}/api/v1/agents/{}/model-policy", test.base, agent.id))
        .bearer_auth(&test.admin_token).json(&json!({"candidates":[{"channel_id":channel_id,"model_name":"fixture-model","max_cost":"20"}]}))
        .send().await.unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);
    let task_view = json!({"task_id":task.task,"task_version_id":task.version});
    fixture(
        test,
        &task_view,
        &agent.id,
        "live-lower",
        "completed",
        "pending_reconciliation",
        "reserved",
    )
    .await;
    sqlx::query("UPDATE budget_reservations SET amount = 80 WHERE reservation_id = 'live-lower'")
        .execute(&test.pool)
        .await
        .unwrap();
    assert_eq!(
        chat(test, &agent, &execution, "before-release")
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        reconcile(test, "live-lower", &evidence("1"), "live-lower").await,
        StatusCode::NO_CONTENT
    );
    // 10 步骤 + 1 实际费用 + 20 新预留 <= 100，生产预算门放行，随后公网地址门明确拒绝。
    assert_eq!(
        chat(test, &agent, &execution, "after-release")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let state: (String, String) = sqlx::query_as("SELECT c.status, b.status FROM model_calls c JOIN budget_reservations b ON b.reservation_id = c.call_id WHERE c.request_id = 'after-release'")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(state, ("failed".to_owned(), "released".to_owned()));
    fixture(
        test,
        &task_view,
        &agent.id,
        "live-over",
        "unknown",
        "unknown",
        "unknown",
    )
    .await;
    assert_eq!(
        reconcile(test, "live-over", &evidence("100"), "live-over").await,
        StatusCode::NO_CONTENT
    );
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_calls WHERE task_id = ?")
        .bind(&task.task)
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(
        chat(test, &agent, &execution, "after-overrun")
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_calls WHERE task_id = ?")
        .bind(&task.task)
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(before, after, "超支时不能新增调用意图");
    println!(
        "Reconciled live budget: 10+80+20 rejected; 80->1 then new call reaches address gate; overrun 10+1+100 blocks new call with zero new rows"
    );
}

fn evidence(cost: &str) -> Value {
    json!({"actual_cost":cost,"evidence_sha256":"a".repeat(64),"pricing_sha256":"b".repeat(64)})
}

async fn reconcile(test: &Harness, call: &str, body: &Value, key: &str) -> StatusCode {
    test.http
        .post(format!(
            "{}/api/v1/model-calls/{call}/reconciliation",
            test.base
        ))
        .bearer_auth(&test.admin_token)
        .header("Idempotency-Key", key)
        .json(body)
        .send()
        .await
        .unwrap()
        .status()
}

/// 没有对外请求：直接准备生产表中已结束/在途/未发送的账本状态。
async fn fixture(
    test: &Harness,
    task: &Value,
    agent: &str,
    call: &str,
    status: &str,
    usage: &str,
    budget: &str,
) {
    let task_id = task["task_id"].as_str().unwrap();
    sqlx::query("INSERT INTO model_calls (call_id, selection_id, task_id, agent_id, channel_id, model_name, request_id, status, usage_status, finished_at, created_at) VALUES (?, 'fixture-selection', ?, ?, 'fixture-channel', 'fixture-model', ?, ?, ?, CASE WHEN ? = 'pending' THEN NULL ELSE CURRENT_TIMESTAMP END, CURRENT_TIMESTAMP)")
        .bind(call).bind(task_id).bind(agent).bind(format!("fixture-{call}")).bind(status).bind(usage).bind(status).execute(&test.pool).await.unwrap();
    sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, amount, currency_code, status, reason_code, created_at) VALUES (?, ?, ?, 2, 'platform_units', ?, 'model_call', CURRENT_TIMESTAMP)")
        .bind(call).bind(task_id).bind(task["task_version_id"].as_str().unwrap()).bind(budget).execute(&test.pool).await.unwrap();
}
