//! 草稿规划单独授权和落账；模型只提供建议，用户确认后才保存正式步骤。
use serde::{Deserialize, Serialize};

use crate::{auth::Principal, database::Database, scheduler::PlanRequest, service::ServiceError};
mod channel;
mod finish;
mod prepare;
mod prompt;
mod read;
mod register;
mod validate;
pub use read::list;
#[cfg(test)]
mod tests;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalRequest {
    pub task_version_id: String,
    pub planner_agent_id: String,
    /// 用户明确授权的单次平台额度上限，不是链上扣款。
    pub max_cost: String,
}

#[derive(Serialize)]
pub struct ProposalView {
    pub proposal_id: String,
    pub task_version_id: String,
    pub planner_agent_id: String,
    pub call_id: String,
    pub status: String,
    pub usage_status: String,
    pub error_code: Option<String>,
    pub available_budget: String,
    pub stale: bool,
    pub plan: Option<PlanRequest>,
}

/// 原键重放只读取原提案。首次请求先提交意图，再发一次外部请求，失败也返回可查记录。
pub async fn generate(
    database: &Database,
    task: &str,
    principal: &Principal,
    key: &str,
    request: ProposalRequest,
) -> Result<ProposalView, ServiceError> {
    // prepare 先提交费用与提案；只有首次请求带发送数据，原键重试只读取原结果。
    let prepared = prepare::prepare(database, task, principal, key, request).await?;
    if let Some(send) = prepared.send
        && let Ok(value) = crate::models::transport::send(
            crate::service::pool(database)?,
            &prepared.id,
            send.channel.url,
            send.channel.secret,
            send.payload,
        )
        .await
    {
        finish::finish(database, &prepared.id, value).await?;
    }
    read::one(database, task, principal, &prepared.id).await
}
