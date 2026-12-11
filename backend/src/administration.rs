use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::{
    database::Database,
    service::{ServiceError, id, pool},
};

#[derive(Deserialize)]
pub struct AgentAvailability {
    pub enabled: bool,
}

/// 暂停只阻止新调度。旧执行继续使用固定版本和原访问令牌收尾。
pub async fn set_agent_availability(
    database: &Database,
    agent_id: &str,
    actor: &str,
    enabled: bool,
) -> Result<(), ServiceError> {
    // 暂停只改变后续接单资格，保留正在执行的版本和令牌，便于完成交付。
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let exists: Option<String> =
        sqlx::query_scalar("SELECT agent_id FROM agents WHERE agent_id = ? FOR UPDATE")
            .bind(agent_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    if exists.is_none() {
        return Err(ServiceError::not_found("Agent 不存在"));
    }
    let status = if enabled { "active" } else { "paused" };
    sqlx::query("UPDATE agents SET status = ?, updated_at = CURRENT_TIMESTAMP WHERE agent_id = ?")
        .bind(status)
        .bind(agent_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| failed())?;
    sqlx::query("INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, details_text, created_at) VALUES (?, ?, 'user', 'agent_availability_changed', 'agent', ?, ?, CURRENT_TIMESTAMP)")
        .bind(id("audit")).bind(actor).bind(agent_id)
        .bind(serde_json::json!({"status":status}).to_string()).execute(&mut *transaction).await.map_err(|_| failed())?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

#[derive(Serialize)]
pub struct TokenView {
    pub token_id: String,
    pub status: String,
}

pub async fn tokens(database: &Database, agent_id: &str) -> Result<Vec<TokenView>, ServiceError> {
    // 只列令牌编号和状态，签发时给出的明文令牌不能再次回读。
    let rows = sqlx::query("SELECT token_id, status FROM agent_api_tokens WHERE agent_id = ? ORDER BY created_at DESC, token_id DESC")
        .bind(agent_id).fetch_all(pool(database)?).await.map_err(|_| failed())?;
    rows.into_iter()
        .map(|row| {
            Ok(TokenView {
                token_id: row.try_get("token_id").map_err(|_| failed())?,
                status: row.try_get("status").map_err(|_| failed())?,
            })
        })
        .collect()
}

/// 撤销单枚令牌与暂停 Agent 是两种操作。令牌泄露时明确撤销，不依赖 Agent 停用状态。
pub async fn revoke_token(
    database: &Database,
    agent_id: &str,
    token_id: &str,
) -> Result<(), ServiceError> {
    // 编号与 Agent 身份一起限定更新，防止撤销到别人的令牌。
    let changed = sqlx::query("UPDATE agent_api_tokens SET status = 'revoked', revoked_at = COALESCE(revoked_at, CURRENT_TIMESTAMP) WHERE token_id = ? AND agent_id = ?")
        .bind(token_id).bind(agent_id).execute(pool(database)?).await.map_err(|_| failed())?;
    if changed.rows_affected() != 1 {
        return Err(ServiceError::not_found("Agent 令牌不存在"));
    }
    Ok(())
}

#[derive(Serialize)]
pub struct CredentialView {
    pub credential_id: String,
    pub channel_id: String,
    pub key_version: String,
    pub key_fingerprint: Option<String>,
    pub status: String,
}

/// 只回读凭证标签和指纹，不选择 secret_ref/secret_ciphertext 列，避免明文或密文误出现在响应。
pub async fn credentials(database: &Database) -> Result<Vec<CredentialView>, ServiceError> {
    // 数据库查询就排除密钥列，避免响应序列化时意外泄露凭证。
    let rows = sqlx::query("SELECT credential_id, channel_id, key_version, key_fingerprint, status FROM model_credentials ORDER BY created_at DESC, credential_id DESC LIMIT 200")
        .fetch_all(pool(database)?).await.map_err(|_| failed())?;
    rows.into_iter()
        .map(|row| {
            Ok(CredentialView {
                credential_id: row.try_get("credential_id").map_err(|_| failed())?,
                channel_id: row.try_get("channel_id").map_err(|_| failed())?,
                key_version: row.try_get("key_version").map_err(|_| failed())?,
                key_fingerprint: row.try_get("key_fingerprint").map_err(|_| failed())?,
                status: row.try_get("status").map_err(|_| failed())?,
            })
        })
        .collect()
}

pub async fn revoke_credential(
    database: &Database,
    credential_id: &str,
) -> Result<(), ServiceError> {
    // 本地撤销阻止未来选用，不代表供应商已经取消在途请求。
    let changed = sqlx::query("UPDATE model_credentials SET status = 'revoked', revoked_at = COALESCE(revoked_at, CURRENT_TIMESTAMP) WHERE credential_id = ?")
        .bind(credential_id).execute(pool(database)?).await.map_err(|_| failed())?;
    if changed.rows_affected() != 1 {
        return Err(ServiceError::not_found("模型凭证不存在"));
    }
    // 已发往供应商的请求无法被本地撤销，这里只阻止后续选择。
    Ok(())
}

fn failed() -> ServiceError {
    ServiceError::internal("管理记录读写失败")
}
