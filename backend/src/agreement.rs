use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::{
    amount::{Amount, read_database_amount},
    database::Database,
    idempotency::{self, RequestState},
    service::{ServiceError, id, pool},
};

#[derive(Serialize, Deserialize)]
pub struct NewVersionRequest {
    pub expected_task_version_id: String,
    pub goal: String,
    pub budget_total: String,
    pub settlement_asset: Option<String>,
    pub input_file_ids: Vec<String>,
    pub output_requirements: serde_json::Value,
    pub privacy_policy: Option<String>,
}

#[derive(Serialize)]
pub struct AgreementView {
    pub task_version_id: String,
    pub version_no: String,
    pub goal: String,
    pub budget_total: String,
    pub settlement_asset: Option<String>,
    pub input_file_ids: Vec<String>,
    pub output_requirements: serde_json::Value,
    pub privacy_policy: Option<String>,
    pub plan_hash: Option<String>,
    pub terms_hash: Option<String>,
    pub status: String,
}

pub async fn current(database: &Database, task_id: &str) -> Result<AgreementView, ServiceError> {
    // 通过任务的当前版本指针读取约定，历史版本继续保留供核对。
    let row = sqlx::query("SELECT v.*, CAST(v.budget_total AS CHAR) AS budget_text FROM task_versions v JOIN tasks t ON t.current_version_id = v.task_version_id WHERE t.task_id = ?")
        .bind(task_id).fetch_optional(pool(database)?).await.map_err(|_| failed())?
        .ok_or_else(|| ServiceError::not_found("任务约定不存在"))?;
    let input_text: Option<String> = row.try_get("input_file_ids_text").map_err(|_| failed())?;
    let output_text: Option<String> = row
        .try_get("output_requirements_text")
        .map_err(|_| failed())?;
    let budget_text: String = row.try_get("budget_text").map_err(|_| failed())?;
    Ok(AgreementView {
        task_version_id: row.try_get("task_version_id").map_err(|_| failed())?,
        version_no: row.try_get("version_no").map_err(|_| failed())?,
        goal: row.try_get("goal_text").map_err(|_| failed())?,
        budget_total: read_database_amount(&budget_text)?,
        settlement_asset: row.try_get("settlement_asset").map_err(|_| failed())?,
        input_file_ids: serde_json::from_str(input_text.as_deref().unwrap_or("[]"))
            .map_err(|_| failed())?,
        output_requirements: serde_json::from_str(output_text.as_deref().unwrap_or("null"))
            .map_err(|_| failed())?,
        privacy_policy: row.try_get("privacy_policy_text").map_err(|_| failed())?,
        plan_hash: row.try_get("plan_hash").map_err(|_| failed())?,
        terms_hash: row.try_get("terms_hash").map_err(|_| failed())?,
        status: row.try_get("status").map_err(|_| failed())?,
    })
}

