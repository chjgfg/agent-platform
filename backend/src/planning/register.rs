//! 草稿调用没有步骤和执行身份，但选择、费用及提案必须同事务登记。
use super::{ProposalRequest, channel::Channel};
use crate::{
    amount::read_database_amount,
    service::{ServiceError, id},
};
use sqlx::{MySql, Transaction};

pub(super) async fn intent(
    tx: &mut Transaction<'_, MySql>,
    proposal: &str,
    task: &str,
    request: &ProposalRequest,
    channel: &Channel,
) -> Result<String, ServiceError> {
    // 规划没有执行 ID；费用、选择和调用仍使用同一提案编号关联，便于恢复和核费。
    sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, amount, currency_code, status, reason_code, created_at) VALUES (?, ?, ?, ?, 'platform_units', 'reserved', 'model_call', CURRENT_TIMESTAMP)")
        .bind(proposal).bind(task).bind(&request.task_version_id).bind(&channel.cost).execute(&mut **tx).await.map_err(|_| failed())?;
    let selection = id("selection");
    sqlx::query(r#"INSERT INTO model_selections (selection_id, task_id, task_version_id, agent_id, policy_id, channel_id, model_name, credential_id, credential_version, selection_reason, privacy_check, budget_check, status, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'draft_planning', 'passed', 'passed', 'selected', CURRENT_TIMESTAMP)"#)
        .bind(&selection).bind(task).bind(&request.task_version_id).bind(&request.planner_agent_id)
        .bind(&channel.policy).bind(&channel.channel).bind(&channel.model).bind(&channel.credential).bind(&channel.credential_version)
        .execute(&mut **tx).await.map_err(|_| failed())?;
    sqlx::query(r#"INSERT INTO model_calls (call_id, selection_id, task_id, agent_id, channel_id, model_name, request_id, status, usage_status, started_at, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', 'unknown', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)"#)
        .bind(proposal).bind(selection).bind(task).bind(&request.planner_agent_id).bind(&channel.channel).bind(&channel.model).bind(proposal)
        .execute(&mut **tx).await.map_err(|_| failed())?;
    // 扣除本次规划预留及历史占用后再冻结可报价余额，建议不能花掉尚未核实的费用。
    let remaining: String = sqlx::query_scalar(
        r#"SELECT CAST(CAST(? AS DECIMAL(38,18)) - COALESCE(SUM(amount),0) AS CHAR)
        FROM budget_reservations WHERE task_id = ? AND status IN ('reserved','spent','unknown')"#,
    )
    .bind(request_budget(tx, task).await?)
    .bind(task)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| failed())?;
    read_database_amount(&remaining)
}

async fn request_budget(
    tx: &mut Transaction<'_, MySql>,
    task: &str,
) -> Result<String, ServiceError> {
    sqlx::query_scalar("SELECT CAST(budget_total AS CHAR) FROM tasks WHERE task_id = ?")
        .bind(task)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| failed())
}
fn failed() -> ServiceError {
    ServiceError::internal("无法登记规划调用意图")
}
