//! 输出与调用完成同事务保存；迟到回包不能覆盖恢复扫描或人工核费。
use super::validate;
use crate::{
    database::Database,
    service::{ServiceError, pool},
};
use serde_json::Value;
use sqlx::Row;

pub(super) async fn finish(
    database: &Database,
    proposal: &str,
    value: Value,
) -> Result<(), ServiceError> {
    // 先取文本并拒绝工具输出，再将建议与模型调用完成状态一起保存。
    let message = value.pointer("/choices/0/message");
    let text = message
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty());
    let no_tools = message
        .and_then(|m| m.get("tool_calls"))
        .is_none_or(|calls| calls.is_null() || calls.as_array().is_some_and(Vec::is_empty));
    let Some(text) = text.filter(|_| no_tools) else {
        return crate::models::mark_unknown(pool(database)?, proposal, "invalid_planner_response")
            .await;
    };
    let pool = pool(database)?;
    let task: String =
        sqlx::query_scalar("SELECT task_id FROM plan_proposals WHERE proposal_id = ?")
            .bind(proposal)
            .fetch_one(pool)
            .await
            .map_err(|_| failed())?;
    let mut tx = pool.begin().await.map_err(|_| failed())?;
    // 与预算、版本变更、恢复及核费遵守同一任务锁顺序。
    sqlx::query("SELECT task_id FROM tasks WHERE task_id = ? FOR UPDATE")
        .bind(&task)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| failed())?;
    let row = sqlx::query("SELECT task_version_id, capabilities_text, available_budget_text FROM plan_proposals WHERE proposal_id = ? FOR UPDATE")
        .bind(proposal).fetch_one(&mut *tx).await.map_err(|_| failed())?;
    let version: String = row.try_get("task_version_id").map_err(|_| failed())?;
    let available: String = row.try_get("available_budget_text").map_err(|_| failed())?;
    let capabilities: String = row.try_get("capabilities_text").map_err(|_| failed())?;
    let capabilities: Vec<String> = serde_json::from_str(&capabilities).map_err(|_| failed())?;
    let plan = validate::decode(text, &version, &capabilities, &available);
    let input = value
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64)
        .and_then(|n| i64::try_from(n).ok());
    let output = value
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64)
        .and_then(|n| i64::try_from(n).ok());
    let updated = sqlx::query(
        r#"UPDATE model_calls SET status = 'completed', input_tokens = ?, output_tokens = ?,
        usage_status = 'pending_reconciliation', finished_at = CURRENT_TIMESTAMP
        WHERE call_id = ? AND status = 'pending' AND finished_at IS NULL AND actual_cost IS NULL
          AND COALESCE(started_at,created_at) > DATE_SUB(CURRENT_TIMESTAMP, INTERVAL ? SECOND)"#,
    )
    .bind(input)
    .bind(output)
    .bind(proposal)
    .bind(crate::models::RECOVERY_AGE_SECONDS)
    .execute(&mut *tx)
    .await
    .map_err(|_| failed())?;
    // 迟到回包不能改写恢复或核费后的记录；先回滚本事务，再按原意图处理未知状态。
    if updated.rows_affected() == 0 {
        tx.rollback().await.map_err(|_| failed())?;
        return crate::models::mark_unknown(pool, proposal, "planner_completion_window_closed")
            .await;
    }
    let (status, encoded, error) = match plan {
        Ok(plan) => (
            "ready",
            Some(serde_json::to_string(&plan).map_err(|_| failed())?),
            None,
        ),
        // 输出不合规也不能抹掉已发生的调用，费用仍由原核费账本处理。
        Err(_) => ("invalid", None, Some("invalid_plan")),
    };
    sqlx::query("UPDATE plan_proposals SET status = ?, plan_text = ?, error_code = ?, finished_at = CURRENT_TIMESTAMP WHERE proposal_id = ? AND status = 'pending'")
        .bind(status).bind(encoded).bind(error).bind(proposal).execute(&mut *tx).await.map_err(|_| failed())?;
    tx.commit().await.map_err(|_| failed())
}
fn failed() -> ServiceError {
    ServiceError::internal("规划回包未能完整保存，请查询原请求核对")
}
