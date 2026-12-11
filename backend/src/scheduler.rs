use std::{
    collections::{BTreeMap, BTreeSet},
    format,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::{
    amount::{Amount, read_database_amount},
    database::Database,
    service::{ServiceError, id, pool},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
    pub task_version_id: String,
    pub steps: Vec<PlanStep>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanStep {
    pub step_key: String,
    pub title: String,
    pub description: String,
    pub capability_key: String,
    pub budget_limit: String,
    pub depends_on: Vec<String>,
}

/// 先校验完整图，之后才开始写数据库，避免发现环时已经保存一半计划。
pub(crate) fn validate_plan(plan: &PlanRequest) -> Result<Amount, ServiceError> {
    if plan.steps.is_empty() || plan.steps.len() > 128 {
        return Err(ServiceError::invalid("计划须包含 1 到 128 个步骤"));
    }
    let mut graph = BTreeMap::new();
    let mut total = Amount::parse("0")?;
    for step in &plan.steps {
        if step.step_key.is_empty()
            || step.step_key.len() > 128
            || step.title.trim().is_empty()
            || step.title.len() > 500
            || step.description.len() > 8192
            || step.capability_key.trim().is_empty()
            || step.capability_key.len() > 128
        {
            return Err(ServiceError::invalid("步骤标识、名称和能力不能为空或超长"));
        }
        if graph
            .insert(step.step_key.as_str(), &step.depends_on)
            .is_some()
        {
            return Err(ServiceError::invalid("步骤标识不能重复"));
        }
        let dependencies: BTreeSet<_> = step.depends_on.iter().collect();
        if dependencies.len() != step.depends_on.len() {
            return Err(ServiceError::invalid("步骤依赖不能重复"));
        }
        total = total.checked_add(Amount::parse(&step.budget_limit)?)?;
    }
    // 逐轮加入依赖已满足的步骤；一轮没有进展就说明图中存在环。
    let mut finished = BTreeSet::new();
    loop {
        let before = finished.len();
        for (key, dependencies) in &graph {
            if dependencies
                .iter()
                .any(|dependency| !graph.contains_key(dependency.as_str()))
            {
                return Err(ServiceError::invalid("步骤引用了不存在的依赖"));
            }
            if dependencies
                .iter()
                .all(|dependency| finished.contains(dependency.as_str()))
            {
                finished.insert(*key);
            }
        }
        if finished.len() == graph.len() {
            return Ok(total);
        }
        // 还有未完成节点却找不到任何新就绪节点，说明相互等待成环，整份计划拒绝保存。
        if finished.len() == before {
            return Err(ServiceError::invalid("步骤图存在循环依赖"));
        }
    }
}

pub async fn save_plan(
    database: &Database,
    task_id: &str,
    principal: &crate::auth::Principal,
    plan: PlanRequest,
) -> Result<(), ServiceError> {
    // 先校验完整依赖图并计算摘要，再在任务事务中保存步骤和预留报价。
    let planned_total = validate_plan(&plan)?;
    let canonical =
        serde_json::to_vec(&plan).map_err(|_| ServiceError::invalid("计划内容无法编码"))?;
    let plan_hash = format!(
        "sha256:{}",
        Sha256::digest(canonical)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let mut transaction = pool(database)?
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始计划事务"))?;
    crate::permissions::authorize_task(
        &mut transaction,
        principal,
        task_id,
        crate::permissions::TaskAccess::Write,
    )
    .await?;
    let task = sqlx::query("SELECT status, current_version_id, CAST(budget_total AS CHAR) AS budget_text FROM tasks WHERE task_id = ? FOR UPDATE")
        .bind(task_id).fetch_optional(&mut *transaction).await.map_err(|_| ServiceError::internal("无法锁定任务计划"))?
        .ok_or_else(|| ServiceError::not_found("任务不存在"))?;
    let status: String = task
        .try_get("status")
        .map_err(|_| ServiceError::internal("任务状态损坏"))?;
    if status != "Draft" {
        return Err(ServiceError::conflict("已发布的任务计划不能直接修改"));
    }
    let version_id: String = task
        .try_get("current_version_id")
        .map_err(|_| ServiceError::internal("任务版本缺失"))?;
    if plan.task_version_id != version_id {
        return Err(ServiceError::conflict("计划引用了旧的任务约定"));
    }
    let existing: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM task_steps WHERE task_version_id = ?")
            .bind(&version_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| ServiceError::internal("无法检查已有计划"))?;
    if existing != 0 {
        let previous: Option<String> =
            sqlx::query_scalar("SELECT plan_hash FROM task_versions WHERE task_version_id = ?")
                .bind(&version_id)
                .fetch_one(&mut *transaction)
                .await
                .map_err(|_| ServiceError::internal("无法核对已有计划摘要"))?;
        if previous.as_deref() == Some(plan_hash.as_str()) {
            // 本计划的报价已经存在；重试只确认原结果，不能再占一次相同额度。
            return Ok(());
        }
        return Err(ServiceError::conflict(
            "当前版本已经有不同计划，请创建新约定版本",
        ));
    }
    let budget: String = task
        .try_get("budget_text")
        .map_err(|_| ServiceError::internal("任务预算损坏"))?;
    // 首次保存才新增报价；此前其他版本或模型请求留下的费用同样占用任务额度。
    crate::budget::require_capacity(
        &mut transaction,
        task_id,
        Amount::parse(&read_database_amount(&budget)?)?,
        planned_total,
    )
    .await?;
    let ids: BTreeMap<_, _> = plan
        .steps
        .iter()
        .map(|step| (step.step_key.as_str(), id("step")))
        .collect();
    for (position, step) in plan.steps.iter().enumerate() {
        let step_id = &ids[step.step_key.as_str()];
        sqlx::query("INSERT INTO task_steps (step_id, task_id, task_version_id, step_key, title, description, capability_key, status, sequence_no, budget_limit, created_at, updated_at, version_no) VALUES (?, ?, ?, ?, ?, ?, ?, 'Pending', ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
            .bind(step_id).bind(task_id).bind(&version_id).bind(&step.step_key).bind(&step.title).bind(&step.description)
            .bind(&step.capability_key).bind(position as i32).bind(&step.budget_limit).execute(&mut *transaction).await
            .map_err(|_| ServiceError::internal("无法保存计划步骤"))?;
        // Agent 报价先占预算，模型调用只可使用剩余额度，避免两本费用都花完整个总预算。
        sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, step_id, amount, currency_code, status, reason_code, created_at) VALUES (?, ?, ?, ?, ?, 'platform_units', 'reserved', 'agent_quote', CURRENT_TIMESTAMP)")
            .bind(id("reservation")).bind(task_id).bind(&version_id).bind(step_id).bind(&step.budget_limit)
            .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法预留 Agent 报价"))?;
        for dependency in &step.depends_on {
            sqlx::query("INSERT INTO task_step_dependencies (dependency_id, task_id, task_version_id, step_id, depends_on_step_id, dependency_type, status, created_at) VALUES (?, ?, ?, ?, ?, 'artifact_ready', 'active', CURRENT_TIMESTAMP)")
                .bind(id("dependency")).bind(task_id).bind(&version_id).bind(step_id).bind(&ids[dependency.as_str()])
                .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法保存步骤依赖"))?;
        }
    }
    sqlx::query(
        "UPDATE task_versions SET plan_hash = ? WHERE task_version_id = ? AND status = 'draft'",
    )
    .bind(plan_hash)
    .bind(&version_id)
    .execute(&mut *transaction)
    .await
    .map_err(|_| ServiceError::internal("无法保存计划摘要"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交计划事务"))?;
    Ok(())
}

#[derive(Serialize)]
pub struct StepView {
    pub step_id: String,
    pub step_key: String,
    pub title: String,
    pub status: String,
    pub capability_key: String,
    pub assigned_agent_id: Option<String>,
    pub depends_on: Vec<String>,
}

pub async fn steps(database: &Database, task_id: &str) -> Result<Vec<StepView>, ServiceError> {
    // 只返回当前约定版本的步骤，避免把历史计划混入工作台。
    let pool = pool(database)?;
    let rows = sqlx::query("SELECT s.step_id, s.step_key, s.title, s.status, s.capability_key, s.assigned_agent_id FROM task_steps s JOIN tasks t ON t.current_version_id = s.task_version_id WHERE s.task_id = ? ORDER BY s.sequence_no")
        .bind(task_id).fetch_all(pool).await.map_err(|_| ServiceError::internal("无法读取步骤图"))?;
    let mut views = Vec::new();
    for row in rows {
        let step_id: String = row
            .try_get("step_id")
            .map_err(|_| ServiceError::internal("步骤记录损坏"))?;
        let depends_on = sqlx::query_scalar("SELECT depends_on_step_id FROM task_step_dependencies WHERE step_id = ? AND status = 'active'")
            .bind(&step_id).fetch_all(pool).await.map_err(|_| ServiceError::internal("无法读取依赖"))?;
        views.push(StepView {
            step_id,
            depends_on,
            step_key: row
                .try_get("step_key")
                .map_err(|_| ServiceError::internal("步骤记录损坏"))?,
            title: row
                .try_get("title")
                .map_err(|_| ServiceError::internal("步骤记录损坏"))?,
            status: row
                .try_get("status")
                .map_err(|_| ServiceError::internal("步骤记录损坏"))?,
            capability_key: row
                .try_get("capability_key")
                .map_err(|_| ServiceError::internal("步骤记录损坏"))?,
            assigned_agent_id: row
                .try_get("assigned_agent_id")
                .map_err(|_| ServiceError::internal("步骤记录损坏"))?,
        });
    }
    Ok(views)
}

pub enum DispatchOutcome {
    Dispatched { execution_id: String },
    NoReadyStep,
    NoCapableAgent,
}

pub async fn dispatch_one(database: &Database) -> Result<DispatchOutcome, ServiceError> {
    // 调度必须同时满足链上执行许可、依赖就绪、冻结版本能力和并发额度。
    let pool = pool(database)?;
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始调度事务"))?;
    // 先锁任务，所有预算与步骤变更都遵循相同锁顺序。未有链上资助确认的任务不会被派发。
    let task = sqlx::query("SELECT t.task_id, t.current_version_id FROM tasks t WHERE t.status IN ('Funded', 'Assigned', 'Running', 'RevisionRequested') AND EXISTS (SELECT 1 FROM chain_projections p WHERE p.task_version_id = t.current_version_id AND p.execution_allowed = 1 AND p.verified_at >= DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 60 SECOND) AND p.execution_deadline > UNIX_TIMESTAMP(CURRENT_TIMESTAMP)) AND NOT EXISTS (SELECT 1 FROM task_dispatch_state d WHERE d.task_id = t.task_id AND d.next_check_at > CURRENT_TIMESTAMP) AND EXISTS (SELECT 1 FROM task_steps s WHERE s.task_id = t.task_id AND s.task_version_id = t.current_version_id AND s.status = 'Pending') ORDER BY COALESCE((SELECT d.updated_at FROM task_dispatch_state d WHERE d.task_id = t.task_id), t.created_at), t.task_id LIMIT 1 FOR UPDATE")
        .fetch_optional(&mut *transaction).await.map_err(|_| ServiceError::internal("无法领取调度任务"))?;
    let Some(task) = task else {
        return Ok(DispatchOutcome::NoReadyStep);
    };
    let task_id: String = task
        .try_get("task_id")
        .map_err(|_| ServiceError::internal("任务记录损坏"))?;
    let version_id: String = task
        .try_get("current_version_id")
        .map_err(|_| ServiceError::internal("任务版本损坏"))?;
    crate::settlement::require_execution(&mut transaction, &version_id).await?;
    let step = sqlx::query("SELECT s.step_id, s.capability_key FROM task_steps s WHERE s.task_id = ? AND s.task_version_id = ? AND s.status = 'Pending' AND NOT EXISTS (SELECT 1 FROM task_step_dependencies d LEFT JOIN task_steps upstream ON upstream.step_id = d.depends_on_step_id WHERE d.step_id = s.step_id AND d.status = 'active' AND (upstream.step_id IS NULL OR upstream.status NOT IN ('Submitted', 'Completed'))) ORDER BY s.sequence_no LIMIT 1 FOR UPDATE")
        .bind(&task_id).bind(&version_id).fetch_optional(&mut *transaction).await.map_err(|_| ServiceError::internal("无法领取就绪步骤"))?;
    let Some(step) = step else {
        defer_task(&mut transaction, &task_id, "dependencies_not_ready").await?;
        transaction
            .commit()
            .await
            .map_err(|_| ServiceError::internal("无法提交调度轮转"))?;
        return Ok(DispatchOutcome::NoReadyStep);
    };
    let step_id: String = step
        .try_get("step_id")
        .map_err(|_| ServiceError::internal("步骤记录损坏"))?;
    if let Err(error) =
        crate::settlement::require_step_execution(&mut transaction, &version_id, &step_id).await
    {
        if error.code != "conflict" {
            return Err(error);
        }
        defer_task(&mut transaction, &task_id, "chain_milestone_not_executable").await?;
        transaction
            .commit()
            .await
            .map_err(|_| ServiceError::internal("无法提交资金等待轮转"))?;
        return Ok(DispatchOutcome::NoReadyStep);
    }
    let capability: String = step
        .try_get("capability_key")
        .map_err(|_| ServiceError::internal("步骤能力损坏"))?;
    // 收款身份和执行版本已经随资金条款冻结，不能因另一 Agent 更空闲就改派。
    let agent = sqlx::query("SELECT a.agent_id, v.agent_version_id AS bound_version_id FROM chain_step_bindings b JOIN agents a ON a.agent_id = b.agent_id LEFT JOIN agent_health_status h ON h.agent_id = a.agent_id JOIN agent_versions v ON v.agent_version_id = b.agent_version_id AND v.agent_id = a.agent_id WHERE b.step_id = ? AND b.task_version_id = ? AND a.status = 'active' AND (h.agent_version_id IS NULL OR h.agent_version_id <> b.agent_version_id OR h.status <> 'unhealthy') AND v.status IN ('active','draining') AND EXISTS (SELECT 1 FROM agent_capabilities c WHERE c.agent_version_id = b.agent_version_id AND c.capability_key = ? AND c.status = 'active') AND (SELECT COUNT(*) FROM execution_runs e WHERE e.agent_id = a.agent_id AND e.status IN ('Assigned','Running','WaitingInput','Unknown')) < COALESCE(a.max_concurrency,1) LIMIT 1 FOR UPDATE")
        .bind(&step_id).bind(&version_id).bind(capability).fetch_optional(&mut *transaction).await.map_err(|_| ServiceError::internal("无法匹配冻结的 Agent 版本与并发额度"))?;
    let Some(agent) = agent else {
        defer_task(&mut transaction, &task_id, "no_capable_agent").await?;
        transaction
            .commit()
            .await
            .map_err(|_| ServiceError::internal("无法提交调度轮转"))?;
        return Ok(DispatchOutcome::NoCapableAgent);
    };
    let agent_id: String = agent
        .try_get("agent_id")
        .map_err(|_| ServiceError::internal("Agent 记录损坏"))?;
    let agent_version: String = agent
        .try_get("bound_version_id")
        .map_err(|_| ServiceError::internal("Agent 版本损坏"))?;
    let attempt: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(attempt),0)+1 FROM execution_runs WHERE step_id = ?",
    )
    .bind(&step_id)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|_| ServiceError::internal("无法读取执行代次"))?;
    // 每次派发生成新的执行身份与代次，保留历史执行以隔离迟到回执。
    let execution_id = id("run");
    sqlx::query("INSERT INTO execution_runs (execution_id, task_id, task_version_id, step_id, agent_id, agent_version_id, attempt, status, lease_expires_at, created_at, updated_at, version_no) VALUES (?, ?, ?, ?, ?, ?, ?, 'Assigned', DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 10 MINUTE), CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
        .bind(&execution_id).bind(&task_id).bind(&version_id).bind(&step_id).bind(&agent_id).bind(&agent_version).bind(attempt)
        .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法创建执行代次"))?;
    sqlx::query("UPDATE task_steps SET status = 'Assigned', assigned_agent_id = ?, assigned_agent_version_id = ?, updated_at = CURRENT_TIMESTAMP WHERE step_id = ? AND status = 'Pending'")
        .bind(&agent_id).bind(&agent_version).bind(&step_id).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法分配步骤"))?;
    sqlx::query(
        "UPDATE tasks SET status = 'Running', updated_at = CURRENT_TIMESTAMP WHERE task_id = ?",
    )
    .bind(&task_id)
    .execute(&mut *transaction)
    .await
    .map_err(|_| ServiceError::internal("无法更新任务运行状态"))?;
    // 派发通知与执行记录写入同一事务，避免先通知后发现执行没有提交。
    let payload =
        serde_json::json!({"execution_id": execution_id, "agent_id": agent_id}).to_string();
    sqlx::query("INSERT INTO outbox_events (outbox_event_id, event_type, aggregate_type, aggregate_id, task_id, payload_text, status, available_at, attempt_count, created_at) VALUES (?, 'execution_assigned', 'execution', ?, ?, ?, 'pending', CURRENT_TIMESTAMP, 0, CURRENT_TIMESTAMP)")
        .bind(id("outbox")).bind(&execution_id).bind(&task_id).bind(payload).execute(&mut *transaction).await
        .map_err(|_| ServiceError::internal("无法写入派发 outbox"))?;
    defer_task(&mut transaction, &task_id, "dispatched").await?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交调度事务"))?;
    Ok(DispatchOutcome::Dispatched { execution_id })
}

/// 已锁定任务行，因此同一任务的轮转记录不会被多个 worker 同时初始化。
async fn defer_task(
    transaction: &mut sqlx::Transaction<'_, sqlx::MySql>,
    task_id: &str,
    reason: &str,
) -> Result<(), ServiceError> {
    let exists: Option<String> =
        sqlx::query_scalar("SELECT task_id FROM task_dispatch_state WHERE task_id = ?")
            .bind(task_id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|_| ServiceError::internal("无法读取调度轮转"))?;
    // 成功派发也等一小段时间，把其他任务轮进来；等待依赖或能力的任务五秒后重新检查。
    if exists.is_some() {
        sqlx::query("UPDATE task_dispatch_state SET next_check_at = DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 5 SECOND), last_reason = ?, updated_at = CURRENT_TIMESTAMP WHERE task_id = ?")
            .bind(reason).bind(task_id).execute(&mut **transaction).await
            .map_err(|_| ServiceError::internal("无法更新调度轮转"))?;
    } else {
        sqlx::query("INSERT INTO task_dispatch_state (task_id, next_check_at, last_reason, updated_at) VALUES (?, DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 5 SECOND), ?, CURRENT_TIMESTAMP)")
            .bind(task_id).bind(reason).execute(&mut **transaction).await
            .map_err(|_| ServiceError::internal("无法保存调度轮转"))?;
    }
    Ok(())
}

pub async fn worker(database: Database) -> Result<(), ServiceError> {
    let mut interval = tokio::time::interval(Duration::from_secs(2));
    loop {
        interval.tick().await;
        // 模型恢复先于可能等待 RPC 的资金同步，不自动重发，也不依赖 API 进程内存。
        match crate::models::recover_expired_calls(&database).await {
            Ok(report) if report.recovered > 0 => tracing::warn!(
                recovered = report.recovered,
                requires_review = report.requires_review,
                "过期模型调用已转为未知，预算保留待核对"
            ),
            Ok(_) => {}
            Err(error) => tracing::error!(code = error.code, "模型调用恢复暂时失败"),
        }
        if let Err(error) = crate::settlement::synchronize_next(&database).await {
            tracing::warn!(
                code = error.code,
                "资金投影暂未刷新，过期投影会自动阻止新调度"
            );
        }
        if let Err(error) = crate::settlement::confirm_next(&database).await {
            tracing::warn!(code = error.code, "资金签名待后续核对，保留原交易意图");
        }
        match dispatch_one(&database).await {
            Ok(DispatchOutcome::Dispatched { execution_id }) => {
                tracing::info!(%execution_id, "已分配 Agent 执行")
            }
            Ok(DispatchOutcome::NoReadyStep | DispatchOutcome::NoCapableAgent) => {}
            Err(error) => tracing::error!(code = error.code, "调度暂时失败"),
        }
        // 每轮有界处理，数据库暂时不可用时保留状态，下一轮继续。
        for _ in 0..8 {
            match crate::execution::expire_one(&database).await {
                Ok(crate::execution::ExpiryOutcome::NoExpiredExecution) => break,
                Ok(crate::execution::ExpiryOutcome::MarkedUnknown { execution_id }) => {
                    tracing::warn!(%execution_id, "执行租约过期，等待人工核对");
                }
                Err(error) => {
                    tracing::error!(code = error.code, "租约扫描失败");
                    break;
                }
            }
        }
        for _ in 0..8 {
            match crate::outbox::deliver_one(&database).await {
                Ok(crate::outbox::DeliveryOutcome::NoPendingEvent) => break,
                Ok(crate::outbox::DeliveryOutcome::NotificationStored) => {}
                Err(error) => {
                    tracing::error!(code = error.code, "平台通知暂未写入");
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PlanRequest, PlanStep, validate_plan};
    use std::vec;
    fn step(key: &str, dependencies: &[&str]) -> PlanStep {
        PlanStep {
            step_key: key.to_owned(),
            title: key.to_owned(),
            description: String::new(),
            capability_key: "custom.capability".to_owned(),
            budget_limit: "1".to_owned(),
            depends_on: dependencies
                .iter()
                .map(|value| (*value).to_owned())
                .collect(),
        }
    }
    #[test]
    fn accepts_parallel_dependencies_and_rejects_cycles() {
        assert!(
            validate_plan(&PlanRequest {
                task_version_id: "test".to_owned(),
                steps: vec![step("a", &[]), step("b", &[]), step("c", &["a", "b"])]
            })
            .is_ok()
        );
        assert!(
            validate_plan(&PlanRequest {
                task_version_id: "test".to_owned(),
                steps: vec![step("a", &["b"]), step("b", &["a"])]
            })
            .is_err()
        );
        assert!(
            validate_plan(&PlanRequest {
                task_version_id: "test".to_owned(),
                steps: vec![step("a", &["missing"])]
            })
            .is_err()
        );
    }
}
