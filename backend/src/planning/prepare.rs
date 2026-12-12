//! 任务锁串行化授权、幂等和预算；锁内不做供应商网络请求。
use super::{ProposalRequest, channel, prompt, register};
use crate::{
    amount::Amount,
    auth::Principal,
    database::Database,
    idempotency::fingerprint,
    permissions::{TaskAccess, authorize_task},
    service::{ServiceError, pool},
};
use serde_json::Value;
use sqlx::Row;
use std::format;

pub(super) struct Prepared {
    pub id: String,
    pub send: Option<Send>,
}
pub(super) struct Send {
    pub channel: channel::Channel,
    pub payload: Value,
}

pub(super) async fn prepare(
    database: &Database,
    task: &str,
    principal: &Principal,
    key: &str,
    request: ProposalRequest,
) -> Result<Prepared, ServiceError> {
    // 同一任务锁内完成权限、原键检查、预算预留和输入冻结，网络请求在提交之后进行。
    let maximum = Amount::parse(&request.max_cost)?;
    if maximum.value() == 0 {
        return Err(ServiceError::invalid("请明确大于零的规划费用上限"));
    }
    let proposal = format!("proposal_{}", fingerprint(principal.user_id(), &key)?);
    let hash = fingerprint(task, &request)?;
    let mut tx = pool(database)?.begin().await.map_err(|_| failed())?;
    authorize_task(&mut tx, principal, task, TaskAccess::Write).await?;
    let previous: Option<String> =
        sqlx::query_scalar("SELECT request_hash FROM plan_proposals WHERE proposal_id = ?")
            .bind(&proposal)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| failed())?;
    // 先查原键再读新配置，重试不会因模型策略变化而生成另一份建议。
    if let Some(previous) = previous {
        if previous != hash {
            return Err(ServiceError::conflict("原规划请求键已用于其他任务或正文"));
        }
        return Ok(Prepared {
            id: proposal,
            send: None,
        });
    }
    let input = prompt::load(&mut tx, task, &request.task_version_id).await?;
    let running: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM plan_proposals p JOIN model_calls c ON c.call_id = p.call_id
        WHERE p.task_id = ? AND c.status = 'pending' AND c.finished_at IS NULL
          AND COALESCE(c.started_at,c.created_at) > DATE_SUB(CURRENT_TIMESTAMP, INTERVAL ? SECOND)"#)
        .bind(task).bind(crate::models::RECOVERY_AGE_SECONDS).fetch_one(&mut *tx).await.map_err(|_| failed())?;
    if running != 0 {
        return Err(ServiceError::conflict("已有规划请求在途，请查询原记录"));
    }
    let agent = sqlx::query(r#"SELECT v.agent_version_id FROM agents a JOIN agent_versions v ON v.agent_version_id = a.current_version_id
        WHERE a.agent_id = ? AND a.status = 'active' AND v.status = 'active' FOR SHARE"#)
        .bind(&request.planner_agent_id).fetch_optional(&mut *tx).await.map_err(|_| failed())?
        .ok_or_else(|| ServiceError::conflict("规划 Agent 未启用或没有有效版本"))?;
    let agent_version: String = agent.try_get("agent_version_id").map_err(|_| failed())?;
    let channel =
        channel::select(&mut tx, &request.planner_agent_id, input.private, maximum).await?;
    crate::budget::require_capacity(&mut tx, task, input.total, Amount::parse(&channel.cost)?)
        .await?;
    // 规划和实际执行共用渠道额度，不能因为没有 execution_id 就绕开并发门。
    crate::models::limits::require_capacity(&mut tx, &channel.channel).await?;
    let available = register::intent(&mut tx, &proposal, task, &request, &channel).await?;
    let (frozen, payload) = prompt::build(&input, &available, &channel.model)?;
    sqlx::query(r#"INSERT INTO plan_proposals (proposal_id, task_id, task_version_id, actor_id, planner_agent_id, planner_agent_version_id, request_hash, input_hash, input_text, capabilities_text, available_budget_text, call_id, status, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', CURRENT_TIMESTAMP)"#)
        .bind(&proposal).bind(task).bind(&request.task_version_id).bind(principal.user_id()).bind(&request.planner_agent_id).bind(agent_version)
        .bind(hash).bind(fingerprint(task, &frozen)?).bind(frozen).bind(serde_json::to_string(&input.capabilities).map_err(|_| failed())?)
        .bind(available).bind(&proposal).execute(&mut *tx).await.map_err(|_| ServiceError::conflict("规划请求正在提交，请按原键查询"))?;
    // 完整意图保存成功才交出发送数据，进程中断后可从数据库找到这笔预留。
    tx.commit().await.map_err(|_| failed())?;
    Ok(Prepared {
        id: proposal,
        send: Some(Send { channel, payload }),
    })
}
fn failed() -> ServiceError {
    ServiceError::internal("无法登记任务规划")
}
