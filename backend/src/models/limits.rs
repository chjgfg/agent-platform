//! 渠道统一入口：配置与调用登记共用数据库行锁，多个进程也不能各算一份额度。
use crate::{
    database::Database,
    idempotency::{self, RequestState},
    service::{ServiceError, id, pool},
};
use serde::{Deserialize, Serialize};
use sqlx::{MySql, Row, Transaction};

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LimitsView {
    /// 额度属于渠道，所有使用该渠道的 Agent 共同消费。
    pub channel_id: String,
    /// 未结束的本地调用意图上限；未知费用并不表示本地 HTTP 仍在途。
    pub max_in_flight: i32,
    /// 滚动六十秒登记上限，包含登记后发送前失败的意图。
    pub requests_per_minute: i32,
    /// 配置版本；页面保存时原样带回，防止覆盖其他管理员刚保存的配置。
    pub revision: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveLimitsRequest {
    /// 新的并发上限；降低上限不会取消已经登记的调用。
    pub max_in_flight: i32,
    /// 新的六十秒登记上限；不是每个 Agent 各自拥有的额度。
    pub requests_per_minute: i32,
    /// 页面读取时得到的版本；原请求重试仍携带原版本和原幂等键。
    pub expected_revision: String,
}
fn validate(concurrency: i32, rate: i32) -> Result<(), ServiceError> {
    // 零不能代表关闭限制，负数和过大数值也不能绕开平台允许的范围。
    if !(1..=128).contains(&concurrency) || !(1..=100000).contains(&rate) {
        return Err(ServiceError::invalid(
            "并发须为 1–128，六十秒登记上限须为 1–100000",
        ));
    }
    Ok(())
}
fn decode(channel: &str, row: sqlx::mysql::MySqlRow) -> Result<LimitsView, ServiceError> {
    let view = LimitsView {
        channel_id: channel.to_owned(),
        max_in_flight: row.try_get("max_in_flight").map_err(|_| failed())?,
        requests_per_minute: row.try_get("requests_per_minute").map_err(|_| failed())?,
        revision: row.try_get("revision").map_err(|_| failed())?,
    };
    // 损坏的数据库值不能成为绕过门的“无限制”配置。
    validate(view.max_in_flight, view.requests_per_minute).map_err(|_| failed())?;
    Ok(view)
}

/// 调用方必须先锁任务，再锁渠道，随后才锁模型目录和限流行；不升级原共享锁。
pub(crate) async fn lock_channel(
    tx: &mut Transaction<'_, MySql>,
    channel: &str,
) -> Result<(), ServiceError> {
    // 共享锁允许多个调用检查渠道，但在本事务结束前阻止渠道被停用或修改。
    let exists: Option<String> = sqlx::query_scalar("SELECT channel_id FROM model_channels WHERE channel_id = ? AND status = 'active' FOR SHARE")
        .bind(channel).fetch_optional(&mut **tx).await.map_err(|_| failed())?;
    if exists.is_none() {
        return Err(ServiceError::not_found("渠道不存在或已停用"));
    }
    Ok(())
}
async fn lock_limits(
    tx: &mut Transaction<'_, MySql>,
    channel: &str,
) -> Result<LimitsView, ServiceError> {
    // 初次物化仍保留 default 版本，管理员之前读取的默认表单不会无故失效。
    sqlx::query("INSERT INTO model_channel_limits (channel_id, max_in_flight, requests_per_minute, revision, updated_at) VALUES (?, 4, 60, 'default', CURRENT_TIMESTAMP) ON DUPLICATE KEY UPDATE channel_id = channel_id")
        .bind(channel).execute(&mut **tx).await.map_err(|_| failed())?;
    // 每个渠道只有一行额度配置；排他锁让检查额度和登记意图依次完成。
    let row = sqlx::query("SELECT max_in_flight, requests_per_minute, revision FROM model_channel_limits WHERE channel_id = ? FOR UPDATE")
        .bind(channel).fetch_one(&mut **tx).await.map_err(|_| failed())?;
    decode(channel, row)
}
pub async fn get(database: &Database, channel: &str) -> Result<LimitsView, ServiceError> {
    // 先确认渠道仍启用，再读配置；不存在的渠道不能伪装成使用默认额度。
    let mut tx = pool(database)?.begin().await.map_err(|_| failed())?;
    lock_channel(&mut tx, channel).await?;
    let row = sqlx::query("SELECT max_in_flight, requests_per_minute, revision FROM model_channel_limits WHERE channel_id = ?")
        .bind(channel).fetch_optional(&mut *tx).await.map_err(|_| failed())?;
    // 只读不创建运行记录；新渠道与旧渠道使用相同保守默认。
    let view = match row {
        Some(row) => decode(channel, row)?,
        None => LimitsView {
            channel_id: channel.to_owned(),
            max_in_flight: 4,
            requests_per_minute: 60,
            revision: "default".to_owned(),
        },
    };
    tx.commit().await.map_err(|_| failed())?;
    Ok(view)
}
pub async fn save(
    database: &Database,
    channel: &str,
    actor: &str,
    key: &str,
    request: SaveLimitsRequest,
) -> Result<(), ServiceError> {
    validate(request.max_in_flight, request.requests_per_minute)?;
    // 把渠道和完整正文一起计算摘要，同一个请求键不能拿来修改另一份配置。
    let hash = idempotency::fingerprint(channel, &request)?;
    let mut tx = pool(database)?.begin().await.map_err(|_| failed())?;
    lock_channel(&mut tx, channel).await?;
    let current = lock_limits(&mut tx, channel).await?;
    // 锁定同一渠道后才查原键，并发响应丢失重传只保留一次配置和审计。
    if let RequestState::Replayed =
        idempotency::inspect(&mut tx, actor, key, "save_channel_limits", &hash).await?
    {
        tx.commit().await.map_err(|_| failed())?;
        return Ok(());
    }
    // 新请求必须基于当前版本；提前返回错误时事务不会提交任何配置变化。
    if request.expected_revision != current.revision {
        return Err(ServiceError::conflict("限流配置已变化，请重新读取后修改"));
    }
    // 即使数值改回原值也生成新版本，不能让历史表单重新获得覆盖资格。
    sqlx::query("UPDATE model_channel_limits SET max_in_flight = ?, requests_per_minute = ?, revision = ?, updated_at = CURRENT_TIMESTAMP WHERE channel_id = ?")
        .bind(request.max_in_flight).bind(request.requests_per_minute).bind(id("limits")).bind(channel)
        .execute(&mut *tx).await.map_err(|_| failed())?;
    // 配置、操作者审计和幂等凭据一起提交，任一步失败都会撤回前面的写入。
    sqlx::query("INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, details_text, created_at) VALUES (?, ?, 'user', 'channel_limits_saved', 'model_channel', ?, ?, CURRENT_TIMESTAMP)")
        .bind(id("audit")).bind(actor).bind(channel).bind(serde_json::to_string(&request).map_err(|_| failed())?)
        .execute(&mut *tx).await.map_err(|_| failed())?;
    idempotency::remember(&mut tx, actor, key, "save_channel_limits", &hash).await?;
    // 降额只影响未来登记；已有调用及预留账本没有修改。
    tx.commit().await.map_err(|_| failed())?;
    Ok(())
}

/// 调用方已持渠道共享锁；此门与新意图在同一事务提交，拒绝时整笔回滚。
pub(crate) async fn require_capacity(
    tx: &mut Transaction<'_, MySql>,
    channel: &str,
) -> Result<(), ServiceError> {
    let limits = lock_limits(tx, channel).await?;
    // 必须使用当前锁定读。任务事务之前可能已建立快照，普通 COUNT 会漏掉刚提交的其他任务。
    // 只读取判断满额所需的有界记录，不把全渠道历史调用载入内存。
    // pending 即使已经超时也先占位，必须经恢复流程结束后才能腾出名额。
    let pending: Vec<String> = sqlx::query_scalar("SELECT call_id FROM model_calls WHERE channel_id = ? AND status = 'pending' AND finished_at IS NULL ORDER BY call_id LIMIT ? FOR UPDATE")
        .bind(channel).bind(limits.max_in_flight).fetch_all(&mut **tx).await.map_err(|_| failed())?;
    if pending.len() >= limits.max_in_flight as usize {
        return Err(full("渠道在途调用已满，请查询原请求或等待原调用结束"));
    }
    // 速率按登记时间计算，已完成、失败和未知结果都占最近六十秒的额度。
    let recent: Vec<String> = sqlx::query_scalar("SELECT call_id FROM model_calls WHERE channel_id = ? AND created_at > DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 60 SECOND) ORDER BY created_at, call_id LIMIT ? FOR UPDATE")
        .bind(channel).bind(limits.requests_per_minute).fetch_all(&mut **tx).await.map_err(|_| failed())?;
    if recent.len() >= limits.requests_per_minute as usize {
        return Err(full("渠道六十秒调用登记额度已满，请稍后发起新意图"));
    }
    Ok(())
}
fn full(message: &str) -> ServiceError {
    // HTTP 层把这个错误映射为 429，调用方不能把它当作供应商失败自动重发。
    ServiceError {
        code: "rate_limited",
        message: message.to_owned(),
    }
}
fn failed() -> ServiceError {
    ServiceError::internal("无法核对或保存渠道限流配置")
}

#[cfg(test)]
mod tests;
