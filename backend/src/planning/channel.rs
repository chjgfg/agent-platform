//! 在任务事务内冻结有效的 Agent 模型策略、渠道和凭证；密钥仅留在内存。
use crate::{amount::Amount, service::ServiceError};
use sqlx::{MySql, Row, Transaction};
use std::format;

pub(super) struct Channel {
    pub policy: String,
    pub channel: String,
    pub model: String,
    pub credential: String,
    pub credential_version: String,
    pub cost: String,
    pub url: reqwest::Url,
    pub secret: String,
}

pub(super) async fn select(
    tx: &mut Transaction<'_, MySql>,
    agent: &str,
    private: bool,
    maximum: Amount,
) -> Result<Channel, ServiceError> {
    // 规划也读取所选 Agent 的候选策略，单次预留须同时满足用户明确授权的费用上限。
    // 共享锁覆盖策略/候选/渠道/模型记录，到意图提交前管理员不能撤销这些选择条件。
    let row = sqlx::query(r#"
        SELECT p.policy_id, c.channel_id, c.model_name, c.max_cost_text, h.base_url
        FROM agent_model_policies p
        JOIN agent_model_policy_candidates c ON c.policy_id = p.policy_id
        JOIN model_channels h ON h.channel_id = c.channel_id
        JOIN model_channel_models m ON m.channel_id = c.channel_id AND BINARY m.model_name = BINARY c.model_name
        WHERE p.agent_id = ? AND p.status = 'active' AND c.status = 'active'
          AND h.status = 'active' AND h.protocol_type = 'openai_chat' AND h.health_status <> 'unhealthy'
          AND m.status = 'active' AND m.max_output_tokens >= 4096
          AND (? = 0 OR h.allow_private_data = 1)
          AND CAST(c.max_cost_text AS DECIMAL(38,18)) <= CAST(? AS DECIMAL(38,18))
          AND EXISTS (SELECT 1 FROM model_credentials k WHERE k.channel_id = h.channel_id
              AND k.status = 'active' AND k.revoked_at IS NULL
              AND (k.valid_from IS NULL OR k.valid_from <= CURRENT_TIMESTAMP)
              AND (k.valid_until IS NULL OR k.valid_until > CURRENT_TIMESTAMP))
        ORDER BY c.priority_no, c.candidate_id LIMIT 1 FOR SHARE
        "#).bind(agent).bind(i32::from(private)).bind(maximum.value().to_string())
        .fetch_optional(&mut **tx).await.map_err(|_| failed())?
        .ok_or_else(|| ServiceError::conflict("没有满足规划费用上限、隐私和输出能力的模型渠道"))?;
    let channel: String = row.try_get("channel_id").map_err(|_| failed())?;
    let model: String = row.try_get("model_name").map_err(|_| failed())?;
    let cost: String = row.try_get("max_cost_text").map_err(|_| failed())?;
    if Amount::parse(&cost)?.value() == 0 {
        return Err(ServiceError::conflict("规划费用预留必须大于零"));
    }
    crate::models::catalog::require_for_call(tx, &channel, &model, 4096, false).await?;
    let key = sqlx::query(
        r#"SELECT credential_id, key_version, secret_ref, secret_ciphertext FROM model_credentials
        WHERE channel_id = ? AND status = 'active' AND revoked_at IS NULL
          AND (valid_from IS NULL OR valid_from <= CURRENT_TIMESTAMP)
          AND (valid_until IS NULL OR valid_until > CURRENT_TIMESTAMP)
        ORDER BY created_at DESC, credential_id DESC LIMIT 1 FOR SHARE"#,
    )
    .bind(&channel)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| failed())?;
    let credential: String = key.try_get("credential_id").map_err(|_| failed())?;
    let reference: Option<String> = key.try_get("secret_ref").map_err(|_| failed())?;
    let encrypted: Option<String> = key.try_get("secret_ciphertext").map_err(|_| failed())?;
    let secret = match (reference, encrypted) {
        (Some(reference), None) => crate::secrets::from_reference(&reference)?,
        (None, Some(value)) => crate::secrets::decrypt(&value, &format!("{channel}:{credential}"))?,
        _ => return Err(ServiceError::internal("模型凭证存储方式不唯一")),
    };
    let base: String = row.try_get("base_url").map_err(|_| failed())?;
    Ok(Channel {
        policy: row.try_get("policy_id").map_err(|_| failed())?,
        channel,
        model,
        credential,
        credential_version: key.try_get("key_version").map_err(|_| failed())?,
        cost,
        url: crate::models::completion_url(&base)?,
        secret,
    })
}
fn failed() -> ServiceError {
    ServiceError::internal("无法冻结规划模型渠道")
}
