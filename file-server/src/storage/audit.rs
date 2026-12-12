//! 文件服务安全相关变更的审计写入；事件与被审计的状态转换使用同一 SQLite 事务。
use sqlx::{Sqlite, Transaction};

/// 写入不包含分享令牌、授权摘要或其他密钥的文件审计事件。
pub(super) async fn write_event(
    transaction: &mut Transaction<'_, Sqlite>,
    file_id: &str,
    action_code: &str,
    result_code: &str,
    details: &serde_json::Value,
) -> Result<(), String> {
    // 只有业务结果本身随事务提交，才能避免状态已改变却没有审计记录的情况。
    sqlx::query("INSERT INTO file_audit_events (audit_event_id, file_id, action_code, result_code, details_text, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(super::id_with_prefix("faudit"))
        .bind(file_id)
        .bind(action_code)
        .bind(result_code)
        .bind(details.to_string())
        .bind(super::now_string())
        .execute(&mut **transaction)
        .await
        .map_err(|_| "无法写入文件审计事件".to_owned())?;
    Ok(())
}
