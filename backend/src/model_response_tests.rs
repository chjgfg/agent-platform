//! 模型回包落账边界：真实 MySQL，确定性协议正文，不冒称公网供应商验收。
use std::{env, format, vec};

use serde_json::{Value, json};
use sqlx::MySqlPool;
use uuid::Uuid;

use super::{complete_upstream_response, parse_tool_calls};
use crate::database::Database;

#[test]
fn text_response_allows_explicit_null_tool_calls() {
    // 普通文本响应常显式返回 null，与省略工具字段含义相同。
    assert_eq!(parse_tool_calls(Some(&Value::Null), &[]).unwrap().len(), 0);
    assert!(parse_tool_calls(Some(&json!({})), &[]).is_err());
}

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；只测试已发送响应的数据库收尾"]
async fn model_response_ledger_records_every_decoded_outcome() {
    // 只构造已发送意图的回包，分别检查完成、无效和未知分支的调用及预算状态。
    let raw = env::var("PLATFORM_TEST_MYSQL_URL").expect("需显式配置本机测试连接");
    let mut url = reqwest::Url::parse(&raw).unwrap();
    assert_eq!(url.scheme(), "mysql");
    assert!(["localhost", "127.0.0.1", "[::1]"].contains(&url.host_str().unwrap_or_default()));
    let name = format!("agent_platform_model_{}", Uuid::new_v4().simple());
    let admin = MySqlPool::connect(&raw).await.expect("连接本机测试数据库");
    sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    url.set_path(&name);
    let database = Database::from_url(url.as_str()).unwrap();
    database.migrate_platform_schema().await.unwrap();
    let pool = database.pool().unwrap();
    let tools = vec![json!({"type":"function","function":{"name":"word_count"}})];
    let cases = [
        (
            "text",
            json!({"choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":3,"completion_tokens":2}}),
            true,
            None,
        ),
        (
            "missing",
            json!({"choices":[]}),
            false,
            Some("missing_model_message"),
        ),
        (
            "null_tools",
            json!({"choices":[{"message":{"content":"ok","tool_calls":null}}]}),
            true,
            None,
        ),
        (
            "tool",
            json!({"choices":[{"message":{"content":null,"tool_calls":[{"id":"tool-1","type":"function","function":{"name":"word_count","arguments":"{}"}}]}}]}),
            true,
            None,
        ),
        (
            "unauthorized",
            json!({"choices":[{"message":{"tool_calls":[{"id":"tool-2","type":"function","function":{"name":"shell","arguments":"{}"}}]}}]}),
            false,
            Some("invalid_tool_call"),
        ),
        (
            "empty",
            json!({"choices":[{"message":{"content":null}}]}),
            false,
            Some("unsupported_model_output"),
        ),
    ];
    for (call, body, success, error_code) in cases {
        // 这里只准备已经提交的调用意图，作用域使用显式夹具；取消和选渠另走完整 HTTP。
        sqlx::query("INSERT INTO model_calls (call_id, selection_id, task_id, agent_id, channel_id, model_name, request_id, status, usage_status, started_at, created_at) VALUES (?, 'fixture', 'fixture', 'fixture', 'fixture', 'fixture', ?, 'pending', 'unknown', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(call).bind(call).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, amount, currency_code, status, reason_code, created_at) VALUES (?, 'fixture', 'fixture', 2, 'platform_units', 'reserved', 'model_call', CURRENT_TIMESTAMP)")
            .bind(call).execute(pool).await.unwrap();
        assert!(
            super::ensure_sendable(pool, call).await.is_ok(),
            "新近意图允许发送"
        );
        let outcome =
            complete_upstream_response(pool, call, body, &tools, call.to_owned(), "2".to_owned())
                .await;
        assert_eq!(outcome.is_ok(), success, "{call} 的协议结果分类错误");
        let state: (String, String, Option<String>, bool, String) = sqlx::query_as("SELECT c.status, c.usage_status, c.error_code, c.finished_at IS NOT NULL, b.status FROM model_calls c JOIN budget_reservations b ON b.reservation_id = c.call_id WHERE c.call_id = ?")
            .bind(call).fetch_one(pool).await.unwrap();
        let expected = if success {
            ("completed", "pending_reconciliation", "reserved")
        } else {
            ("unknown", "unknown", "unknown")
        };
        assert_eq!(
            state,
            (
                expected.0.to_owned(),
                expected.1.to_owned(),
                error_code.map(str::to_owned),
                true,
                expected.2.to_owned()
            ),
            "{call} 不能悬挂 pending 或擅自释放可能已计费的预算"
        );
        if let Ok(response) = outcome {
            assert_eq!(response.usage.estimated_cost.as_deref(), Some("2"));
            if call == "text" {
                assert_eq!(response.content, "ok");
                assert_eq!(response.usage.input_tokens, Some(3));
                assert_eq!(response.usage.output_tokens, Some(2));
            }
            if call == "tool" {
                assert_eq!(response.tool_calls.len(), 1);
            }
        }
    }
    let pending: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM model_calls WHERE status = 'pending'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(pending, 0);
    // 进程暂停后迟到的成功不能在恢复扫描前绕过同一个五分钟窗口。
    sqlx::query("INSERT INTO model_calls (call_id, selection_id, task_id, agent_id, channel_id, model_name, request_id, status, usage_status, started_at, created_at) VALUES ('expired-late', 'fixture', 'fixture', 'fixture', 'fixture', 'fixture', 'expired-late', 'pending', 'unknown', DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 600 SECOND), CURRENT_TIMESTAMP)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, amount, currency_code, status, reason_code, created_at) VALUES ('expired-late', 'fixture', 'fixture', 2, 'platform_units', 'reserved', 'model_call', CURRENT_TIMESTAMP)")
        .execute(pool).await.unwrap();
    let expired = complete_upstream_response(
        pool,
        "expired-late",
        json!({"choices":[{"message":{"content":"late"}}]}),
        &[],
        "expired-late".to_owned(),
        "2".to_owned(),
    )
    .await;
    assert!(expired.is_err(), "过期调用的成功回包不能继续作为有效输出");
    let expired_state: (String, String) = sqlx::query_as("SELECT c.status, b.status FROM model_calls c JOIN budget_reservations b ON b.reservation_id = c.call_id WHERE c.call_id = 'expired-late'")
        .fetch_one(pool).await.unwrap();
    assert_eq!(expired_state, ("unknown".to_owned(), "unknown".to_owned()));
    assert!(super::ensure_sendable(pool, "expired-late").await.is_err());
    // 单独保留 pending，才能证明发送门检查年龄，而不是只挡已经 unknown 的记录。
    sqlx::query("INSERT INTO model_calls (call_id, selection_id, task_id, agent_id, channel_id, model_name, request_id, status, usage_status, started_at, created_at) SELECT 'expired-send', selection_id, task_id, agent_id, channel_id, model_name, 'expired-send', 'pending', 'unknown', started_at, created_at FROM model_calls WHERE call_id = 'expired-late'").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, amount, currency_code, status, reason_code, created_at) VALUES ('expired-send', 'fixture', 'fixture', 2, 'platform_units', 'reserved', 'model_call', CURRENT_TIMESTAMP)").execute(pool).await.unwrap();
    assert!(
        super::ensure_sendable(pool, "expired-send").await.is_err(),
        "过期 pending 也必须停止发送"
    );
    // 已最终核对的费用不能被迟到/重复收尾覆盖；成功与异常分支都必须保持它。
    sqlx::query("UPDATE model_calls SET actual_cost = 1, usage_status = 'reconciled' WHERE call_id = 'missing'")
        .execute(pool).await.unwrap();
    sqlx::query("UPDATE budget_reservations SET amount = 1, status = 'spent' WHERE reservation_id = 'missing'")
        .execute(pool).await.unwrap();
    let late = complete_upstream_response(
        pool,
        "missing",
        json!({"choices":[{"message":{"content":"late"}}]}),
        &[],
        "missing".to_owned(),
        "2".to_owned(),
    )
    .await;
    assert!(late.is_err(), "已结束调用不能再次接受成功输出");
    super::mark_unknown(pool, "missing", "late_failure")
        .await
        .unwrap();
    super::mark_not_sent(pool, "missing", "late_not_sent")
        .await
        .unwrap();
    let reconciled: (String, String, String) = sqlx::query_as("SELECT c.status, c.usage_status, b.status FROM model_calls c JOIN budget_reservations b ON b.reservation_id = c.call_id WHERE c.call_id = 'missing'")
        .fetch_one(pool).await.unwrap();
    assert_eq!(
        reconciled,
        (
            "unknown".to_owned(),
            "reconciled".to_owned(),
            "spent".to_owned()
        )
    );
    let actual_hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(pool)
        .await
        .unwrap();
    let expected_hex: String = name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(actual_hex, expected_hex);
    println!(
        "Model response ledger: 6 decoded outcomes; pending=0; unknown budgets retained; late success/failure cannot overwrite reconciled cost; database={name}"
    );
}
