//! 刷新后按任务读取原建议，合并调用状态；不返回凭证、渠道地址和冻结提示正文。
use super::ProposalView;
use crate::{
    auth::Principal,
    database::Database,
    permissions::{TaskAccess, authorize_task},
    service::{ServiceError, pool},
};
use sqlx::{MySql, Row, Transaction, mysql::MySqlRow};

const SELECT: &str = r#"SELECT p.*, c.status AS call_status, c.usage_status, c.error_code AS call_error,
    (COALESCE(c.started_at,c.created_at) <= DATE_SUB(CURRENT_TIMESTAMP, INTERVAL ? SECOND)) AS expired,
    t.current_version_id FROM plan_proposals p JOIN model_calls c ON c.call_id = p.call_id
    JOIN tasks t ON t.task_id = p.task_id"#;

pub async fn list(
    database: &Database,
    task: &str,
    principal: &Principal,
) -> Result<Vec<ProposalView>, ServiceError> {
    let mut tx = authorized(database, task, principal).await?;
    let rows = sqlx::query(&std::format!(
        "{SELECT} WHERE p.task_id = ? ORDER BY p.created_at DESC, p.proposal_id DESC LIMIT 20"
    ))
    .bind(crate::models::RECOVERY_AGE_SECONDS)
    .bind(task)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| failed())?;
    let result = rows.iter().map(view).collect::<Result<_, _>>()?;
    tx.commit().await.map_err(|_| failed())?;
    Ok(result)
}

pub(super) async fn one(
    database: &Database,
    task: &str,
    principal: &Principal,
    proposal: &str,
) -> Result<ProposalView, ServiceError> {
    let mut tx = authorized(database, task, principal).await?;
    let row = sqlx::query(&std::format!(
        "{SELECT} WHERE p.task_id = ? AND p.proposal_id = ?"
    ))
    .bind(crate::models::RECOVERY_AGE_SECONDS)
    .bind(task)
    .bind(proposal)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| failed())?
    .ok_or_else(|| ServiceError::not_found("规划建议不存在"))?;
    let result = view(&row)?;
    tx.commit().await.map_err(|_| failed())?;
    Ok(result)
}

async fn authorized<'a>(
    database: &'a Database,
    task: &str,
    principal: &Principal,
) -> Result<Transaction<'a, MySql>, ServiceError> {
    // 读取建议也要复核当前任务权限，猜中提案编号不能绕过任务成员范围。
    let mut tx = pool(database)?.begin().await.map_err(|_| failed())?;
    authorize_task(&mut tx, principal, task, TaskAccess::Read).await?;
    Ok(tx)
}

fn view(row: &MySqlRow) -> Result<ProposalView, ServiceError> {
    // 根据原调用补全待处理状态；过期输出显示 unknown，旧版本建议明确标 stale。
    let mut status: String = row.try_get("status").map_err(|_| failed())?;
    let call: String = row.try_get("call_status").map_err(|_| failed())?;
    let expired: bool = row.try_get("expired").map_err(|_| failed())?;
    if status == "pending" {
        status = if call == "pending" && !expired {
            "pending"
        } else if call == "failed" {
            "failed"
        } else {
            "unknown"
        }
        .to_owned();
    }
    let version: String = row.try_get("task_version_id").map_err(|_| failed())?;
    let current: String = row.try_get("current_version_id").map_err(|_| failed())?;
    let encoded: Option<String> = row.try_get("plan_text").map_err(|_| failed())?;
    let error: Option<String> = row.try_get("error_code").map_err(|_| failed())?;
    Ok(ProposalView {
        proposal_id: row.try_get("proposal_id").map_err(|_| failed())?,
        task_version_id: version.clone(),
        planner_agent_id: row.try_get("planner_agent_id").map_err(|_| failed())?,
        call_id: row.try_get("call_id").map_err(|_| failed())?,
        status,
        usage_status: row.try_get("usage_status").map_err(|_| failed())?,
        available_budget: row.try_get("available_budget_text").map_err(|_| failed())?,
        stale: version != current,
        error_code: error.or(row.try_get("call_error").map_err(|_| failed())?),
        plan: encoded
            .map(|text| serde_json::from_str(&text).map_err(|_| failed()))
            .transpose()?,
    })
}
fn failed() -> ServiceError {
    ServiceError::internal("无法读取原规划建议")
}
