// 模型渠道公共信息与凭证入库。
use super::*;
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::time::Duration;

/// 模型渠道健康探测只允许访问明确登记的 OpenAI 兼容地址。
fn validate_channel_url(value: &str) -> Result<reqwest::Url, ServiceError> {
    let url = reqwest::Url::parse(value.trim())
        .map_err(|_| ServiceError::invalid("模型渠道 URL 无效"))?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ServiceError::invalid(
            "模型渠道只允许 HTTPS URL，且不能包含凭证、查询参数或片段",
        ));
    }
    Ok(url)
}

fn models_url(base: &reqwest::Url) -> Result<reqwest::Url, ServiceError> {
    let mut url = base.clone();
    let path = format!("{}/models", base.path().trim_end_matches('/'));
    url.set_path(&path);
    Ok(url)
}

pub async fn list_model_channels(
    database: &Database,
) -> Result<Vec<ModelChannelView>, ServiceError> {
    let pool = pool(database)?;
    let rows = sqlx::query("SELECT channel_id, name, provider_name, base_url, protocol_type, privacy_level, allow_private_data, health_status FROM model_channels WHERE status = 'active' ORDER BY created_at DESC")
        .fetch_all(pool).await.map_err(|_| ServiceError::internal("读取模型渠道失败"))?;
    rows.into_iter()
        .map(|row| {
            Ok(ModelChannelView {
                channel_id: row
                    .try_get("channel_id")
                    .map_err(|_| ServiceError::internal("模型渠道记录损坏"))?,
                name: row
                    .try_get("name")
                    .map_err(|_| ServiceError::internal("模型渠道记录损坏"))?,
                provider_name: row
                    .try_get("provider_name")
                    .map_err(|_| ServiceError::internal("模型渠道记录损坏"))?,
                base_url: row
                    .try_get("base_url")
                    .map_err(|_| ServiceError::internal("模型渠道记录损坏"))?,
                protocol_type: row
                    .try_get("protocol_type")
                    .map_err(|_| ServiceError::internal("模型渠道记录损坏"))?,
                privacy_level: row
                    .try_get("privacy_level")
                    .map_err(|_| ServiceError::internal("模型渠道记录损坏"))?,
                allow_private_data: row
                    .try_get::<i32, _>("allow_private_data")
                    .map(|value| value != 0)
                    .unwrap_or(false),
                health_status: row
                    .try_get("health_status")
                    .map_err(|_| ServiceError::internal("模型渠道记录损坏"))?,
            })
        })
        .collect()
}

