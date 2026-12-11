// 任务草稿、查询、幂等与发布状态门。
use super::*;
use crate::{
    auth::Principal,
    permissions::{self, TaskAccess},
};
use sha2::{Digest, Sha256};
use sqlx::Row;

pub async fn create_task(
    database: &Database,
    principal: &Principal,
    mut request: CreateTaskRequest,
    idempotency_key: &str,
) -> Result<TaskView, ServiceError> {
    // 创建者从已认证身份覆盖，忽略客户端自报用户 ID，避免冒用他人创建任务。
    request.creator_user_id = principal.user_id().to_owned();
    if idempotency_key.is_empty() || idempotency_key.len() > 255 {
        return Err(ServiceError::invalid(
            "创建任务须携带有效的 Idempotency-Key",
        ));
    }
    if request.title.trim().is_empty()
        || request.goal.trim().is_empty()
        || request.creator_user_id.trim().is_empty()
    {
        return Err(ServiceError::invalid("任务标题、目标和创建者不能为空"));
    }
    if request.title.len() > 500 || request.goal.len() > 65536 || request.input_file_ids.len() > 128
    {
        return Err(ServiceError::invalid(
            "标题、目标或输入文件数量超过允许范围",
        ));
    }
    // 协议金额按最小单位传整数文本，校验时不能经过浮点数。
    crate::amount::Amount::parse(&request.budget_total)?;
    let pool = pool(database)?;
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始创建任务事务"))?;
    permissions::authorize_create(
        &mut transaction,
        principal,
        request.organization_id.as_deref(),
    )
    .await?;
    let request_hash = hex(&Sha256::digest(
        serde_json::to_vec(&request).map_err(|_| ServiceError::invalid("任务请求格式无效"))?,
    ));
    let previous = sqlx::query("SELECT request_hash, response_body, operation_code FROM idempotency_keys WHERE actor_id = ? AND idempotency_key = ?")
        .bind(&request.creator_user_id).bind(idempotency_key).fetch_optional(&mut *transaction).await
        .map_err(|_| ServiceError::internal("无法读取任务幂等记录"))?;
    if let Some(previous) = previous {
        let hash: String = previous
            .try_get("request_hash")
            .map_err(|_| ServiceError::internal("幂等记录损坏"))?;
        let operation: String = previous
            .try_get("operation_code")
            .map_err(|_| ServiceError::internal("幂等记录损坏"))?;
        if hash != request_hash || operation != "create_task" {
            return Err(ServiceError::conflict("幂等键已用于另一请求"));
        }
        let body: String = previous
            .try_get("response_body")
            .map_err(|_| ServiceError::internal("幂等结果缺失"))?;
        return serde_json::from_str(&body).map_err(|_| ServiceError::internal("幂等结果损坏"));
    }
    // 只有首次请求生成新任务；相同幂等键的重试使用前面保存的原响应。
    let task_id = id("task");
    let version_id = id("taskver");
    let input_files = serde_json::to_string(&request.input_file_ids)
        .map_err(|_| ServiceError::invalid("输入文件列表无法保存"))?;
    let output_requirements = json_text(&request.output_requirements)?;
    let response = TaskView {
        task_id: task_id.clone(),
        task_version_id: Some(version_id.clone()),
        title: request.title.clone(),
        status: "Draft".to_owned(),
        goal: Some(request.goal.clone()),
        organization_id: request.organization_id.clone(),
        creator_user_id: request.creator_user_id.clone(),
        budget_total: request.budget_total.clone(),
        settlement_asset: request.settlement_asset.clone(),
    };
    sqlx::query("INSERT INTO idempotency_keys (idempotency_id, actor_id, idempotency_key, request_hash, operation_code, response_status, response_body, created_at) VALUES (?, ?, ?, ?, 'create_task', 'completed', ?, CURRENT_TIMESTAMP)")
        .bind(id("idem")).bind(&request.creator_user_id).bind(idempotency_key).bind(request_hash)
        .bind(serde_json::to_string(&response).map_err(|_| ServiceError::internal("无法序列化任务响应"))?)
        .execute(&mut *transaction).await.map_err(|_| ServiceError::conflict("同一请求正在提交，请使用相同幂等键重试"))?;
    sqlx::query("INSERT INTO tasks (task_id, organization_id, creator_user_id, title, status, current_version_id, budget_total, settlement_asset, privacy_policy_text, created_at, updated_at, version_no) VALUES (?, ?, ?, ?, 'Draft', ?, ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
        .bind(&task_id).bind(&request.organization_id).bind(&request.creator_user_id).bind(&request.title).bind(&version_id).bind(&request.budget_total).bind(&request.settlement_asset).bind(&request.privacy_policy)
        .execute(&mut *transaction).await.map_err(|_| ServiceError::conflict("创建任务失败，可能存在数据库冲突"))?;
    sqlx::query("INSERT INTO task_versions (task_version_id, task_id, version_no, goal_text, input_file_ids_text, output_requirements_text, budget_total, settlement_asset, privacy_policy_text, status, created_at) VALUES (?, ?, '1', ?, ?, ?, ?, ?, ?, 'draft', CURRENT_TIMESTAMP)")
        .bind(&version_id).bind(&task_id).bind(&request.goal).bind(input_files).bind(output_requirements).bind(&request.budget_total).bind(&request.settlement_asset).bind(&request.privacy_policy)
        .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法保存任务版本"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交创建任务事务"))?;
    Ok(response)
}

