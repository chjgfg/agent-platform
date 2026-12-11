//! 文件交付与模型支出共用执行状态门，阻止取消、过期、旧版本或旧代次继续工作。
use sqlx::Row;

use crate::{
    database::Database,
    service::{ServiceError, pool},
};

/// 不跨文件网络请求持有数据库锁；上传结束后调用方必须再次执行本检查。
pub async fn authorize_delivery(
    database: &Database,
    execution_id: &str,
    agent_id: &str,
    agent_version_id: Option<&str>,
) -> Result<String, ServiceError> {
    // 这次检查只授权当前时刻；网络上传可能耗时，调用方结束后还须重新检查。
    let database_pool = pool(database)?;
    let task_id: String = sqlx::query_scalar(
        "SELECT task_id FROM execution_runs WHERE execution_id = ? AND agent_id = ?",
    )
    .bind(execution_id)
    .bind(agent_id)
    .fetch_optional(database_pool)
    .await
    .map_err(|_| failed())?
    .ok_or_else(|| ServiceError::not_found("执行不存在或无权上传交付物"))?;
    let mut transaction = database_pool.begin().await.map_err(|_| failed())?;
    authorize_running_in_transaction(
        &mut transaction,
        &task_id,
        execution_id,
        agent_id,
        agent_version_id,
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(task_id)
}

/// 与预算意图写入保持同一事务；取消也锁任务，因此取消先提交时不能再新增支出。
pub(crate) async fn authorize_running_in_transaction(
    transaction: &mut sqlx::Transaction<'_, sqlx::MySql>,
    task_id: &str,
    execution_id: &str,
    agent_id: &str,
    agent_version_id: Option<&str>,
) -> Result<(), ServiceError> {
    // 与取消、回执一致：先锁任务，再锁执行和步骤，避免检查与状态更新交错。
    let task =
        sqlx::query("SELECT status, current_version_id FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(task_id)
            .fetch_one(&mut **transaction)
            .await
            .map_err(|_| failed())?;
    let run = sqlx::query("SELECT task_version_id, step_id, agent_version_id, status, attempt, (lease_expires_at > CURRENT_TIMESTAMP) AS lease_active FROM execution_runs WHERE execution_id = ? AND agent_id = ? FOR UPDATE")
        .bind(execution_id).bind(agent_id).fetch_one(&mut **transaction).await.map_err(|_| failed())?;
    let task_status: String = task.try_get("status").map_err(|_| failed())?;
    let current_version: Option<String> =
        task.try_get("current_version_id").map_err(|_| failed())?;
    let run_version: String = run.try_get("task_version_id").map_err(|_| failed())?;
    let bound_agent_version: String = run.try_get("agent_version_id").map_err(|_| failed())?;
    let run_status: String = run.try_get("status").map_err(|_| failed())?;
    let lease_active: Option<i32> = run.try_get("lease_active").map_err(|_| failed())?;
    // 任务、执行、租约与版本必须同时有效，一个条件失效就停止新增工作。
    if task_status != "Running"
        || run_status != "Running"
        || lease_active != Some(1)
        || current_version.as_deref() != Some(run_version.as_str())
        || agent_version_id.is_some_and(|version| version != bound_agent_version)
    {
        return Err(ServiceError::conflict(
            "执行租约、任务版本或 Agent 版本已失效，停止新增工作",
        ));
    }
    let step_id: String = run.try_get("step_id").map_err(|_| failed())?;
    let step = sqlx::query("SELECT status, task_version_id, assigned_agent_id, assigned_agent_version_id FROM task_steps WHERE step_id = ? AND task_id = ? FOR UPDATE")
        .bind(&step_id).bind(task_id).fetch_optional(&mut **transaction).await.map_err(|_| failed())?
        .ok_or_else(|| ServiceError::conflict("交付步骤不存在"))?;
    let step_status: String = step.try_get("status").map_err(|_| failed())?;
    let step_version: String = step.try_get("task_version_id").map_err(|_| failed())?;
    let assigned_agent: Option<String> = step.try_get("assigned_agent_id").map_err(|_| failed())?;
    let assigned_version: Option<String> = step
        .try_get("assigned_agent_version_id")
        .map_err(|_| failed())?;
    let attempt: i32 = run.try_get("attempt").map_err(|_| failed())?;
    let latest_attempt: Option<i32> = sqlx::query_scalar(
        "SELECT MAX(attempt) FROM execution_runs WHERE step_id = ? AND task_version_id = ?",
    )
    .bind(&step_id)
    .bind(&run_version)
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| failed())?;
    let cancelled: Option<String> = sqlx::query_scalar("SELECT execution_event_id FROM execution_events WHERE execution_id = ? AND event_type = 'cancellation_requested' LIMIT 1")
        .bind(execution_id).fetch_optional(&mut **transaction).await.map_err(|_| failed())?;
    // 复核当前分配和最新代次，旧进程即使持有有效令牌也不能继续交付。
    if step_status != "Running"
        || step_version != run_version
        || latest_attempt != Some(attempt)
        || assigned_agent.as_deref() != Some(agent_id)
        || assigned_version.as_deref() != Some(bound_agent_version.as_str())
        || cancelled.is_some()
    {
        return Err(ServiceError::conflict(
            "执行已取消、改派或被新代次替代，停止新增工作",
        ));
    }
    Ok(())
}

fn failed() -> ServiceError {
    ServiceError::internal("无法核对执行状态")
}
