use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::matches;

mod delivery;
pub use delivery::authorize_delivery;
pub(crate) use delivery::authorize_running_in_transaction;

use crate::{
    database::Database,
    service::{ServiceError, id, pool},
};

#[derive(Serialize)]
pub struct ExecutionView {
    pub execution_id: String,
    pub step_id: String,
    pub agent_id: String,
    pub attempt: i32,
    pub status: String,
    pub failure_code: Option<String>,
}

#[derive(Serialize)]
pub struct EventView {
    pub event_id: String,
    pub execution_id: String,
    pub event_type: String,
    pub data: serde_json::Value,
}

#[derive(Serialize)]
pub struct InputSnapshotView {
    pub input_sha256: String,
    pub manifest: platform_agent_sdk::protocol::InputManifest,
}

#[derive(Serialize, Deserialize)]
pub struct CancellationRequest {
    pub expected_task_version_id: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Serialize)]
pub struct CancellationView {
    pub execution_id: String,
    pub cancellation_requested: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    pub cancellation_requested: bool,
}

/// 用户可以请求停止单个 Agent 执行；此操作不代表链上退款或解除资金锁定。
pub async fn request_cancellation(
    database: &Database,
    execution_id: &str,
    principal: &crate::auth::Principal,
    key: &str,
    request: CancellationRequest,
) -> Result<CancellationView, ServiceError> {
    if request.expected_task_version_id.trim().is_empty() {
        return Err(ServiceError::invalid("必须提供当前任务版本"));
    }
    if request
        .reason
        .as_ref()
        .is_some_and(|reason| reason.len() > 512 || reason.chars().any(char::is_control))
    {
        return Err(ServiceError::invalid(
            "取消原因最多 512 字节且不能包含控制字符",
        ));
    }
    // 先取得执行所属任务，再在事务内重做权限检查，避免用 HTTP 层预查代替写权限。
    let database_pool = pool(database)?;
    let task_id: String =
        sqlx::query_scalar("SELECT task_id FROM execution_runs WHERE execution_id = ?")
            .bind(execution_id)
            .fetch_optional(database_pool)
            .await
            .map_err(|_| damaged())?
            .ok_or_else(|| ServiceError::not_found("执行不存在或无权访问"))?;
    let mut transaction = database_pool.begin().await.map_err(|_| damaged())?;
    crate::permissions::authorize_task(
        &mut transaction,
        principal,
        &task_id,
        crate::permissions::TaskAccess::Write,
    )
    .await?;
    let task =
        sqlx::query("SELECT current_version_id, status FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(&task_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| damaged())?;
    // 同一幂等键只能重放原请求；事务锁定任务后才检查，避免取消与回执并发穿越。
    let request_hash = crate::idempotency::fingerprint(execution_id, &request)?;
    if let crate::idempotency::RequestState::Replayed = crate::idempotency::inspect(
        &mut transaction,
        principal.user_id(),
        key,
        "cancel_execution",
        &request_hash,
    )
    .await?
    {
        transaction.commit().await.map_err(|_| damaged())?;
        return Ok(CancellationView {
            execution_id: execution_id.to_owned(),
            cancellation_requested: true,
        });
    }
    let current_version: String = task.try_get("current_version_id").map_err(|_| damaged())?;
    let task_status: String = task.try_get("status").map_err(|_| damaged())?;
    if current_version != request.expected_task_version_id || task_status != "Running" {
        return Err(ServiceError::conflict(
            "任务版本已变更或任务当前不允许停止执行",
        ));
    }
    let run = sqlx::query(
        "SELECT step_id, task_version_id, status FROM execution_runs WHERE execution_id = ? FOR UPDATE",
    )
    .bind(execution_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| damaged())?
    .ok_or_else(|| ServiceError::not_found("执行不存在或无权访问"))?;
    let step_id: String = run.try_get("step_id").map_err(|_| damaged())?;
    let run_version: String = run.try_get("task_version_id").map_err(|_| damaged())?;
    let run_status: String = run.try_get("status").map_err(|_| damaged())?;
    if run_version != current_version {
        return Err(ServiceError::conflict("只能停止当前任务版本的执行"));
    }
    // 取消事件是控制面请求的持久记录，沿用已有事件表而不另加数据库迁移。
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT execution_event_id FROM execution_events WHERE execution_id = ? AND event_type = 'cancellation_requested' LIMIT 1",
    )
    .bind(execution_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| damaged())?;
    let already_requested = existing.is_some();
    if !cancellation_is_allowed(&run_status, already_requested) {
        return Err(ServiceError::conflict("执行已经结束或需要先完成人工核对"));
    }
    if !already_requested {
        let event_data = serde_json::json!({
            "requested_by": principal.user_id(),
            "reason": request.reason.as_deref(),
            "task_version_id": current_version,
        });
        sqlx::query("INSERT INTO execution_events (execution_event_id, execution_id, task_id, step_id, event_type, event_data, occurred_at, created_at) VALUES (?, ?, ?, ?, 'cancellation_requested', ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(id("event")).bind(execution_id).bind(&task_id).bind(&step_id)
            .bind(event_data.to_string()).execute(&mut *transaction).await.map_err(|_| damaged())?;
        if run_status == "Assigned" {
            // 未开始业务处理时可以立即停止派发；仍保留 Unknown，避免自动创建替代执行。
            sqlx::query("UPDATE execution_runs SET status = 'Unknown', failure_code = 'cancelled_before_start', lease_expires_at = NULL, updated_at = CURRENT_TIMESTAMP WHERE execution_id = ? AND status = 'Assigned'")
                .bind(execution_id).execute(&mut *transaction).await.map_err(|_| damaged())?;
            sqlx::query("UPDATE task_steps SET status = 'Unknown', updated_at = CURRENT_TIMESTAMP WHERE step_id = ? AND status = 'Assigned'")
                .bind(&step_id).execute(&mut *transaction).await.map_err(|_| damaged())?;
            sqlx::query("INSERT INTO execution_events (execution_event_id, execution_id, task_id, step_id, event_type, event_data, occurred_at, created_at) VALUES (?, ?, ?, ?, 'cancellation_acknowledged', '{\"before_start\":true}', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
                .bind(id("event")).bind(execution_id).bind(&task_id).bind(&step_id)
                .execute(&mut *transaction).await.map_err(|_| damaged())?;
        }
        sqlx::query("INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, task_id, details_text, created_at) VALUES (?, ?, 'user', 'execution_cancellation_requested', 'execution', ?, ?, ?, CURRENT_TIMESTAMP)")
            .bind(id("audit")).bind(principal.user_id()).bind(execution_id).bind(&task_id)
            .bind(event_data.to_string()).execute(&mut *transaction).await.map_err(|_| damaged())?;
    }
    crate::idempotency::remember(
        &mut transaction,
        principal.user_id(),
        key,
        "cancel_execution",
        &request_hash,
    )
    .await?;
    transaction.commit().await.map_err(|_| damaged())?;
    Ok(CancellationView {
        execution_id: execution_id.to_owned(),
        cancellation_requested: true,
    })
}

/// 只读已冻结的业务清单，不返回任何下载令牌或模型凭证。
pub async fn input_snapshot(
    database: &Database,
    execution_id: &str,
    principal: &crate::auth::Principal,
) -> Result<InputSnapshotView, ServiceError> {
    // 先检查任务读取权限，再校验快照摘要和作用域，不能直接信任存储中的 JSON。
    let database_pool = pool(database)?;
    let task_id: String =
        sqlx::query_scalar("SELECT task_id FROM execution_runs WHERE execution_id = ?")
            .bind(execution_id)
            .fetch_optional(database_pool)
            .await
            .map_err(|_| damaged())?
            .ok_or_else(|| ServiceError::not_found("执行不存在或无权访问"))?;
    crate::permissions::require_read(database, principal, &task_id).await?;
    let row = sqlx::query("SELECT input_sha256, platform_domain, manifest_text FROM execution_input_snapshots WHERE execution_id = ?")
        .bind(execution_id).fetch_optional(database_pool).await.map_err(|_| damaged())?
        .ok_or_else(|| ServiceError::not_found("执行尚未领取或缺少输入快照"))?;
    let text: String = row.try_get("manifest_text").map_err(|_| damaged())?;
    let input_sha256: String = row.try_get("input_sha256").map_err(|_| damaged())?;
    let domain: String = row.try_get("platform_domain").map_err(|_| damaged())?;
    let manifest: platform_agent_sdk::protocol::InputManifest =
        serde_json::from_str(&text).map_err(|_| damaged())?;
    if manifest.sha256().map_err(|_| damaged())? != input_sha256
        || manifest.execution_id != execution_id
        || manifest.task_id != task_id
        || manifest.platform_domain != domain
    {
        return Err(ServiceError::internal(
            "执行输入快照摘要或归属不一致，需要核对存储",
        ));
    }
    Ok(InputSnapshotView {
        input_sha256,
        manifest,
    })
}

/// 控制台读取最近 200 条执行，不把数据库连接或访问令牌下发到浏览器。
pub async fn list(database: &Database, task_id: &str) -> Result<Vec<ExecutionView>, ServiceError> {
    let rows = sqlx::query(
        "SELECT execution_id, step_id, agent_id, attempt, status, failure_code FROM execution_runs WHERE task_id = ? ORDER BY created_at DESC, execution_id DESC LIMIT 200",
    ).bind(task_id).fetch_all(pool(database)?).await
        .map_err(|_| ServiceError::internal("无法读取任务执行记录"))?;
    rows.into_iter()
        .map(|row| {
            Ok(ExecutionView {
                execution_id: row.try_get("execution_id").map_err(|_| damaged())?,
                step_id: row.try_get("step_id").map_err(|_| damaged())?,
                agent_id: row.try_get("agent_id").map_err(|_| damaged())?,
                attempt: row.try_get("attempt").map_err(|_| damaged())?,
                status: row.try_get("status").map_err(|_| damaged())?,
                failure_code: row.try_get("failure_code").map_err(|_| damaged())?,
            })
        })
        .collect()
}

pub async fn events(database: &Database, task_id: &str) -> Result<Vec<EventView>, ServiceError> {
    let rows = sqlx::query(
        "SELECT execution_event_id, execution_id, event_type, event_data FROM execution_events WHERE task_id = ? ORDER BY occurred_at DESC, execution_event_id DESC LIMIT 200",
    ).bind(task_id).fetch_all(pool(database)?).await
        .map_err(|_| ServiceError::internal("无法读取任务事件"))?;
    rows.into_iter()
        .map(|row| {
            let text: String = row.try_get("event_data").map_err(|_| damaged())?;
            Ok(EventView {
                event_id: row.try_get("execution_event_id").map_err(|_| damaged())?,
                execution_id: row.try_get("execution_id").map_err(|_| damaged())?,
                event_type: row.try_get("event_type").map_err(|_| damaged())?,
                data: serde_json::from_str(&text).map_err(|_| damaged())?,
            })
        })
        .collect()
}

/// 续租与回执都先锁任务。过期后即使 worker 尚未扫描，也不能靠迟到心跳复活租约。
pub async fn heartbeat(
    database: &Database,
    execution_id: &str,
    agent_id: &str,
) -> Result<HeartbeatResponse, ServiceError> {
    // 心跳只延长仍有效的租约；过期或已取消的执行不能靠迟到心跳复活。
    let database_pool = pool(database)?;
    let task_id: String = sqlx::query_scalar(
        "SELECT task_id FROM execution_runs WHERE execution_id = ? AND agent_id = ?",
    )
    .bind(execution_id)
    .bind(agent_id)
    .fetch_optional(database_pool)
    .await
    .map_err(|_| ServiceError::unavailable("无法读取执行租约"))?
    .ok_or_else(|| ServiceError::not_found("执行不存在或无权访问"))?;
    let mut transaction = database_pool.begin().await.map_err(|_| damaged())?;
    let task =
        sqlx::query("SELECT status, current_version_id FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(&task_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| damaged())?;
    let status: String = task.try_get("status").map_err(|_| damaged())?;
    let version: String = task.try_get("current_version_id").map_err(|_| damaged())?;
    let run = sqlx::query(
        "SELECT step_id, task_version_id, status FROM execution_runs WHERE execution_id = ? AND agent_id = ? FOR UPDATE",
    )
    .bind(execution_id)
    .bind(agent_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| ServiceError::unavailable("无法读取执行租约"))?
    .ok_or_else(|| ServiceError::not_found("执行不存在或无权访问"))?;
    let run_status: String = run.try_get("status").map_err(|_| damaged())?;
    // 取消请求优先于续租；确认后清除租约并标为 Unknown，等待人工核对副作用。
    let cancellation: Option<String> = sqlx::query_scalar(
        "SELECT execution_event_id FROM execution_events WHERE execution_id = ? AND event_type = 'cancellation_requested' LIMIT 1",
    )
    .bind(execution_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| damaged())?;
    if cancellation.is_some() {
        if ["Assigned", "Running"].contains(&run_status.as_str()) {
            let step_id: String = run.try_get("step_id").map_err(|_| damaged())?;
            sqlx::query("UPDATE execution_runs SET status = 'Unknown', failure_code = 'cancellation_requested', lease_expires_at = NULL, updated_at = CURRENT_TIMESTAMP WHERE execution_id = ? AND status IN ('Assigned','Running')")
                .bind(execution_id).execute(&mut *transaction).await.map_err(|_| damaged())?;
            sqlx::query("UPDATE task_steps SET status = 'Unknown', updated_at = CURRENT_TIMESTAMP WHERE step_id = ? AND status IN ('Assigned','Running')")
                .bind(&step_id).execute(&mut *transaction).await.map_err(|_| damaged())?;
            sqlx::query("INSERT INTO execution_events (execution_event_id, execution_id, task_id, step_id, event_type, event_data, occurred_at, created_at) VALUES (?, ?, ?, ?, 'cancellation_acknowledged', '{\"before_start\":false}', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
                .bind(id("event")).bind(execution_id).bind(&task_id).bind(&step_id)
                .execute(&mut *transaction).await.map_err(|_| damaged())?;
        } else if run_status != "Unknown" {
            return Err(ServiceError::conflict("执行已结束，不能处理取消信号"));
        }
        transaction.commit().await.map_err(|_| damaged())?;
        return Ok(HeartbeatResponse {
            cancellation_requested: true,
        });
    }
    if status != "Running" {
        return Err(ServiceError::conflict("任务当前不允许续租"));
    }
    let changed = sqlx::query(
        "UPDATE execution_runs SET lease_expires_at = DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 10 MINUTE), updated_at = CURRENT_TIMESTAMP WHERE execution_id = ? AND agent_id = ? AND task_version_id = ? AND status = 'Running' AND lease_expires_at > CURRENT_TIMESTAMP",
    ).bind(execution_id).bind(agent_id).bind(version).execute(&mut *transaction).await
        .map_err(|_| ServiceError::unavailable("执行续租失败"))?;
    // 只有尚未过期的 Running 执行才能续租，更新零行表示必须停止并核对。
    if changed.rows_affected() != 1 {
        return Err(ServiceError::conflict(
            "执行已结束或租约已过期，需要核对后恢复",
        ));
    }
    transaction.commit().await.map_err(|_| damaged())?;
    Ok(HeartbeatResponse {
        cancellation_requested: false,
    })
}

pub enum ExpiryOutcome {
    NoExpiredExecution,
    MarkedUnknown { execution_id: String },
}

/// 一次处理一条过期执行，任务、步骤和执行在同一事务内一起冻结。
pub async fn expire_one(database: &Database) -> Result<ExpiryOutcome, ServiceError> {
    // 先找候选，再在任务锁内复查过期条件，避免把刚续租的执行错误冻结。
    let database_pool = pool(database)?;
    let candidate = sqlx::query(
        "SELECT task_id, execution_id FROM execution_runs WHERE status IN ('Assigned','Running') AND lease_expires_at <= CURRENT_TIMESTAMP ORDER BY lease_expires_at LIMIT 1",
    ).fetch_optional(database_pool).await.map_err(|_| damaged())?;
    let Some(candidate) = candidate else {
        return Ok(ExpiryOutcome::NoExpiredExecution);
    };
    let task_id: String = candidate.try_get("task_id").map_err(|_| damaged())?;
    let execution_id: String = candidate.try_get("execution_id").map_err(|_| damaged())?;
    let mut transaction = database_pool.begin().await.map_err(|_| damaged())?;
    sqlx::query("SELECT task_id FROM tasks WHERE task_id = ? FOR UPDATE")
        .bind(&task_id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| damaged())?;
    let step: Option<String> = sqlx::query_scalar(
        "SELECT step_id FROM execution_runs WHERE execution_id = ? AND status IN ('Assigned','Running') AND lease_expires_at <= CURRENT_TIMESTAMP FOR UPDATE",
    ).bind(&execution_id).fetch_optional(&mut *transaction).await.map_err(|_| damaged())?;
    let Some(step_id) = step else {
        return Ok(ExpiryOutcome::NoExpiredExecution);
    };
    // 租约到期只能证明失去联系，不能证明业务没发生，保留 Unknown 等人工核对。
    sqlx::query("UPDATE execution_runs SET status = 'Unknown', failure_code = 'lease_expired', updated_at = CURRENT_TIMESTAMP WHERE execution_id = ?")
        .bind(&execution_id).execute(&mut *transaction).await.map_err(|_| damaged())?;
    sqlx::query("UPDATE task_steps SET status = 'Unknown', updated_at = CURRENT_TIMESTAMP WHERE step_id = ? AND status IN ('Assigned','Running')")
        .bind(&step_id).execute(&mut *transaction).await.map_err(|_| damaged())?;
    sqlx::query("INSERT INTO execution_events (execution_event_id, execution_id, task_id, step_id, event_type, event_data, occurred_at, created_at) VALUES (?, ?, ?, ?, 'lease_expired', '{}', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(id("event")).bind(&execution_id).bind(&task_id).bind(step_id)
        .execute(&mut *transaction).await.map_err(|_| damaged())?;
    transaction.commit().await.map_err(|_| damaged())?;
    Ok(ExpiryOutcome::MarkedUnknown { execution_id })
}

#[derive(Serialize, Deserialize)]
pub struct RecoveryRequest {
    pub expected_attempt: i32,
    pub side_effects_verified_safe: bool,
    pub evidence: String,
}

/// 人工核对后只把步骤重新排队。下一次调度创建新 execution_id，绝不覆盖旧回执。
pub async fn retry(
    database: &Database,
    execution_id: &str,
    principal: &crate::auth::Principal,
    key: &str,
    request: RecoveryRequest,
) -> Result<(), ServiceError> {
    // 人工恢复必须给出副作用核对证据；原执行留档，新调度使用新代次。
    let actor = principal.user_id();
    if !request.side_effects_verified_safe
        || request.evidence.trim().len() < 8
        || request.evidence.len() > 8192
    {
        return Err(ServiceError::invalid(
            "必须提供副作用已核对的证据，长度为 8 到 8192 字节",
        ));
    }
    let database_pool = pool(database)?;
    let task_id: String =
        sqlx::query_scalar("SELECT task_id FROM execution_runs WHERE execution_id = ?")
            .bind(execution_id)
            .fetch_optional(database_pool)
            .await
            .map_err(|_| damaged())?
            .ok_or_else(|| ServiceError::not_found("执行记录不存在"))?;
    let mut transaction = database_pool.begin().await.map_err(|_| damaged())?;
    crate::permissions::authorize_task(
        &mut transaction,
        principal,
        &task_id,
        crate::permissions::TaskAccess::Write,
    )
    .await?;
    let task =
        sqlx::query("SELECT current_version_id, status FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(&task_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| damaged())?;
    let request_hash = crate::idempotency::fingerprint(execution_id, &request)?;
    if let crate::idempotency::RequestState::Replayed = crate::idempotency::inspect(
        &mut transaction,
        actor,
        key,
        "retry_execution",
        &request_hash,
    )
    .await?
    {
        return Ok(());
    }
    let version: String = task.try_get("current_version_id").map_err(|_| damaged())?;
    let task_status: String = task.try_get("status").map_err(|_| damaged())?;
    if !["Running", "WaitingInput"].contains(&task_status.as_str()) {
        return Err(ServiceError::conflict("任务当前不允许恢复"));
    }
    let run = sqlx::query("SELECT step_id, task_version_id, attempt, status FROM execution_runs WHERE execution_id = ? FOR UPDATE")
        .bind(execution_id).fetch_one(&mut *transaction).await.map_err(|_| damaged())?;
    let step_id: String = run.try_get("step_id").map_err(|_| damaged())?;
    let run_version: String = run.try_get("task_version_id").map_err(|_| damaged())?;
    let attempt: i32 = run.try_get("attempt").map_err(|_| damaged())?;
    let status: String = run.try_get("status").map_err(|_| damaged())?;
    let newest: i32 =
        sqlx::query_scalar("SELECT MAX(attempt) FROM execution_runs WHERE step_id = ?")
            .bind(&step_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| damaged())?;
    // 恢复必须针对当前版本的最新异常代次，防止两份人工操作同时重启同一步骤。
    if run_version != version
        || attempt != request.expected_attempt
        || attempt != newest
        || !["Unknown", "Failed", "WaitingInput"].contains(&status.as_str())
    {
        return Err(ServiceError::conflict("只允许恢复当前版本的最新异常执行"));
    }
    // 这里只把步骤重新排队；原执行会标为 Superseded，不覆盖其历史回执。
    let updated = sqlx::query("UPDATE task_steps SET status = 'Pending', assigned_agent_id = NULL, assigned_agent_version_id = NULL, updated_at = CURRENT_TIMESTAMP WHERE step_id = ? AND status IN ('Unknown','Failed','WaitingInput')")
        .bind(&step_id).execute(&mut *transaction).await.map_err(|_| damaged())?;
    if updated.rows_affected() != 1 {
        return Err(ServiceError::conflict("步骤已经恢复，请重新读取执行记录"));
    }
    sqlx::query("UPDATE execution_runs SET status = 'Superseded', failure_code = 'manual_retry_authorized', lease_expires_at = NULL, updated_at = CURRENT_TIMESTAMP WHERE execution_id = ?")
        .bind(execution_id).execute(&mut *transaction).await.map_err(|_| damaged())?;
    sqlx::query("UPDATE artifacts SET status = 'superseded' WHERE execution_id = ? AND status = 'submitted'")
        .bind(execution_id).execute(&mut *transaction).await.map_err(|_| damaged())?;
    sqlx::query(
        "UPDATE tasks SET status = 'Running', updated_at = CURRENT_TIMESTAMP WHERE task_id = ?",
    )
    .bind(&task_id)
    .execute(&mut *transaction)
    .await
    .map_err(|_| damaged())?;
    sqlx::query("INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, task_id, details_text, created_at) VALUES (?, ?, 'user', 'execution_retry_authorized', 'execution', ?, ?, ?, CURRENT_TIMESTAMP)")
        .bind(id("audit")).bind(actor).bind(execution_id).bind(task_id)
        .bind(serde_json::json!({"previous_status":status,"attempt":attempt,"evidence":request.evidence}).to_string())
        .execute(&mut *transaction).await.map_err(|_| damaged())?;
    crate::idempotency::remember(
        &mut transaction,
        actor,
        key,
        "retry_execution",
        &request_hash,
    )
    .await?;
    transaction.commit().await.map_err(|_| damaged())?;
    Ok(())
}

fn damaged() -> ServiceError {
    ServiceError::internal("执行账本读写失败")
}

/// 只有正在执行、尚未开始，或已有取消记录的 Unknown 执行可以接受幂等取消请求。
fn cancellation_is_allowed(run_status: &str, already_requested: bool) -> bool {
    matches!(
        (run_status, already_requested),
        ("Assigned", false) | ("Running", false) | ("Assigned" | "Running" | "Unknown", true)
    )
}

#[cfg(test)]
mod cancellation_tests {
    use super::cancellation_is_allowed;

    #[test]
    fn cancellation_is_limited_to_active_or_already_cancelled_executions() {
        assert!(cancellation_is_allowed("Assigned", false));
        assert!(cancellation_is_allowed("Running", false));
        assert!(!cancellation_is_allowed("Unknown", false));
        assert!(cancellation_is_allowed("Unknown", true));
        assert!(!cancellation_is_allowed("Submitted", true));
        assert!(!cancellation_is_allowed("Failed", false));
    }
}
