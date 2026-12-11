use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::{
    database::Database,
    idempotency::{self, RequestState},
    service::{ServiceError, id, pool},
};

#[derive(Serialize)]
pub struct ArtifactView {
    pub artifact_id: String,
    pub file_id: String,
    pub step_id: String,
    pub execution_id: String,
    pub sha256: String,
    pub name: Option<String>,
}

pub async fn artifacts(
    database: &Database,
    task_id: &str,
) -> Result<Vec<ArtifactView>, ServiceError> {
    // 只展示当前约定与有效提交代次的产物，被替代的旧结果不能进入本轮验收。
    let rows = sqlx::query("SELECT a.artifact_id, a.file_id, a.step_id, a.execution_id, a.sha256, a.name FROM artifacts a JOIN task_steps s ON s.step_id = a.step_id JOIN tasks t ON t.task_id = a.task_id AND t.current_version_id = s.task_version_id JOIN execution_runs e ON e.execution_id = a.execution_id WHERE a.task_id = ? AND a.status = 'submitted' AND e.status = 'Submitted' ORDER BY a.created_at, a.artifact_id")
        .bind(task_id).fetch_all(pool(database)?).await.map_err(|_| damaged())?;
    rows.into_iter()
        .map(|row| {
            Ok(ArtifactView {
                artifact_id: row.try_get("artifact_id").map_err(|_| damaged())?,
                file_id: row.try_get("file_id").map_err(|_| damaged())?,
                step_id: row.try_get("step_id").map_err(|_| damaged())?,
                execution_id: row.try_get("execution_id").map_err(|_| damaged())?,
                sha256: row.try_get("sha256").map_err(|_| damaged())?,
                name: row.try_get("name").map_err(|_| damaged())?,
            })
        })
        .collect()
}

#[derive(Serialize)]
pub struct ReviewView {
    pub review_id: String,
    pub decision: String,
    pub feedback: Option<String>,
    pub artifact_ids: Vec<String>,
}

pub async fn history(database: &Database, task_id: &str) -> Result<Vec<ReviewView>, ServiceError> {
    // 验收历史按当前任务版本读取，旧约定的结论不能用来批准新约定。
    let rows = sqlx::query("SELECT r.review_id, r.decision, r.feedback_text, r.artifact_ids_text FROM reviews r JOIN tasks t ON t.task_id = r.task_id AND t.current_version_id = r.task_version_id WHERE r.task_id = ? ORDER BY r.created_at, r.review_id")
        .bind(task_id).fetch_all(pool(database)?).await.map_err(|_| damaged())?;
    rows.into_iter()
        .map(|row| {
            let text: Option<String> = row.try_get("artifact_ids_text").map_err(|_| damaged())?;
            Ok(ReviewView {
                review_id: row.try_get("review_id").map_err(|_| damaged())?,
                decision: row.try_get("decision").map_err(|_| damaged())?,
                feedback: row.try_get("feedback_text").map_err(|_| damaged())?,
                artifact_ids: serde_json::from_str(text.as_deref().unwrap_or("[]"))
                    .map_err(|_| damaged())?,
            })
        })
        .collect()
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Approve,
    Revision,
}

