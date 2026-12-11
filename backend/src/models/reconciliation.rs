//! 管理员按账单证据最终核对费用；整个改账与幂等、审计共用事务。
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;

use crate::{
    amount::{Amount, read_database_amount},
    auth::Principal,
    database::Database,
    idempotency::{self, RequestState},
    service::{ServiceError, id, pool},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReconcileRequest {
    /// 已按计价依据换算的平台最小单位整数；零也必须显式提交证据。
    pub actual_cost: String,
    pub evidence_sha256: String,
    pub pricing_sha256: String,
}

#[derive(Serialize)]
pub struct ReconciliationRecord {
    pub reconciliation_id: String,
    pub call_id: String,
    pub task_id: String,
    pub original_reserved_amount: String,
    pub actual_cost: String,
    pub currency_code: String,
    pub evidence_sha256: String,
    pub pricing_sha256: String,
    pub actor_id: String,
    pub created_at: String,
}

/// 人工核对不代表供应商自动对账；不可改写模型成功/未知结果或触发链上付款。
pub async fn reconcile(
    database: &Database,
    principal: &Principal,
    call_id: &str,
    key: &str,
    request: ReconcileRequest,
) -> Result<(), ServiceError> {
    // 管理员提交账单与计价证据，核费只改费用事实，不重写模型结果或代替链上付款。
    require_admin(principal)?;
    let actual = Amount::parse(&request.actual_cost)?;
    if !valid_digest(&request.evidence_sha256) || !valid_digest(&request.pricing_sha256) {
        return Err(ServiceError::invalid(
            "账单和计价依据必须提供 64 位小写 SHA-256 摘要",
        ));
    }
    let request_hash = idempotency::fingerprint(call_id, &request)?;
    let connection = pool(database)?;
    let task_id: String = sqlx::query_scalar("SELECT task_id FROM model_calls WHERE call_id = ?")
        .bind(call_id)
        .fetch_optional(connection)
        .await
        .map_err(|_| failed())?
        .ok_or_else(|| ServiceError::not_found("模型调用不存在"))?;
    let mut transaction = connection.begin().await.map_err(|_| failed())?;
    // 与模型预留共用任务锁；先锁任务，再锁调用和预算，避免同时放款/新增预留。
    let task: Option<String> =
        sqlx::query_scalar("SELECT task_id FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(&task_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    if task.is_none() {
        return Err(ServiceError::conflict("模型调用缺少所属任务"));
    }
    if let RequestState::Replayed = idempotency::inspect(
        &mut transaction,
        principal.user_id(),
        key,
        "reconcile_model_cost",
        &request_hash,
    )
    .await?
    {
        return Ok(());
    }
    let call = sqlx::query("SELECT status, usage_status, finished_at IS NOT NULL AS finished, actual_cost IS NULL AS unpriced, step_id, execution_id FROM model_calls WHERE call_id = ? AND task_id = ? FOR UPDATE")
        .bind(call_id).bind(&task_id).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
    let status: String = call.try_get("status").map_err(|_| failed())?;
    let usage: String = call.try_get("usage_status").map_err(|_| failed())?;
    let finished: bool = call.try_get("finished").map_err(|_| failed())?;
    let unpriced: bool = call.try_get("unpriced").map_err(|_| failed())?;
    // 仍在途或已核价的调用不能改账，避免供应商回包与人工核费互相覆盖。
    if !finished
        || !unpriced
        || !((status == "completed" && usage == "pending_reconciliation")
            || (status == "unknown" && usage == "unknown"))
    {
        return Err(ServiceError::conflict(
            "只允许最终核对已结束且费用未确认的调用",
        ));
    }
    let reservation = sqlx::query("SELECT CAST(amount AS CHAR) AS amount_text, currency_code, status, step_id, execution_id FROM budget_reservations WHERE reservation_id = ? AND task_id = ? AND reason_code = 'model_call' FOR UPDATE")
        .bind(call_id).bind(&task_id).fetch_optional(&mut *transaction).await.map_err(|_| failed())?
        .ok_or_else(|| ServiceError::conflict("调用缺少对应模型预算，不能核对"))?;
    let budget_status: String = reservation.try_get("status").map_err(|_| failed())?;
    let currency: String = reservation.try_get("currency_code").map_err(|_| failed())?;
    if !["reserved", "unknown"].contains(&budget_status.as_str()) || currency != "platform_units" {
        return Err(ServiceError::conflict("模型预算状态或计价单位不允许核对"));
    }
    // 没有外键时业务层显式核对调用与预留关联，不能释放同任务里的另一笔钱。
    for field in ["step_id", "execution_id"] {
        if call
            .try_get::<Option<String>, _>(field)
            .map_err(|_| failed())?
            != reservation
                .try_get::<Option<String>, _>(field)
                .map_err(|_| failed())?
        {
            return Err(ServiceError::conflict("调用与预算归属不一致，须先人工核查"));
        }
    }
    let original = read_database_amount(
        &reservation
            .try_get::<String, _>("amount_text")
            .map_err(|_| failed())?,
    )?;
    let reconciliation_id = id("reconciliation");
    sqlx::query("INSERT INTO model_cost_reconciliations (reconciliation_id, call_id, task_id, original_reserved_amount, actual_cost, currency_code, evidence_sha256, pricing_sha256, actor_id, request_hash, created_at) VALUES (?, ?, ?, ?, ?, 'platform_units', ?, ?, ?, ?, CURRENT_TIMESTAMP)")
        .bind(&reconciliation_id).bind(call_id).bind(&task_id).bind(&original).bind(&request.actual_cost)
        .bind(&request.evidence_sha256).bind(&request.pricing_sha256).bind(principal.user_id()).bind(&request_hash)
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    sqlx::query(
        "UPDATE model_calls SET actual_cost = ?, usage_status = 'reconciled' WHERE call_id = ?",
    )
    .bind(&request.actual_cost)
    .bind(call_id)
    .execute(&mut *transaction)
    .await
    .map_err(|_| failed())?;
    // 实际费用替换当前预算占用；原上限在核对表保留。零费用仅释放本笔模型预算。
    let budget_status = if actual.value() == 0 {
        "released"
    } else {
        "spent"
    };
    sqlx::query("UPDATE budget_reservations SET amount = ?, status = ?, released_at = CASE WHEN ? = 'released' THEN CURRENT_TIMESTAMP ELSE NULL END WHERE reservation_id = ?")
        .bind(&request.actual_cost).bind(budget_status).bind(budget_status).bind(call_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    // 超出上限也保存事实，不能把供应商账单截断到预留额；已有 SUM(amount) 门会阻止新支出。
    let budget_exceeded: bool = sqlx::query_scalar("SELECT (SELECT COALESCE(SUM(amount),0) FROM budget_reservations WHERE task_id = t.task_id AND status IN ('reserved','spent','unknown')) > t.budget_total FROM tasks t WHERE task_id = ?")
        .bind(&task_id).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
    let details = json!({"reconciliation_id":reconciliation_id,"original_reserved_amount":original,"actual_cost":request.actual_cost,"currency_code":currency,"evidence_sha256":request.evidence_sha256,"pricing_sha256":request.pricing_sha256,"budget_exceeded":budget_exceeded});
    sqlx::query("INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, task_id, details_text, created_at) VALUES (?, ?, 'administrator', 'model_cost_reconciled', 'model_call', ?, ?, ?, CURRENT_TIMESTAMP)")
        .bind(id("audit")).bind(principal.user_id()).bind(call_id).bind(&task_id).bind(details.to_string())
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    idempotency::remember(
        &mut transaction,
        principal.user_id(),
        key,
        "reconcile_model_cost",
        &request_hash,
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

pub async fn get_reconciliation(
    database: &Database,
    principal: &Principal,
    call_id: &str,
) -> Result<ReconciliationRecord, ServiceError> {
    // 核费证据仅供管理员读取，不能通过普通 Agent 历史接口暴露。
    require_admin(principal)?;
    let row = sqlx::query("SELECT reconciliation_id, call_id, task_id, CAST(original_reserved_amount AS CHAR) AS original_amount, CAST(actual_cost AS CHAR) AS actual_amount, currency_code, evidence_sha256, pricing_sha256, actor_id, DATE_FORMAT(created_at, '%Y-%m-%dT%H:%i:%sZ') AS created_text FROM model_cost_reconciliations WHERE call_id = ?")
        .bind(call_id).fetch_optional(pool(database)?).await.map_err(|_| failed())?
        .ok_or_else(|| ServiceError::not_found("该调用没有最终费用核对记录"))?;
    Ok(ReconciliationRecord {
        reconciliation_id: row.try_get("reconciliation_id").map_err(|_| failed())?,
        call_id: row.try_get("call_id").map_err(|_| failed())?,
        task_id: row.try_get("task_id").map_err(|_| failed())?,
        original_reserved_amount: read_database_amount(
            &row.try_get::<String, _>("original_amount")
                .map_err(|_| failed())?,
        )?,
        actual_cost: read_database_amount(
            &row.try_get::<String, _>("actual_amount")
                .map_err(|_| failed())?,
        )?,
        currency_code: row.try_get("currency_code").map_err(|_| failed())?,
        evidence_sha256: row.try_get("evidence_sha256").map_err(|_| failed())?,
        pricing_sha256: row.try_get("pricing_sha256").map_err(|_| failed())?,
        actor_id: row.try_get("actor_id").map_err(|_| failed())?,
        created_at: row.try_get("created_text").map_err(|_| failed())?,
    })
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn require_admin(principal: &Principal) -> Result<(), ServiceError> {
    if principal.is_administrator() {
        Ok(())
    } else {
        Err(ServiceError::forbidden("只有平台管理员可以核对供应商费用"))
    }
}

fn failed() -> ServiceError {
    ServiceError::internal("无法读取或提交模型费用核对")
}
