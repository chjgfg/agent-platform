//! 模型调用只读账本：任务成员查看分页历史，Agent 只查询自己执行的原请求。
use std::format;

use platform_agent_sdk::ModelCallRecord;
use serde::{Deserialize, Serialize};
use sqlx::{MySql, Row, Transaction, mysql::MySqlRow};

use crate::{
    amount::read_database_amount,
    auth::Principal,
    database::Database,
    permissions::{TaskAccess, authorize_task},
    service::{ServiceError, pool},
};

#[derive(Default, Deserialize)]
pub struct HistoryQuery {
    pub limit: Option<u32>,
    pub before: Option<String>,
}

#[derive(Serialize)]
pub struct ModelCallPage {
    pub items: Vec<ModelCallRecord>,
    pub next_cursor: Option<String>,
}

// 不选择请求/响应正文、URL、密钥引用、密文或自由错误文本；调用和选择必须属于同一任务。
const COLUMNS: &str = "c.call_id, c.request_id, c.task_id, s.task_version_id, c.step_id, c.execution_id, c.agent_id, c.channel_id, c.model_name, c.status, CAST(c.input_tokens AS CHAR) AS input_tokens, CAST(c.output_tokens AS CHAR) AS output_tokens, CAST(c.estimated_cost AS CHAR) AS estimated_cost, CAST(c.actual_cost AS CHAR) AS actual_cost, c.usage_status, c.error_code, DATE_FORMAT(c.started_at, '%Y-%m-%dT%H:%i:%sZ') AS started_at, DATE_FORMAT(c.finished_at, '%Y-%m-%dT%H:%i:%sZ') AS finished_at, c.selection_id, s.policy_id, s.selection_reason, s.privacy_check, s.budget_check, CAST(COALESCE(r.original_reserved_amount, b.amount) AS CHAR) AS reserved_amount, CAST(b.amount AS CHAR) AS accounted_amount, b.status AS reservation_status";
const JOINS: &str = "FROM model_calls c LEFT JOIN model_selections s ON s.selection_id = c.selection_id AND s.task_id = c.task_id AND s.agent_id = c.agent_id LEFT JOIN budget_reservations b ON b.reservation_id = c.call_id AND b.task_id = c.task_id AND b.reason_code = 'model_call' LEFT JOIN model_cost_reconciliations r ON r.call_id = c.call_id AND r.task_id = c.task_id";

/// 权限检查和数据读取在同一事务，撤销组织成员时不能穿过已经完成的权限复核。
pub async fn list_calls(
    database: &Database,
    principal: &Principal,
    task_id: &str,
    query: HistoryQuery,
) -> Result<ModelCallPage, ServiceError> {
    // 先在事务内核对任务权限，再按游标取页，避免撤权后继续读取任务费用。
    let limit = query.limit.unwrap_or(30);
    if !(1..=100).contains(&limit) {
        return Err(ServiceError::invalid(
            "每页模型调用数量必须在 1 到 100 之间",
        ));
    }
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    authorize_task(&mut transaction, principal, task_id, TaskAccess::Read).await?;
    // 使用稳定的创建时间和调用 ID 双排序。只接受本任务中的游标，不能借游标探测他人记录。
    let rows = if let Some(before) = query.before {
        let cursor: Option<String> =
            sqlx::query_scalar("SELECT call_id FROM model_calls WHERE call_id = ? AND task_id = ?")
                .bind(&before)
                .bind(task_id)
                .fetch_optional(&mut *transaction)
                .await
                .map_err(|_| failed())?;
        if cursor.is_none() {
            return Err(ServiceError::invalid("模型调用游标无效，请重新加载第一页"));
        }
        sqlx::query(&format!("SELECT {COLUMNS} {JOINS} JOIN model_calls boundary ON boundary.call_id = ? AND boundary.task_id = c.task_id WHERE c.task_id = ? AND (c.created_at < boundary.created_at OR (c.created_at = boundary.created_at AND c.call_id < boundary.call_id)) ORDER BY c.created_at DESC, c.call_id DESC LIMIT ?"))
            .bind(before).bind(task_id).bind(limit + 1).fetch_all(&mut *transaction).await.map_err(|_| failed())?
    } else {
        sqlx::query(&format!("SELECT {COLUMNS} {JOINS} WHERE c.task_id = ? ORDER BY c.created_at DESC, c.call_id DESC LIMIT ?"))
            .bind(task_id).bind(limit + 1).fetch_all(&mut *transaction).await.map_err(|_| failed())?
    };
    let has_more = rows.len() > limit as usize;
    let items = rows
        .iter()
        .take(limit as usize)
        .map(record)
        .collect::<Result<Vec<_>, _>>()?;
    let next_cursor = if has_more {
        items.last().map(|item| item.call_id.clone())
    } else {
        None
    };
    transaction.commit().await.map_err(|_| failed())?;
    Ok(ModelCallPage { items, next_cursor })
}

