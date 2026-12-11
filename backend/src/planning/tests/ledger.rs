use super::*;
use crate::{
    auth::{AccountRole, Principal},
    planning::read,
};
use std::{format, println};

#[tokio::test]
#[ignore = "显式本机 PLATFORM_TEST_MYSQL_URL；确定性模型回包和数据库事务，不调用供应商"]
async fn planning_ledger_atomically_keeps_output_cost_and_recovery_boundaries() {
    // 分别注入有效、无效、缺失、迟到和写失败回包，检查建议与费用账本没有分开提交。
    let (database, name) = support::database().await;
    let pool = database.pool().unwrap();
    let valid = json!({"choices":[{"message":{"content":document().to_string(),"tool_calls":null}}],"usage":{"prompt_tokens":11,"completion_tokens":22}});
    for case in ["ready", "invalid", "missing", "late", "atomic"] {
        support::intent(&database, case).await;
        let mut response = valid.clone();
        if case == "invalid" {
            response["choices"][0]["message"]["content"] = json!("not json");
        }
        if case == "missing" {
            response = json!({"choices":[]});
        }
        if case == "late" {
            sqlx::query("UPDATE model_calls SET started_at = DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 600 SECOND) WHERE call_id = ?")
                .bind(case).execute(pool).await.unwrap();
        }
        if case == "atomic" {
            // 只破坏提案收尾，确认模型 completed 不会提前单独提交。
            sqlx::raw_sql("CREATE TRIGGER fixture_reject_plan BEFORE UPDATE ON plan_proposals FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'fixture-only'")
                .execute(pool).await.unwrap();
            assert!(
                finish::finish(&database, case, response.clone())
                    .await
                    .is_err()
            );
            let state: (String, String, bool) = sqlx::query_as("SELECT c.status, p.status, p.plan_text IS NULL FROM model_calls c JOIN plan_proposals p ON p.call_id = c.call_id WHERE c.call_id = ?")
                .bind(case).fetch_one(pool).await.unwrap();
            assert_eq!(state, ("pending".to_owned(), "pending".to_owned(), true));
            sqlx::raw_sql("DROP TRIGGER fixture_reject_plan")
                .execute(pool)
                .await
                .unwrap();
        }
        finish::finish(&database, case, response).await.unwrap();
        let state: (String, String, String) = sqlx::query_as("SELECT c.status, p.status, b.status FROM model_calls c JOIN plan_proposals p ON p.call_id = c.call_id JOIN budget_reservations b ON b.reservation_id = c.call_id WHERE c.call_id = ?")
            .bind(case).fetch_one(pool).await.unwrap();
        let expected = match case {
            "ready" | "atomic" => ("completed", "ready", "reserved"),
            "invalid" => ("completed", "invalid", "reserved"),
            _ => ("unknown", "pending", "unknown"),
        };
        assert_eq!(
            state,
            (
                expected.0.to_owned(),
                expected.1.to_owned(),
                expected.2.to_owned()
            )
        );
    }
    let admin = Principal {
        user_id: "fixture-admin".to_owned(),
        role: AccountRole::Administrator,
        session_id: None,
    };
    let rows = read::list(&database, "fixture-task", &admin).await.unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows.iter().filter(|r| r.status == "unknown").count(), 2);
    assert_eq!(rows.iter().filter(|r| r.plan.is_some()).count(), 2);
    // 重复成功和新连接读取都复用已保存输出，不能覆盖旧模型计数或建议。
    finish::finish(
        &database,
        "ready",
        json!({"choices":[{"message":{"content":"bad"}}]}),
    )
    .await
    .unwrap();
    assert!(
        read::one(&database, "fixture-task", &admin, "ready")
            .await
            .unwrap()
            .plan
            .is_some()
    );
    let hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        hex,
        name.bytes().map(|b| format!("{b:02X}")).collect::<String>()
    );
    println!(
        "Planning ledger: valid/invalid/unknown/late; atomic rollback; duplicate completion kept original output; database={name}"
    );
}
