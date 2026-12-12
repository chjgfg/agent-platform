//! 模型凭证的发送授权门：凭证行锁与持久化调用意图在同一事务排序。
use crate::service::{ServiceError, id};
use sqlx::{MySql, Row, Transaction};

/// 锁定并复核调用方事务外选中的凭证，成功后必须在持锁期间写入调用意图。
pub(crate) async fn lock_active_for_intent(
    transaction: &mut Transaction<'_, MySql>,
    channel_id: &str,
    credential_id: &str,
) -> Result<String, ServiceError> {
    // 当前锁定读会在等待撤销事务后重新核对状态，不沿用事务开始时的旧快照。
    let row = sqlx::query(
        "SELECT key_version FROM model_credentials WHERE credential_id = ? AND channel_id = ? AND status = 'active' AND revoked_at IS NULL AND (valid_from IS NULL OR valid_from <= CURRENT_TIMESTAMP) AND (valid_until IS NULL OR valid_until > CURRENT_TIMESTAMP) FOR SHARE",
    )
    .bind(credential_id)
    .bind(channel_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| ServiceError::internal("无法锁定并复核模型凭证"))?
    .ok_or_else(|| {
        ServiceError::conflict("所选模型凭证已撤销、尚未生效或已经过期，未登记新调用")
    })?;
    row.try_get("key_version")
        .map_err(|_| ServiceError::internal("模型凭证版本记录损坏"))
}

/// 拒绝使用事务外读到的旧版本密钥登记新的外发意图。
pub(crate) fn require_same_version(
    selected_version: &str,
    current_version: &str,
) -> Result<(), ServiceError> {
    // 同一凭证记录也可能在并发轮换中改版；版本变化后必须重新选择，不能沿用旧密钥。
    if selected_version != current_version {
        return Err(ServiceError::conflict(
            "所选模型凭证版本已变化，未登记新调用",
        ));
    }
    Ok(())
}

/// 为管理探测建立可审计的发送授权；调用方随后提交事务，再发起一次网络请求。
pub(crate) async fn authorize_probe(
    transaction: &mut Transaction<'_, MySql>,
    channel_id: &str,
    credential_id: &str,
    actor: &str,
) -> Result<(), ServiceError> {
    // 渠道先于凭证加共享锁，与执行和规划采用相同的资源顺序。
    let active_channel: Option<String> = sqlx::query_scalar(
        "SELECT channel_id FROM model_channels WHERE channel_id = ? AND status = 'active' FOR SHARE",
    )
    .bind(channel_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| ServiceError::internal("无法复核模型渠道状态"))?;
    if active_channel.is_none() {
        return Err(ServiceError::not_found("模型渠道不存在或已停用"));
    }
    let key_version = lock_active_for_intent(transaction, channel_id, credential_id).await?;
    // 探测没有费用账本，因此先写授权审计作为“已开始”记录，再提交并访问上游。
    sqlx::query("INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, details_text, created_at) VALUES (?, ?, 'user', 'model_channel_health_probe_authorized', 'model_credential', ?, ?, CURRENT_TIMESTAMP)")
        .bind(id("audit")).bind(actor).bind(credential_id)
        .bind(serde_json::json!({"channel_id":channel_id,"key_version":key_version}).to_string())
        .execute(&mut **transaction).await
        .map_err(|_| ServiceError::internal("无法记录模型探测发送授权"))?;
    Ok(())
}

#[cfg(test)]
mod tests;
