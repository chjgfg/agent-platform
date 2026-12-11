//! 只创建全新本机证据库；不碰开发库、不删除历史数据库。
use crate::database::Database;
use std::{env, format};

pub(super) async fn database() -> (Database, String) {
    // 只允许本机连接并新建唯一证据库，测试结束保留现场，不迁移用户开发库。
    let raw = env::var("PLATFORM_TEST_MYSQL_URL").expect("显式本机测试连接");
    let mut url = reqwest::Url::parse(&raw).unwrap();
    assert_eq!(url.scheme(), "mysql");
    assert!(["localhost", "127.0.0.1", "[::1]"].contains(&url.host_str().unwrap_or_default()));
    let name = format!("agent_platform_planning_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::MySqlPool::connect(&raw).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    url.set_path(&name);
    let database = Database::from_url(url.as_str()).unwrap();
    database.migrate_platform_schema().await.unwrap();
    database.migrate_platform_schema().await.unwrap();
    sqlx::query("INSERT INTO tasks (task_id, creator_user_id, title, status, current_version_id, budget_total, created_at, updated_at, version_no) VALUES ('fixture-task', 'fixture-owner', '明确收尾夹具', 'Draft', 'fixture-version', 100, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
        .execute(database.pool().unwrap()).await.unwrap();
    (database, name)
}

pub(super) async fn intent(database: &Database, call: &str) {
    // 直接登记确定性的在途夹具，只测试收尾事务，不把它算成真实模型请求。
    let pool = database.pool().unwrap();
    sqlx::query("INSERT INTO model_calls (call_id, selection_id, task_id, agent_id, channel_id, model_name, request_id, status, usage_status, started_at, created_at) VALUES (?, 'fixture', 'fixture-task', 'fixture', 'fixture', 'fixture', ?, 'pending', 'unknown', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(call).bind(call).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, amount, currency_code, status, reason_code, created_at) VALUES (?, 'fixture-task', 'fixture-version', 2, 'platform_units', 'reserved', 'model_call', CURRENT_TIMESTAMP)")
        .bind(call).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO plan_proposals (proposal_id, task_id, task_version_id, actor_id, planner_agent_id, planner_agent_version_id, request_hash, input_hash, input_text, capabilities_text, available_budget_text, call_id, status, created_at)
        VALUES (?, 'fixture-task', 'fixture-version', 'fixture-owner', 'fixture', 'fixture', 'fixture', 'fixture', '{}', '["text.dynamic"]', '7', ?, 'pending', CURRENT_TIMESTAMP)"#)
        .bind(call).bind(call).execute(pool).await.unwrap();
}