/// 修改未资助约定时新建版本。历史计划、报价和摘要保留，绝不覆写已发布版本。
pub async fn create_version(
    database: &Database,
    task_id: &str,
    principal: &crate::auth::Principal,
    key: &str,
    request: NewVersionRequest,
) -> Result<(), ServiceError> {
    // 改约定生成新版本；先锁任务检查权限与资金关联，再调整未使用报价。
    let actor = principal.user_id();
    let new_budget = Amount::parse(&request.budget_total)?;
    if request.goal.trim().is_empty()
        || request.goal.len() > 65536
        || request.input_file_ids.len() > 128
    {
        return Err(ServiceError::invalid("任务目标或输入文件数量无效"));
    }
    let request_hash = idempotency::fingerprint(task_id, &request)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    crate::permissions::authorize_task(
        &mut transaction,
        principal,
        task_id,
        crate::permissions::TaskAccess::Write,
    )
    .await?;
    let task =
        sqlx::query("SELECT current_version_id, status FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(task_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| failed())?
            .ok_or_else(|| ServiceError::not_found("任务不存在"))?;
    if let RequestState::Replayed = idempotency::inspect(
        &mut transaction,
        actor,
        key,
        "create_task_version",
        &request_hash,
    )
    .await?
    {
        return Ok(());
    }
    let previous_version: String = task.try_get("current_version_id").map_err(|_| failed())?;
    let status: String = task.try_get("status").map_err(|_| failed())?;
    if previous_version != request.expected_task_version_id
        || !["Draft", "Published"].contains(&status.as_str())
    {
        return Err(ServiceError::conflict("只能为当前未资助任务新建约定版本"));
    }
    let settlement_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM settlement_transactions WHERE task_id = ?")
            .bind(task_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    // 即使交易尚未确认，也可能已经上链；先核对资金事实，不能换版本绕过。
    if settlement_count != 0 {
        return Err(ServiceError::conflict(
            "存在资金交易记录，需要先核对链上状态，不能直接改约定",
        ));
    }
    let bindings: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM task_chain_bindings WHERE task_id = ?")
            .bind(task_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    // 已冻结的资金关联属于原约定，改版本不能让平台丢掉这笔托管。
    if bindings != 0 {
        return Err(ServiceError::conflict(
            "资金条款已冻结，不能通过换约定版本遗失原托管关联",
        ));
    }
    let previous_number: String =
        sqlx::query_scalar("SELECT version_no FROM task_versions WHERE task_version_id = ?")
            .bind(&previous_version)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    let next_number = previous_number
        .parse::<u64>()
        .ok()
        .and_then(|number| number.checked_add(1))
        .ok_or_else(|| ServiceError::conflict("任务版本号无法继续递增"))?;
    // 换版本只撤回尚未使用的旧报价，不撤回在途/未知模型费用或已发生的支出。
    // 若新预算覆盖不了剩余占用，整个事务回滚，旧报价仍保持原样。
    sqlx::query("UPDATE budget_reservations SET status = 'released', released_at = CURRENT_TIMESTAMP WHERE task_version_id = ? AND reason_code = 'agent_quote' AND status = 'reserved'")
        .bind(&previous_version).execute(&mut *transaction).await.map_err(|_| failed())?;
    crate::budget::require_capacity(&mut transaction, task_id, new_budget, Amount::parse("0")?)
        .await?;
    let new_version = id("taskver");
    sqlx::query("INSERT INTO task_versions (task_version_id, task_id, version_no, goal_text, input_file_ids_text, output_requirements_text, budget_total, settlement_asset, privacy_policy_text, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'draft', CURRENT_TIMESTAMP)")
        .bind(&new_version).bind(task_id).bind(next_number.to_string()).bind(&request.goal)
        .bind(serde_json::to_string(&request.input_file_ids).map_err(|_| failed())?)
        .bind(serde_json::to_string(&request.output_requirements).map_err(|_| failed())?)
        .bind(&request.budget_total).bind(&request.settlement_asset).bind(&request.privacy_policy)
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    sqlx::query("UPDATE task_versions SET status = 'superseded' WHERE task_version_id = ?")
        .bind(&previous_version)
        .execute(&mut *transaction)
        .await
        .map_err(|_| failed())?;
    sqlx::query("UPDATE tasks SET current_version_id = ?, status = 'Draft', budget_total = ?, settlement_asset = ?, privacy_policy_text = ?, updated_at = CURRENT_TIMESTAMP WHERE task_id = ?")
        .bind(&new_version).bind(&request.budget_total).bind(&request.settlement_asset).bind(&request.privacy_policy)
        .bind(task_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    sqlx::query("INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, task_id, details_text, created_at) VALUES (?, ?, 'user', 'task_version_created', 'task', ?, ?, ?, CURRENT_TIMESTAMP)")
        .bind(id("audit")).bind(actor).bind(task_id).bind(task_id)
        .bind(serde_json::json!({"previous":previous_version,"current":new_version}).to_string())
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    idempotency::remember(
        &mut transaction,
        actor,
        key,
        "create_task_version",
        &request_hash,
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

fn failed() -> ServiceError {
    ServiceError::internal("任务约定读写失败")
}