impl ReviewDecision {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Revision => "revision",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct ReviewRequest {
    pub task_version_id: String,
    // 即使本轮没有文件，也能拒绝上一次返工前打开的旧验收页面。
    pub expected_review_count: i64,
    pub decision: ReviewDecision,
    pub artifact_ids: Vec<String>,
    pub feedback: String,
}

/// 审批只改变链下执行账本；链上审批和领取必须各有已确认的交易。
pub async fn review(
    database: &Database,
    task_id: &str,
    principal: &crate::auth::Principal,
    key: &str,
    request: ReviewRequest,
) -> Result<(), ServiceError> {
    // 版本、轮次和完整产物清单都要匹配，避免用户在旧页面上批准已经变化的结果。
    let reviewer = principal.user_id();
    let decision = request.decision.as_str();
    if request.feedback.len() > 8192
        || (decision == "revision" && request.feedback.trim().is_empty())
    {
        return Err(ServiceError::invalid(
            "返工需要说明原因，反馈不得超过 8192 字节",
        ));
    }
    let request_hash = idempotency::fingerprint(task_id, &request)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| damaged())?;
    crate::permissions::authorize_task(
        &mut transaction,
        principal,
        task_id,
        crate::permissions::TaskAccess::Write,
    )
    .await?;
    let row =
        sqlx::query("SELECT current_version_id, status FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(task_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| damaged())?
            .ok_or_else(|| ServiceError::not_found("任务不存在"))?;
    if let RequestState::Replayed = idempotency::inspect(
        &mut transaction,
        reviewer,
        key,
        "review_task",
        &request_hash,
    )
    .await?
    {
        return Ok(());
    }
    let status: String = row.try_get("status").map_err(|_| damaged())?;
    let version: String = row.try_get("current_version_id").map_err(|_| damaged())?;
    if !["Submitted", "UnderReview"].contains(&status.as_str())
        || version != request.task_version_id
    {
        return Err(ServiceError::conflict(
            "任务状态或约定版本已变更，请重新打开验收",
        ));
    }
    let review_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM reviews WHERE task_version_id = ?")
            .bind(&version)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| damaged())?;
    // 轮次用于识别旧验收页面，即使产物为空也不能重复批准上一轮。
    if review_count != request.expected_review_count {
        return Err(ServiceError::conflict("验收轮次已变更，请读取最新结果"));
    }
    let unfinished: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_steps WHERE task_version_id = ? AND status NOT IN ('Submitted','Completed')")
        .bind(&version).fetch_one(&mut *transaction).await.map_err(|_| damaged())?;
    if unfinished != 0 {
        return Err(ServiceError::conflict("当前仍有步骤未完成交付"));
    }
    let current: Vec<String> = sqlx::query_scalar("SELECT a.artifact_id FROM artifacts a JOIN task_steps s ON s.step_id = a.step_id JOIN execution_runs e ON e.execution_id = a.execution_id WHERE s.task_version_id = ? AND a.status = 'submitted' AND e.status = 'Submitted'")
        .bind(&version).fetch_all(&mut *transaction).await.map_err(|_| damaged())?;
    let expected: BTreeSet<_> = current.iter().collect();
    let supplied: BTreeSet<_> = request.artifact_ids.iter().collect();
    // 必须逐项确认当前全部产物，并拒绝重复编号，不能漏审或夹入旧文件。
    if expected != supplied || supplied.len() != request.artifact_ids.len() {
        return Err(ServiceError::conflict(
            "产物清单已变更，请重新查看并核对摘要",
        ));
    }
    // 同一事务中保留 Submitted → UnderReview → 决定的状态门；中途失败整笔回滚。
    let reviewing = if status == "Submitted" {
        crate::task_state::TaskStatus::Submitted
            .transition_to(crate::task_state::TaskStatus::UnderReview)
            .map_err(|_| ServiceError::conflict("任务不能进入验收"))?
    } else {
        crate::task_state::TaskStatus::UnderReview
    };
    let target = if decision == "revision" {
        crate::task_state::TaskStatus::RevisionRequested
    } else {
        crate::task_state::TaskStatus::Completed
    };
    reviewing
        .transition_to(target)
        .map_err(|_| ServiceError::conflict("验收状态迁移无效"))?;
    sqlx::query(
        "UPDATE tasks SET status = 'UnderReview', updated_at = CURRENT_TIMESTAMP WHERE task_id = ?",
    )
    .bind(task_id)
    .execute(&mut *transaction)
    .await
    .map_err(|_| damaged())?;
    let next_status = if decision == "revision" {
        let previous: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM reviews WHERE task_version_id = ? AND decision = 'revision'",
        )
        .bind(&version)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| damaged())?;
        // 返工次数达到上限后转人工争议处理，不无限重派 Agent 消耗资金。
        if previous >= 3 {
            return Err(ServiceError::conflict("已达到三次返工上限，需要争议处理"));
        }
        sqlx::query(
            "UPDATE artifacts SET status = 'superseded' WHERE task_id = ? AND status = 'submitted'",
        )
        .bind(task_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| damaged())?;
        sqlx::query("UPDATE task_steps SET status = 'Pending', assigned_agent_id = NULL, assigned_agent_version_id = NULL, updated_at = CURRENT_TIMESTAMP WHERE task_version_id = ? AND status IN ('Submitted','Completed')")
            .bind(&version).execute(&mut *transaction).await.map_err(|_| damaged())?;
        "RevisionRequested"
    } else {
        sqlx::query("UPDATE task_steps SET status = 'Completed', updated_at = CURRENT_TIMESTAMP WHERE task_version_id = ? AND status = 'Submitted'")
            .bind(&version).execute(&mut *transaction).await.map_err(|_| damaged())?;
        "Completed"
    };
    sqlx::query("INSERT INTO reviews (review_id, task_id, task_version_id, reviewer_user_id, review_type, decision, feedback_text, artifact_ids_text, status, created_at) VALUES (?, ?, ?, ?, 'task', ?, ?, ?, 'completed', CURRENT_TIMESTAMP)")
        .bind(id("review")).bind(task_id).bind(&version).bind(reviewer).bind(decision).bind(&request.feedback)
        .bind(serde_json::to_string(&request.artifact_ids).map_err(|_| damaged())?)
        .execute(&mut *transaction).await.map_err(|_| damaged())?;
    sqlx::query("UPDATE tasks SET status = ?, updated_at = CURRENT_TIMESTAMP WHERE task_id = ?")
        .bind(next_status)
        .bind(task_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| damaged())?;
    sqlx::query("INSERT INTO outbox_events (outbox_event_id, event_type, aggregate_type, aggregate_id, task_id, payload_text, status, available_at, attempt_count, created_at) VALUES (?, 'task_reviewed', 'task', ?, ?, ?, 'pending', CURRENT_TIMESTAMP, 0, CURRENT_TIMESTAMP)")
        .bind(id("outbox")).bind(task_id).bind(task_id)
        .bind(serde_json::json!({"decision":decision,"artifact_ids":request.artifact_ids}).to_string())
        .execute(&mut *transaction).await.map_err(|_| damaged())?;
    idempotency::remember(
        &mut transaction,
        reviewer,
        key,
        "review_task",
        &request_hash,
    )
    .await?;
    transaction.commit().await.map_err(|_| damaged())?;
    Ok(())
}

fn damaged() -> ServiceError {
    ServiceError::internal("验收账本读写失败")
}
