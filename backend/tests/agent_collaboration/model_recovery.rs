//! 遗留调用恢复专项：真实重启与命令，调用意图是明确的数据库夹具，不冒称供应商崩溃测试。
use std::{format, println};

use reqwest::StatusCode;
use serde_json::{Value, json};

use super::{Harness, TestAgent, json_response};

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；不调用供应商或区块链"]
async fn agent_model_recovery_preserves_unknown_budget_after_restart() {
    // 先保存遗留在途夹具再重启和扫描，检查费用保留、审计唯一以及下一批可以继续。
    let test = Harness::new().await;
    let backend = test.start_backend().await;
    let user = test.login().await;
    let token = user["token"].as_str().unwrap();
    let agent = TestAgent::register(&test, "recovery.fixture").await;
    let task = json_response(test.http.post(format!("{}/api/v1/tasks", test.base))
        .bearer_auth(token).header("Idempotency-Key", "model-recovery-task")
        .json(&json!({"title":"模型遗留意图恢复","goal":"数据库夹具，不请求供应商","budget_total":"100","input_file_ids":[],"output_requirements":{}}))
        .send().await.unwrap()).await;
    let task_id = task["task_id"].as_str().unwrap();
    for (call, status, seconds, budget) in [
        ("stale", "pending", 600, "reserved"),
        ("recent", "pending", 0, "reserved"),
        ("completed", "completed", 600, "reserved"),
        ("missing-budget", "pending", 600, "missing"),
        ("legacy-start", "pending", 600, "reserved"),
        ("wrong-scope", "pending", 600, "reserved"),
        ("wrong-unit", "pending", 600, "reserved"),
        ("spent-budget", "pending", 600, "spent"),
    ] {
        fixture(&test, &task, &agent.id, call, (status, seconds, budget)).await;
    }
    sqlx::query("UPDATE model_calls SET started_at = NULL WHERE call_id = 'legacy-start'")
        .execute(&test.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE budget_reservations SET execution_id = 'another-execution' WHERE reservation_id = 'wrong-scope'").execute(&test.pool).await.unwrap();
    sqlx::query("UPDATE budget_reservations SET currency_code = 'other-unit' WHERE reservation_id = 'wrong-unit'").execute(&test.pool).await.unwrap();
    // 进程强制退出后重启同库；不借内存表判断旧调用是否曾经发送。
    drop(backend);
    let backend = test.start_backend().await;
    let first = test.recover_model_calls().await;
    assert_eq!(first["recovered"], 6);
    assert_eq!(first["requires_review"], 4);
    let second = test.recover_model_calls().await;
    assert_eq!(second["recovered"], 0);
    let stale: (String, String, bool, String, String, bool, bool) = sqlx::query_as("SELECT c.status, c.usage_status, c.finished_at IS NOT NULL, b.status, CAST(b.amount AS CHAR), c.input_tokens IS NULL, c.actual_cost IS NULL FROM model_calls c JOIN budget_reservations b ON b.reservation_id = c.call_id WHERE c.call_id = 'stale'")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(
        (
            stale.0.as_str(),
            stale.1.as_str(),
            stale.2,
            stale.3.as_str()
        ),
        ("unknown", "unknown", true, "unknown")
    );
    assert!(stale.4.starts_with("2."));
    assert!(stale.5 && stale.6, "不能伪造 token 或零费用");
    let unaffected: (String, String) = sqlx::query_as("SELECT (SELECT status FROM model_calls WHERE call_id = 'recent'), (SELECT status FROM model_calls WHERE call_id = 'completed')")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(unaffected, ("pending".to_owned(), "completed".to_owned()));
    let audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action_code = 'model_call_recovered_unknown'",
    )
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(audits, 6, "重复扫描不能产生重复恢复审计");
    for (call, budget_status) in [
        ("wrong-scope", "reserved"),
        ("wrong-unit", "reserved"),
        ("spent-budget", "spent"),
    ] {
        let unchanged: (String, String, String) = sqlx::query_as("SELECT c.status, c.error_code, b.status FROM model_calls c JOIN budget_reservations b ON b.reservation_id = c.call_id WHERE c.call_id = ?").bind(call).fetch_one(&test.pool).await.unwrap();
        assert_eq!(
            unchanged,
            (
                "unknown".to_owned(),
                "model_recovery_budget_review".to_owned(),
                budget_status.to_owned()
            )
        );
    }
    // 两个独立命令并发扫描同一批；任务锁下重查保证每个调用只有一个恢复审计。
    for call in ["concurrent-a", "concurrent-b"] {
        fixture(&test, &task, &agent.id, call, ("pending", 600, "reserved")).await;
    }
    let (left, right) = tokio::join!(test.recover_model_calls(), test.recover_model_calls());
    assert_eq!(
        left["recovered"].as_u64().unwrap() + right["recovered"].as_u64().unwrap(),
        2
    );
    let concurrency_audits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action_code = 'model_call_recovered_unknown' AND resource_id IN ('concurrent-a','concurrent-b')").fetch_one(&test.pool).await.unwrap();
    assert_eq!(concurrency_audits, 2);
    // 仅在隔离库注入审计失败；调用与预算必须一起回滚，然后移除故障重试。
    fixture(
        &test,
        &task,
        &agent.id,
        "rollback",
        ("pending", 600, "reserved"),
    )
    .await;
    // MySQL 8.0.12 不支持通过预处理协议创建触发器；此处是常量故障 DDL，走原始协议。
    sqlx::raw_sql("CREATE TRIGGER reject_recovery_audit BEFORE INSERT ON audit_events FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'integration-only audit failure'").execute(&test.pool).await.unwrap();
    let failed = test.run_model_recovery_command().await;
    assert!(!failed.status.success(), "审计失败不能报告恢复成功");
    let rollback: (String, String) = sqlx::query_as("SELECT c.status, b.status FROM model_calls c JOIN budget_reservations b ON b.reservation_id = c.call_id WHERE c.call_id = 'rollback'").fetch_one(&test.pool).await.unwrap();
    assert_eq!(rollback, ("pending".to_owned(), "reserved".to_owned()));
    sqlx::raw_sql("DROP TRIGGER reject_recovery_audit")
        .execute(&test.pool)
        .await
        .unwrap();
    assert_eq!(test.recover_model_calls().await["recovered"], 1);
    // 65 个遗留调用分两次完成，证明一次命令有界且下一批能继续前进。
    for index in 0..65 {
        fixture(
            &test,
            &task,
            &agent.id,
            &format!("batch-{index:02}"),
            ("pending", 600, "reserved"),
        )
        .await;
    }
    assert_eq!(test.recover_model_calls().await["recovered"], 64);
    assert_eq!(test.recover_model_calls().await["recovered"], 1);
    // 恢复后的正常预算仍可走上一增量的人工核对；异常预算保留问题，不能伪装已释放。
    let body =
        json!({"actual_cost":"1","evidence_sha256":"a".repeat(64),"pricing_sha256":"b".repeat(64)});
    let reconciled = test
        .http
        .post(format!(
            "{}/api/v1/model-calls/stale/reconciliation",
            test.base
        ))
        .bearer_auth(&test.admin_token)
        .header("Idempotency-Key", "recovered-cost")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(reconciled.status(), StatusCode::NO_CONTENT);
    drop(backend);
    let _backend = test.start_backend().await;
    let page = json_response(
        test.http
            .get(format!(
                "{}/api/v1/tasks/{task_id}/model-calls?limit=100",
                test.base
            ))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let record = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["call_id"] == "stale")
        .unwrap();
    assert_eq!(record["status"], "unknown");
    assert_eq!(record["actual_cost"], "1");
    assert_eq!(record["reserved_amount"], "2");
    assert_eq!(record["accounted_amount"], "1");
    assert_eq!(test.recover_model_calls().await["recovered"], 0);
    fixture(
        &test,
        &task,
        &agent.id,
        "worker-stale",
        ("pending", 600, "reserved"),
    )
    .await;
    let worker = test.start_worker_without_chain();
    let mut worker_recovered = false;
    for _ in 0..100 {
        let status: String =
            sqlx::query_scalar("SELECT status FROM model_calls WHERE call_id = 'worker-stale'")
                .fetch_one(&test.pool)
                .await
                .unwrap();
        if status == "unknown" {
            worker_recovered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    drop(worker);
    assert!(worker_recovered, "生产 worker 必须实际调用恢复模块");
    let totals: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM model_calls), (SELECT COUNT(*) FROM budget_reservations), (SELECT COUNT(*) FROM audit_events WHERE action_code = 'model_call_recovered_unknown')").fetch_one(&test.pool).await.unwrap();
    assert_eq!(totals, (77, 76, 75), "恢复不新建调用或预算，审计每笔一次");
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
    let schema: (i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM platform_schema_migrations WHERE migration_id = 'platform_schema_v10_model_recovery' AND status = 'completed'), (SELECT COUNT(*) FROM information_schema.statistics WHERE table_schema = DATABASE() AND table_name = 'model_calls' AND index_name = 'idx_model_calls_recovery')").fetch_one(&test.pool).await.unwrap();
    assert_eq!(schema, (1, 3), "v10 迁移完成且恢复索引含三个字段");
    println!(
        "Model recovery: stale/legacy->unknown; recent/completed unchanged; 4 inconsistent budgets preserved; concurrent exactly once; audit failure rolls back; batches64/1; cost reconciliation survives restart; database={}",
        test.database_name
    );
}

async fn fixture(
    test: &Harness,
    task: &Value,
    agent: &str,
    call: &str,
    snapshot: (&str, i32, &str),
) {
    let (status, age, budget) = snapshot;
    sqlx::query("INSERT INTO model_calls (call_id, selection_id, task_id, agent_id, channel_id, model_name, request_id, status, usage_status, started_at, finished_at, created_at) VALUES (?, 'fixture', ?, ?, 'fixture', 'fixture', ?, ?, 'unknown', DATE_SUB(CURRENT_TIMESTAMP, INTERVAL ? SECOND), CASE WHEN ? = 'pending' THEN NULL ELSE CURRENT_TIMESTAMP END, DATE_SUB(CURRENT_TIMESTAMP, INTERVAL ? SECOND))")
        .bind(call).bind(task["task_id"].as_str().unwrap()).bind(agent).bind(call).bind(status).bind(age).bind(status).bind(age).execute(&test.pool).await.unwrap();
    if budget != "missing" {
        sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, amount, currency_code, status, reason_code, created_at) VALUES (?, ?, ?, 2, 'platform_units', ?, 'model_call', CURRENT_TIMESTAMP)")
            .bind(call).bind(task["task_id"].as_str().unwrap()).bind(task["task_version_id"].as_str().unwrap()).bind(budget).execute(&test.pool).await.unwrap();
    }
}