pub async fn list_tasks(
    database: &Database,
    principal: &Principal,
) -> Result<Vec<TaskView>, ServiceError> {
    // 可见范围在 SQL 中筛选，浏览器只会收到自己有权读取的任务。
    let pool = pool(database)?;
    let filter = if principal.is_administrator() {
        "1 = 1"
    } else {
        permissions::VISIBLE_TASK
    };
    let statement = format!(
        "SELECT t.task_id, t.organization_id, t.creator_user_id, t.current_version_id, t.title, t.status, CAST(t.budget_total AS CHAR) AS budget_text, t.settlement_asset FROM tasks t WHERE {filter} ORDER BY t.created_at DESC, t.task_id DESC LIMIT 200"
    );
    let mut query = sqlx::query(&statement);
    if !principal.is_administrator() {
        query = query.bind(principal.user_id()).bind(principal.user_id());
    }
    let rows = query
        .fetch_all(pool)
        .await
        .map_err(|_| ServiceError::internal("读取任务列表失败"))?;
    rows.into_iter()
        .map(|row| {
            Ok(TaskView {
                task_id: row
                    .try_get("task_id")
                    .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
                task_version_id: row
                    .try_get("current_version_id")
                    .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
                title: row
                    .try_get("title")
                    .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
                status: row
                    .try_get("status")
                    .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
                organization_id: row
                    .try_get("organization_id")
                    .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
                creator_user_id: row
                    .try_get("creator_user_id")
                    .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
                goal: None,
                budget_total: crate::amount::read_database_amount(
                    &row.try_get::<String, _>("budget_text")
                        .map_err(|_| ServiceError::internal("任务预算格式损坏"))?,
                )?,
                settlement_asset: row
                    .try_get("settlement_asset")
                    .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
            })
        })
        .collect()
}

pub async fn get_task(
    database: &Database,
    task_id: &str,
    principal: &Principal,
) -> Result<TaskView, ServiceError> {
    // 子资源与详情都走相同任务权限门，不能凭猜测 task_id 读取正文。
    permissions::require_read(database, principal, task_id).await?;
    let pool = pool(database)?;
    let row = sqlx::query("SELECT t.task_id, t.organization_id, t.creator_user_id, t.current_version_id, t.title, t.status, CAST(t.budget_total AS CHAR) AS budget_text, t.settlement_asset, v.goal_text FROM tasks t LEFT JOIN task_versions v ON v.task_version_id = t.current_version_id WHERE t.task_id = ?")
        .bind(task_id).fetch_optional(pool).await.map_err(|_| ServiceError::internal("读取任务失败"))?
        .ok_or_else(|| ServiceError::not_found("任务不存在"))?;
    Ok(TaskView {
        task_id: row
            .try_get("task_id")
            .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
        task_version_id: row
            .try_get("current_version_id")
            .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
        title: row
            .try_get("title")
            .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
        status: row
            .try_get("status")
            .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
        organization_id: row
            .try_get("organization_id")
            .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
        creator_user_id: row
            .try_get("creator_user_id")
            .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
        goal: row
            .try_get("goal_text")
            .map_err(|_| ServiceError::internal("任务版本格式损坏"))?,
        budget_total: crate::amount::read_database_amount(
            &row.try_get::<String, _>("budget_text")
                .map_err(|_| ServiceError::internal("任务预算格式损坏"))?,
        )?,
        settlement_asset: row
            .try_get("settlement_asset")
            .map_err(|_| ServiceError::internal("任务记录格式损坏"))?,
    })
}

