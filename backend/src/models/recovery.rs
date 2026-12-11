//! 把过期的在途调用收尾为待核对；不重发请求、不猜测费用，也不释放可能已扣费的预算。
use serde::Serialize;
use serde_json::json;
use sqlx::Row;

use crate::{
    database::Database,
    service::{ServiceError, id, pool},
};

/// 大于正常 DNS 和 HTTP 超时之和；使用数据库时间，避免多机器时钟差异。
pub(crate) const RECOVERY_AGE_SECONDS: u64 = 300;
pub(super) const BATCH_LIMIT: usize = 64;

#[derive(Default, Serialize)]
pub struct RecoveryReport {
    /// 本批实际检查的候选数；并发扫描器可能已经提前结束其中部分记录。
    pub inspected: usize,
    /// 本命令真正提交 unknown 与审计的数量。
    pub recovered: usize,
    /// 已结束调用但原预算异常的数量；原预算未被改写。
    pub requires_review: usize,
}

/// 异常预算必须显式报告；不能用“没有预算记录”来推断没有支出。
enum RecoveryOutcome {
    Unchanged,
    Recovered { budget: BudgetOutcome },
}
enum BudgetOutcome {
    PreservedUnknown,
    RequiresReview,
}

/// API 重启不会清空其他实例的在途请求；只有超过五分钟的记录进入有界扫描。
pub async fn recover_expired_calls(database: &Database) -> Result<RecoveryReport, ServiceError> {
    // 每次只处理有界候选；发现超时先结束原意图，绝不补发模型请求。
    let connection = pool(database)?;
    let calls: Vec<String> = sqlx::query_scalar("SELECT call_id FROM model_calls WHERE status = 'pending' AND actual_cost IS NULL AND finished_at IS NULL AND COALESCE(started_at, created_at) <= DATE_SUB(CURRENT_TIMESTAMP, INTERVAL ? SECOND) ORDER BY started_at, call_id LIMIT ?")
        .bind(RECOVERY_AGE_SECONDS).bind(BATCH_LIMIT as u32).fetch_all(connection).await.map_err(|_| failed())?;
    let mut report = RecoveryReport::default();
    for call_id in calls {
        report.inspected += 1;
        match recover_one(database, &call_id).await? {
            RecoveryOutcome::Unchanged => {}
            RecoveryOutcome::Recovered { budget } => {
                report.recovered += 1;
                if let BudgetOutcome::RequiresReview = budget {
                    report.requires_review += 1;
                }
            }
        }
    }
    Ok(report)
}

async fn recover_one(database: &Database, call_id: &str) -> Result<RecoveryOutcome, ServiceError> {
    // 拿到任务锁后重查调用，其他收尾或人工核费已经完成时保持原事实。
    let connection = pool(database)?;
    let Some(task_id): Option<String> =
        sqlx::query_scalar("SELECT task_id FROM model_calls WHERE call_id = ?")
            .bind(call_id)
            .fetch_optional(connection)
            .await
            .map_err(|_| failed())?
    else {
        return Ok(RecoveryOutcome::Unchanged);
    };
    let mut transaction = connection.begin().await.map_err(|_| failed())?;
    // 与新增预算、人工核对一致：任务 -> 调用 -> 预算。网络请求不持有这些锁。
    let task: Option<String> =
        sqlx::query_scalar("SELECT task_id FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(&task_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    let Some(call) = sqlx::query("SELECT task_id, step_id, execution_id, status, actual_cost IS NULL AS unpriced, finished_at IS NULL AS unfinished, COALESCE(started_at, created_at) <= DATE_SUB(CURRENT_TIMESTAMP, INTERVAL ? SECOND) AS expired FROM model_calls WHERE call_id = ? FOR UPDATE")
        .bind(RECOVERY_AGE_SECONDS).bind(call_id).fetch_optional(&mut *transaction).await.map_err(|_| failed())? else {
        return Ok(RecoveryOutcome::Unchanged);
    };
    let status: String = call.try_get("status").map_err(|_| failed())?;
    let unpriced: bool = call.try_get("unpriced").map_err(|_| failed())?;
    let unfinished: bool = call.try_get("unfinished").map_err(|_| failed())?;
    let expired: bool = call.try_get("expired").map_err(|_| failed())?;
    // 扫描候选可能已由其他实例收尾，锁内条件不再成立时跳过，不能二次结束。
    if status != "pending" || !unpriced || !unfinished || !expired {
        return Ok(RecoveryOutcome::Unchanged);
    }
    if call.try_get::<String, _>("task_id").map_err(|_| failed())? != task_id {
        return Err(ServiceError::conflict("模型调用所属任务已变化，恢复停止"));
    }
    let reservation = sqlx::query("SELECT task_id, step_id, execution_id, currency_code, reason_code, status FROM budget_reservations WHERE reservation_id = ? FOR UPDATE")
        .bind(call_id).fetch_optional(&mut *transaction).await.map_err(|_| failed())?;
    let mut consistent = task.is_some();
    if let Some(ref budget) = reservation {
        for field in ["task_id", "step_id", "execution_id"] {
            consistent &= call
                .try_get::<Option<String>, _>(field)
                .map_err(|_| failed())?
                == budget
                    .try_get::<Option<String>, _>(field)
                    .map_err(|_| failed())?;
        }
        let currency: String = budget.try_get("currency_code").map_err(|_| failed())?;
        let reason: String = budget.try_get("reason_code").map_err(|_| failed())?;
        let state: String = budget.try_get("status").map_err(|_| failed())?;
        consistent &= currency == "platform_units"
            && reason == "model_call"
            && ["reserved", "unknown"].contains(&state.as_str());
    } else {
        consistent = false;
    }
    if consistent {
        // 额度原值保留；人工证据核对后才能改成 spent 或 released。
        sqlx::query("UPDATE budget_reservations SET status = 'unknown' WHERE reservation_id = ?")
            .bind(call_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    }
    // 即便历史预算缺失/归属错误，也不能永远堵住队首；只结束调用，原预算保持原样并报警。
    let code = if consistent {
        "model_call_expired"
    } else {
        "model_recovery_budget_review"
    };
    sqlx::query("UPDATE model_calls SET status = 'unknown', usage_status = 'unknown', error_code = ?, finished_at = CURRENT_TIMESTAMP WHERE call_id = ?")
        .bind(code).bind(call_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    let details = json!({"age_limit_seconds":RECOVERY_AGE_SECONDS,"budget_requires_review":!consistent,"automatic_resend":false,"automatic_release":false});
    sqlx::query("INSERT INTO audit_events (audit_event_id, actor_type, action_code, resource_type, resource_id, task_id, details_text, created_at) VALUES (?, 'system', 'model_call_recovered_unknown', 'model_call', ?, ?, ?, CURRENT_TIMESTAMP)")
        .bind(id("audit")).bind(call_id).bind(&task_id).bind(details.to_string()).execute(&mut *transaction).await.map_err(|_| failed())?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(RecoveryOutcome::Recovered {
        budget: if consistent {
            BudgetOutcome::PreservedUnknown
        } else {
            BudgetOutcome::RequiresReview
        },
    })
}

fn failed() -> ServiceError {
    ServiceError::internal("模型遗留调用恢复失败，保留原记录等待重试")
}