pub async fn create_model_channel(
    database: &Database,
    request: CreateModelChannelRequest,
) -> Result<ModelChannelView, ServiceError> {
    // URL 与协议先验证，再保存公共渠道信息；密钥由单独的凭证接口管理。
    if request.name.trim().is_empty()
        || request.base_url.trim().is_empty()
        || request.provider_name.trim().is_empty()
    {
        return Err(ServiceError::invalid("模型渠道名称、提供商和 URL 不能为空"));
    }
    validate_channel_url(&request.base_url)?;
    if request.protocol_type != "openai_chat" {
        return Err(ServiceError::invalid(
            "当前只支持 openai_chat 协议，其他协议先登记适配器后再启用",
        ));
    }
    let pool = pool(database)?;
    let channel_id = id("channel");
    let pricing = request.pricing.as_ref().map(json_text).transpose()?;
    sqlx::query("INSERT INTO model_channels (channel_id, organization_id, name, provider_name, base_url, protocol_type, status, privacy_level, allow_private_data, region, pricing_text, health_status, created_at, updated_at, version_no) VALUES (?, ?, ?, ?, ?, ?, 'active', ?, ?, ?, ?, 'unknown', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
        .bind(&channel_id).bind(&request.organization_id).bind(&request.name).bind(&request.provider_name).bind(request.base_url.trim()).bind(&request.protocol_type).bind(&request.privacy_level).bind(if request.allow_private_data { 1 } else { 0 }).bind(&request.region).bind(pricing).execute(pool).await.map_err(|_| ServiceError::conflict("模型渠道创建失败，名称可能重复"))?;
    Ok(ModelChannelView {
        channel_id,
        name: request.name,
        provider_name: request.provider_name,
        base_url: request.base_url.trim().to_owned(),
        protocol_type: request.protocol_type,
        privacy_level: request.privacy_level,
        allow_private_data: request.allow_private_data,
        health_status: "unknown".to_owned(),
    })
}

/// 主动探测模型渠道的 models 接口；失败只记录健康状态，不把上游响应正文写入数据库。
pub async fn probe_model_channel(
    database: &Database,
    channel_id: &str,
    actor: &str,
) -> Result<ModelChannelView, ServiceError> {
    // 只请求明确登记的 models 地址，探测不创建任务、模型调用或费用记录。
    let pool = pool(database)?;
    let row = sqlx::query(
        "SELECT base_url, protocol_type FROM model_channels WHERE channel_id = ? AND status = 'active'",
    )
    .bind(channel_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| ServiceError::internal("读取模型渠道失败"))?
    .ok_or_else(|| ServiceError::not_found("模型渠道不存在或已停用"))?;
    let base_url: String = row
        .try_get("base_url")
        .map_err(|_| ServiceError::internal("模型渠道 URL 记录损坏"))?;
    let protocol_type: String = row
        .try_get("protocol_type")
        .map_err(|_| ServiceError::internal("模型渠道协议记录损坏"))?;
    if protocol_type != "openai_chat" {
        return Err(ServiceError::invalid("当前协议没有可用的健康探测器"));
    }
    let base = validate_channel_url(&base_url)?;
    let credential = sqlx::query(
        "SELECT credential_id, secret_ref, secret_ciphertext FROM model_credentials WHERE channel_id = ? AND status = 'active' AND revoked_at IS NULL AND (valid_from IS NULL OR valid_from <= CURRENT_TIMESTAMP) AND (valid_until IS NULL OR valid_until > CURRENT_TIMESTAMP) ORDER BY created_at DESC, credential_id DESC LIMIT 1",
    )
    .bind(channel_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| ServiceError::internal("读取模型渠道凭证失败"))?
    .ok_or_else(|| ServiceError::conflict("模型渠道没有当前有效凭证"))?;
    let credential_id: String = credential
        .try_get("credential_id")
        .map_err(|_| ServiceError::internal("模型凭证记录损坏"))?;
    let secret_ref: Option<String> = credential
        .try_get("secret_ref")
        .map_err(|_| ServiceError::internal("模型凭证记录损坏"))?;
    let secret_ciphertext: Option<String> = credential
        .try_get("secret_ciphertext")
        .map_err(|_| ServiceError::internal("模型凭证记录损坏"))?;
    let secret = match (secret_ref, secret_ciphertext) {
        (Some(reference), None) => crate::secrets::from_reference(&reference)?,
        (None, Some(ciphertext)) => {
            crate::secrets::decrypt(&ciphertext, &format!("{channel_id}:{credential_id}"))?
        }
        _ => return Err(ServiceError::internal("模型凭证存储方式不唯一")),
    };
    let probe_url = models_url(&base)?;
    // 先完成公网地址校验；DNS 等待期间若管理员撤销凭证，后面的当前锁定读会拒绝探测。
    let client =
        crate::secure_url::client_for_public_https(&probe_url, Duration::from_secs(5)).await;
    let result = match client {
        Ok(client) => {
            let mut authorization = pool
                .begin()
                .await
                .map_err(|_| ServiceError::internal("无法开始模型探测授权"))?;
            crate::models::credentials::authorize_probe(
                &mut authorization,
                channel_id,
                &credential_id,
                actor,
            )
            .await?;
            // 先持久化探测授权再发网络请求；后续撤销不能承诺撤回已授权的在途探测。
            authorization
                .commit()
                .await
                .map_err(|_| ServiceError::internal("无法提交模型探测授权"))?;
            client
                .get(probe_url)
                .bearer_auth(secret)
                .send()
                .await
                .map(|response| response.status().is_success())
                .unwrap_or(false)
        }
        Err(_) => false,
    };
    let health_status = if result { "healthy" } else { "unhealthy" };
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始保存模型渠道健康状态"))?;
    sqlx::query(
        "UPDATE model_channels SET health_status = ?, last_health_check_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE channel_id = ? AND status = 'active'",
    )
    .bind(health_status)
    .bind(channel_id)
    .execute(&mut *transaction)
    .await
    .map_err(|_| ServiceError::internal("保存模型渠道健康状态失败"))?;
    sqlx::query(
        "INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, details_text, created_at) VALUES (?, ?, 'user', 'model_channel_health_checked', 'model_channel', ?, ?, CURRENT_TIMESTAMP)",
    )
    .bind(id("audit"))
    .bind(actor)
    .bind(channel_id)
    .bind(serde_json::json!({"status": health_status}).to_string())
    .execute(&mut *transaction)
    .await
    .map_err(|_| ServiceError::internal("记录模型渠道健康审计失败"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("提交模型渠道健康状态失败"))?;
    let channels = list_model_channels(database).await?;
    channels
        .into_iter()
        .find(|channel| channel.channel_id == channel_id)
        .ok_or_else(|| ServiceError::not_found("模型渠道不存在或已停用"))
}

pub async fn create_model_credential(
    database: &Database,
    request: CreateCredentialRequest,
) -> Result<(), ServiceError> {
    // 环境引用和加密保存二选一，不能出现一条凭证有两个不同密钥来源。
    if request.secret_ref.is_some() == request.api_key.is_some() {
        return Err(ServiceError::invalid(
            "凭证须在 secret_ref 与 api_key 中选择一种",
        ));
    }
    let credential_id = id("credential");
    let context = format!("{}:{credential_id}", request.channel_id);
    let ciphertext = request
        .api_key
        .as_deref()
        .map(|key| crate::secrets::encrypt(key, &context))
        .transpose()?;
    let fingerprint = request.api_key.as_ref().map(|key| {
        let digest = hex(&Sha256::digest(key.as_bytes()));
        format!("sha256:{}", &digest[..16])
    });
    if let Some(reference) = &request.secret_ref {
        crate::secrets::from_reference(reference)?;
    }
    let pool = pool(database)?;
    let exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM model_channels WHERE channel_id = ?")
            .bind(&request.channel_id)
            .fetch_one(pool)
            .await
            .map_err(|_| ServiceError::internal("无法核对渠道"))?;
    if exists != 1 {
        return Err(ServiceError::not_found("模型渠道不存在"));
    }
    sqlx::query("INSERT INTO model_credentials (credential_id, channel_id, secret_ref, secret_ciphertext, key_fingerprint, key_version, status, valid_from, created_at) VALUES (?, ?, ?, ?, ?, ?, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(credential_id).bind(&request.channel_id).bind(&request.secret_ref).bind(ciphertext).bind(fingerprint).bind(&request.key_version).execute(pool).await.map_err(|_| ServiceError::conflict("模型凭证保存失败，渠道或版本可能重复"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{models_url, validate_channel_url};

    #[test]
    fn channel_url_rejects_embedded_credentials_and_query_parts() {
        assert!(validate_channel_url("https://example.test/v1").is_ok());
        assert!(validate_channel_url("http://example.test/v1").is_err());
        assert!(validate_channel_url("https://user:pass@example.test/v1").is_err());
        assert!(validate_channel_url("https://example.test/v1?key=secret").is_err());
        assert!(validate_channel_url("ftp://example.test/v1").is_err());
    }

    #[test]
    fn models_endpoint_keeps_the_registered_base_path() {
        let base = validate_channel_url("https://example.test/v1/").unwrap();
        assert_eq!(
            models_url(&base).unwrap().as_str(),
            "https://example.test/v1/models"
        );
    }
}