#[derive(Deserialize)]
pub struct CallLookup {
    pub execution_id: String,
    pub request_id: String,
}

/// 查询历史不要求执行仍 Running；取消或租约过期后仍需核对已经发生的调用。
pub async fn lookup_call(
    database: &Database,
    agent_id: &str,
    agent_version: Option<&str>,
    lookup: CallLookup,
) -> Result<ModelCallRecord, ServiceError> {
    // 只查询原请求账本；执行已取消或过期也允许原 Agent 核对，不触发供应商请求。
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    authorize_agent_history(
        &mut transaction,
        agent_id,
        agent_version,
        &lookup.execution_id,
    )
    .await?;
    let row = sqlx::query(&format!(
        "SELECT {COLUMNS} {JOINS} WHERE c.execution_id = ? AND c.agent_id = ? AND BINARY c.request_id = BINARY ?"
    ))
    .bind(&lookup.execution_id)
    .bind(agent_id)
    .bind(&lookup.request_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| failed())?
    .ok_or_else(|| ServiceError::not_found("调用不存在或不属于当前执行"))?;
    let result = record(&row)?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(result)
}

async fn authorize_agent_history(
    transaction: &mut Transaction<'_, MySql>,
    agent_id: &str,
    agent_version: Option<&str>,
    execution: &str,
) -> Result<(), ServiceError> {
    // 查询范围绑定 Agent、执行及版本，不能拿其他进程的请求 ID 探测费用。
    let version: Option<String> = sqlx::query_scalar("SELECT agent_version_id FROM execution_runs WHERE execution_id = ? AND agent_id = ? FOR SHARE")
        .bind(execution).bind(agent_id).fetch_optional(&mut **transaction).await.map_err(|_| failed())?;
    let version = version.ok_or_else(|| ServiceError::not_found("执行不存在或无权查询"))?;
    if agent_version.is_some_and(|supplied| supplied != version) {
        return Err(ServiceError::conflict("Agent 版本与执行绑定版本不同"));
    }
    Ok(())
}

fn record(row: &MySqlRow) -> Result<ModelCallRecord, ServiceError> {
    // 金额和 token 均返回文本，避免浏览器 Number 把大整数舍入；缺值仍为 null。
    let amount = |column| -> Result<Option<String>, ServiceError> {
        row.try_get::<Option<String>, _>(column)
            .map_err(|_| failed())?
            .as_deref()
            .map(read_database_amount)
            .transpose()
    };
    Ok(ModelCallRecord {
        call_id: row.try_get("call_id").map_err(|_| failed())?,
        request_id: row.try_get("request_id").map_err(|_| failed())?,
        task_id: row.try_get("task_id").map_err(|_| failed())?,
        task_version_id: row.try_get("task_version_id").map_err(|_| failed())?,
        step_id: row.try_get("step_id").map_err(|_| failed())?,
        execution_id: row.try_get("execution_id").map_err(|_| failed())?,
        agent_id: row.try_get("agent_id").map_err(|_| failed())?,
        channel_id: row.try_get("channel_id").map_err(|_| failed())?,
        model_name: row.try_get("model_name").map_err(|_| failed())?,
        status: row.try_get("status").map_err(|_| failed())?,
        input_tokens: row.try_get("input_tokens").map_err(|_| failed())?,
        output_tokens: row.try_get("output_tokens").map_err(|_| failed())?,
        estimated_cost: amount("estimated_cost")?,
        actual_cost: amount("actual_cost")?,
        usage_status: row.try_get("usage_status").map_err(|_| failed())?,
        error_code: row.try_get("error_code").map_err(|_| failed())?,
        started_at: row.try_get("started_at").map_err(|_| failed())?,
        finished_at: row.try_get("finished_at").map_err(|_| failed())?,
        selection_id: row.try_get("selection_id").map_err(|_| failed())?,
        policy_id: row.try_get("policy_id").map_err(|_| failed())?,
        selection_reason: row.try_get("selection_reason").map_err(|_| failed())?,
        privacy_check: row.try_get("privacy_check").map_err(|_| failed())?,
        budget_check: row.try_get("budget_check").map_err(|_| failed())?,
        reserved_amount: amount("reserved_amount")?,
        accounted_amount: amount("accounted_amount")?,
        reservation_status: row.try_get("reservation_status").map_err(|_| failed())?,
    })
}

fn failed() -> ServiceError {
    ServiceError::internal("无法读取模型调用账本")
}