fn parse_task_status(value: &str) -> Option<TaskStatus> {
    [
        TaskStatus::Draft,
        TaskStatus::Published,
        TaskStatus::Funded,
        TaskStatus::Assigned,
        TaskStatus::Running,
        TaskStatus::WaitingInput,
        TaskStatus::Submitted,
        TaskStatus::RevisionRequested,
        TaskStatus::UnderReview,
        TaskStatus::Completed,
        TaskStatus::Cancelled,
        TaskStatus::Expired,
        TaskStatus::Disputed,
        TaskStatus::Failed,
    ]
    .into_iter()
    .find(|status| status.as_db_value() == value)
}

pub async fn transition_task(
    database: &Database,
    task_id: &str,
    principal: &Principal,
    request: TransitionTaskRequest,
) -> Result<TaskView, ServiceError> {
    // 资金确认、调度和验收各有专用入口，普通状态接口不能伪造这些事实。
    if !["Published", "Cancelled"].contains(&request.target_status.as_str()) {
        return Err(ServiceError::invalid(
            "此接口只允许发布草稿或取消未资助任务",
        ));
    }
    let target = parse_task_status(&request.target_status)
        .ok_or_else(|| ServiceError::invalid("未知的任务状态"))?;
    let pool = pool(database)?;
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始任务状态事务"))?;
    permissions::authorize_task(&mut transaction, principal, task_id, TaskAccess::Write).await?;
    let row =
        sqlx::query("SELECT status, current_version_id FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(task_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| ServiceError::internal("读取任务状态失败"))?
            .ok_or_else(|| ServiceError::not_found("任务不存在"))?;
    let current: String = row
        .try_get("status")
        .map_err(|_| ServiceError::internal("任务状态损坏"))?;
    let version_id: String = row
        .try_get("current_version_id")
        .map_err(|_| ServiceError::internal("任务版本损坏"))?;
    // 发布和取消都针对用户看到的版本，约定已更新时要求重新确认。
    if version_id != request.expected_task_version_id {
        return Err(ServiceError::conflict("任务约定已更新，请重新读取后操作"));
    }
    if current == request.target_status {
        transaction
            .commit()
            .await
            .map_err(|_| ServiceError::internal("无法结束任务状态事务"))?;
        return get_task(database, task_id, principal).await;
    }
    let current_status = parse_task_status(&current)
        .ok_or_else(|| ServiceError::internal("数据库中的任务状态无效"))?;
    if request.target_status == "Cancelled" && !["Draft", "Published"].contains(&current.as_str()) {
        return Err(ServiceError::conflict("已资助任务必须先处理链上退出规则"));
    }
    if request.target_status == "Cancelled" {
        let bound: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM task_chain_bindings WHERE task_version_id = ?",
        )
        .bind(&version_id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| ServiceError::internal("无法检查资金条款"))?;
        if bound != 0 {
            return Err(ServiceError::conflict(
                "已有冻结资金条款，请通过链上取消或退款处理退出",
            ));
        }
    }
    current_status
        .transition_to(target)
        .map_err(|error| ServiceError::conflict(&error.to_string()))?;
    if target == TaskStatus::Published {
        let version = sqlx::query("SELECT goal_text, input_file_ids_text, output_requirements_text, plan_hash, CAST(budget_total AS CHAR) AS budget_text, settlement_asset, privacy_policy_text FROM task_versions WHERE task_version_id = ?")
            .bind(&version_id).fetch_one(&mut *transaction).await.map_err(|_| ServiceError::internal("无法读取待发布约定"))?;
        let plan_hash: Option<String> = version
            .try_get("plan_hash")
            .map_err(|_| ServiceError::internal("计划摘要损坏"))?;
        let plan_hash = plan_hash
            .ok_or_else(|| ServiceError::conflict("先保存并审批步骤计划，才能发布约定"))?;
        let files_text: Option<String> = version
            .try_get("input_file_ids_text")
            .map_err(|_| ServiceError::internal("输入文件清单损坏"))?;
        let files: Vec<String> = serde_json::from_str(files_text.as_deref().unwrap_or("[]"))
            .map_err(|_| ServiceError::internal("输入文件清单格式错误"))?;
        // 文件服务不参与 MySQL 事务。先固定引用，事务失败后留下待核对引用，避免误删。
        if !files.is_empty() {
            let file_service = crate::file_client::FileServiceClient::from_env()?;
            let creator: String =
                sqlx::query_scalar("SELECT creator_user_id FROM tasks WHERE task_id = ?")
                    .bind(task_id)
                    .fetch_one(&mut *transaction)
                    .await
                    .map_err(|_| ServiceError::internal("无法核对输入文件所有者"))?;
            for file_id in &files {
                file_service
                    .retain_task_input(file_id, &version_id, task_id, &creator, principal)
                    .await?;
            }
        }
        let goal: String = version
            .try_get("goal_text")
            .map_err(|_| ServiceError::internal("任务目标损坏"))?;
        let output: Option<String> = version
            .try_get("output_requirements_text")
            .map_err(|_| ServiceError::internal("交付要求损坏"))?;
        let budget: String = version
            .try_get("budget_text")
            .map_err(|_| ServiceError::internal("任务预算损坏"))?;
        let asset: Option<String> = version
            .try_get("settlement_asset")
            .map_err(|_| ServiceError::internal("任务资产损坏"))?;
        let privacy: Option<String> = version
            .try_get("privacy_policy_text")
            .map_err(|_| ServiceError::internal("隐私规则损坏"))?;
        // 冻结目标、文件、计划与预算的摘要，后续资金绑定以这份约定为依据。
        let terms = serde_json::json!({"schema":"platform_agreement_v1","task_id":task_id,"task_version_id":version_id,
            "goal":goal,"input_files":files,"output_requirements":output,"plan_hash":plan_hash,
            "budget":crate::amount::read_database_amount(&budget)?,"asset":asset,"privacy":privacy});
        let terms_hash = format!(
            "sha256:{}",
            hex(&Sha256::digest(
                serde_json::to_vec(&terms).map_err(|_| ServiceError::internal("约定编码失败"))?
            ))
        );
        sqlx::query("UPDATE task_versions SET terms_hash = ?, status = 'confirmed', confirmed_at = CURRENT_TIMESTAMP WHERE task_version_id = ?")
            .bind(terms_hash).bind(&version_id).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法冻结发布约定"))?;
    } else {
        sqlx::query("UPDATE budget_reservations SET status = 'released', released_at = CURRENT_TIMESTAMP WHERE task_version_id = ? AND reason_code = 'agent_quote' AND status = 'reserved'")
            .bind(&version_id).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法释放未资助任务报价"))?;
    }
    let changed = sqlx::query("UPDATE tasks SET status = ?, updated_at = CURRENT_TIMESTAMP, version_no = ? WHERE task_id = ? AND status = ?")
        .bind(target.as_db_value()).bind(Uuid::new_v4().simple().to_string()).bind(task_id).bind(&current).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("更新任务状态失败"))?;
    if changed.rows_affected() != 1 {
        return Err(ServiceError::conflict(
            "任务状态已被其他请求修改，请重新读取后重试",
        ));
    }
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("任务状态事务未提交"))?;
    get_task(database, task_id, principal).await
}
