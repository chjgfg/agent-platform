use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{MySql, Row, Transaction};
use std::format;

use crate::service::{ServiceError, id};

pub enum RequestState {
    New,
    Replayed,
}

/// 摘要包含资源和请求正文，跨任务复用同一幂等键也会冲突。
pub fn fingerprint(resource: &str, body: &impl Serialize) -> Result<String, ServiceError> {
    let bytes = serde_json::to_vec(&(resource, body))
        .map_err(|_| ServiceError::invalid("请求不能序列化"))?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// 调用方先锁业务聚合，再查询幂等结果。此处只用于成功响应为 204 的写操作。
pub async fn inspect(
    transaction: &mut Transaction<'_, MySql>,
    actor: &str,
    key: &str,
    operation: &str,
    request_hash: &str,
) -> Result<RequestState, ServiceError> {
    // 同一操作者的键只能表示同一操作和正文；响应丢失重试时返回原成功事实。
    if key.trim().is_empty() || key.len() > 255 {
        return Err(ServiceError::invalid(
            "须提供 1 到 255 字节的 Idempotency-Key",
        ));
    }
    let row = sqlx::query("SELECT operation_code, request_hash FROM idempotency_keys WHERE actor_id = ? AND idempotency_key = ?")
        .bind(actor).bind(key).fetch_optional(&mut **transaction).await
        .map_err(|_| ServiceError::internal("无法读取幂等记录"))?;
    let Some(row) = row else {
        return Ok(RequestState::New);
    };
    let previous_operation: String = row.try_get("operation_code").map_err(|_| damaged())?;
    let previous_hash: String = row.try_get("request_hash").map_err(|_| damaged())?;
    if previous_operation != operation || previous_hash != request_hash {
        return Err(ServiceError::conflict("幂等键已用于不同请求"));
    }
    Ok(RequestState::Replayed)
}

pub async fn remember(
    transaction: &mut Transaction<'_, MySql>,
    actor: &str,
    key: &str,
    operation: &str,
    request_hash: &str,
) -> Result<(), ServiceError> {
    // 成功业务与幂等记录共用事务，避免业务成功却没有重试依据。
    sqlx::query("INSERT INTO idempotency_keys (idempotency_id, actor_id, idempotency_key, request_hash, operation_code, response_status, created_at) VALUES (?, ?, ?, ?, ?, 'completed', CURRENT_TIMESTAMP)")
        .bind(id("idem")).bind(actor).bind(key).bind(request_hash).bind(operation)
        .execute(&mut **transaction).await
        .map_err(|_| ServiceError::conflict("请求正在提交或幂等键冲突，请保留原键核对"))?;
    Ok(())
}

fn damaged() -> ServiceError {
    ServiceError::internal("幂等记录损坏")
}
