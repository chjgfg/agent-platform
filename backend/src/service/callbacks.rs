// 执行领取、文件授权、签名回执与迟到回调防护。
use super::*;
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use sqlx::Row;

pub async fn append_execution_event(
    database: &Database,
    execution_id: &str,
    event_type: &str,
    event_data: Value,
) -> Result<(), ServiceError> {
    if execution_id.trim().is_empty() || event_type.trim().is_empty() {
        return Err(ServiceError::invalid("执行 ID 和事件类型不能为空"));
    }
    // 控制面事件只能由后端事务创建，Agent 不能伪造取消、超时或回执状态。
    if [
        "cancellation_requested",
        "cancellation_acknowledged",
        "lease_expired",
        "agent_result_submitted",
    ]
    .contains(&event_type)
    {
        return Err(ServiceError::forbidden("此执行事件类型由平台保留"));
    }
    let pool = pool(database)?;
    let execution =
        sqlx::query("SELECT task_id, step_id FROM execution_runs WHERE execution_id = ?")
            .bind(execution_id)
            .fetch_optional(pool)
            .await
            .map_err(|_| ServiceError::internal("读取执行记录失败"))?
            .ok_or_else(|| ServiceError::not_found("执行记录不存在"))?;
    let task_id: String = execution
        .try_get("task_id")
        .map_err(|_| ServiceError::internal("执行记录损坏"))?;
    let step_id: String = execution
        .try_get("step_id")
        .map_err(|_| ServiceError::internal("执行记录损坏"))?;
    sqlx::query("INSERT INTO execution_events (execution_event_id, execution_id, task_id, step_id, event_type, event_data, occurred_at, created_at) VALUES (?, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(id("event")).bind(execution_id).bind(task_id).bind(step_id).bind(event_type).bind(json_text(&event_data)?).execute(pool).await.map_err(|_| ServiceError::conflict("执行事件重复或保存失败"))?;
    Ok(())
}

pub async fn check_execution_owner(
    database: &Database,
    execution_id: &str,
    agent_id: &str,
) -> Result<(), ServiceError> {
    // 只认可数据库里冻结的执行归属，认证为一个 Agent 不等于能访问所有执行。
    let assigned: Option<String> =
        sqlx::query_scalar("SELECT agent_id FROM execution_runs WHERE execution_id = ?")
            .bind(execution_id)
            .fetch_optional(pool(database)?)
            .await
            .map_err(|_| ServiceError::unavailable("无法读取执行权限"))?;
    if assigned.as_deref() != Some(agent_id) {
        return Err(ServiceError::not_found("执行记录不存在或无权访问"));
    }
    Ok(())
}

pub async fn poll_agent_task(
    database: &Database,
    agent_id: &str,
    expected_agent_version_id: Option<&str>,
) -> Result<Option<AgentInboxTask>, ServiceError> {
    // 先构造输入与文件授权，再原子领取；并发轮询只有一个请求能把 Assigned 改为 Running。
    let pool = pool(database)?;
    let row = sqlx::query("SELECT e.task_id, e.task_version_id, e.step_id, e.execution_id, e.attempt, e.agent_version_id, s.description AS goal_text, v.input_file_ids_text, v.output_requirements_text FROM execution_runs e JOIN task_versions v ON v.task_version_id = e.task_version_id JOIN task_steps s ON s.step_id = e.step_id JOIN tasks t ON t.task_id = e.task_id WHERE e.agent_id = ? AND (? IS NULL OR e.agent_version_id = ?) AND e.status = 'Assigned' AND t.status = 'Running' AND t.current_version_id = e.task_version_id ORDER BY e.created_at LIMIT 1")
        .bind(agent_id)
        .bind(expected_agent_version_id)
        .bind(expected_agent_version_id)
        .fetch_optional(pool)
        .await
        .map_err(|_| ServiceError::internal("读取 Agent 待执行任务失败"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let input_files_text: Option<String> = row
        .try_get("input_file_ids_text")
        .map_err(|_| ServiceError::internal("任务输入文件字段损坏"))?;
    let output_text: Option<String> = row
        .try_get("output_requirements_text")
        .map_err(|_| ServiceError::internal("任务输出要求字段损坏"))?;
    let mut input_file_ids: Vec<String> =
        serde_json::from_str(input_files_text.as_deref().unwrap_or("[]"))
            .map_err(|_| ServiceError::internal("任务输入文件清单损坏"))?;
    let step_id: String = row
        .try_get("step_id")
        .map_err(|_| ServiceError::internal("步骤记录损坏"))?;
    let upstream_files: Vec<String> = sqlx::query_scalar("SELECT a.file_id FROM artifacts a JOIN task_step_dependencies d ON d.depends_on_step_id = a.step_id WHERE d.step_id = ? AND d.status = 'active' AND a.status = 'submitted'")
        .bind(&step_id).fetch_all(pool).await.map_err(|_| ServiceError::internal("无法读取上游交付物"))?;
    // 下游输入合并上游已提交文件，再排序去重，让协作依赖变成明确文件清单。
    input_file_ids.extend(upstream_files);
    input_file_ids.sort();
    input_file_ids.dedup();
    let input_files = crate::file_client::grant_inputs(&input_file_ids, agent_id).await?;
    let output_requirements = serde_json::from_str(output_text.as_deref().unwrap_or("null"))
        .map_err(|_| ServiceError::internal("任务输出要求 JSON 损坏"))?;
    let execution_id: String = row
        .try_get("execution_id")
        .map_err(|_| ServiceError::internal("执行记录损坏"))?;
    let task_version: String = row
        .try_get("task_version_id")
        .map_err(|_| ServiceError::internal("任务版本损坏"))?;
    let feedback: Option<String> = sqlx::query_scalar("SELECT feedback_text FROM reviews WHERE task_version_id = ? AND decision = 'revision' ORDER BY created_at DESC, review_id DESC LIMIT 1")
        .bind(&task_version).fetch_optional(pool).await.map_err(|_| ServiceError::internal("无法读取返工反馈"))?.flatten();
    // 文件授权需要网络请求，先在事务外取得，再锁任务重新核对；不跨网络长期持有行锁。
    let task_id: String = row
        .try_get("task_id")
        .map_err(|_| ServiceError::internal("任务记录损坏"))?;
    let version_id: String = row
        .try_get("task_version_id")
        .map_err(|_| ServiceError::internal("任务版本损坏"))?;
    let attempt = read_attempt(&row)?;
    let agent_version_id: String = row
        .try_get("agent_version_id")
        .map_err(|_| ServiceError::internal("执行 Agent 版本记录损坏"))?;
    let tool_rows = sqlx::query("SELECT tool_key, permission_level, input_schema_text FROM agent_tools WHERE agent_version_id = ? AND status = 'active' ORDER BY tool_key")
        .bind(&agent_version_id)
        .fetch_all(pool)
        .await
        .map_err(|_| ServiceError::internal("无法读取 Agent 工具授权"))?;
    let tool_permissions = tool_rows
        .into_iter()
        .map(|tool| {
            let schema_text: Option<String> = tool
                .try_get("input_schema_text")
                .map_err(|_| ServiceError::internal("Agent 工具参数结构损坏"))?;
            let schema = serde_json::from_str(schema_text.as_deref().unwrap_or("null"))
                .map_err(|_| ServiceError::internal("Agent 工具参数结构不是有效 JSON"))?;
            Ok(platform_agent_sdk::ToolPermission {
                tool_key: tool
                    .try_get("tool_key")
                    .map_err(|_| ServiceError::internal("Agent 工具名称损坏"))?,
                permission_level: tool
                    .try_get("permission_level")
                    .map_err(|_| ServiceError::internal("Agent 工具权限损坏"))?,
                input_schema: schema,
            })
        })
        .collect::<Result<Vec<_>, ServiceError>>()?;
    let mut input = AgentInboxTask {
        platform_domain: platform_domain()?,
        input_sha256: String::new(),
        task_id: task_id.clone(),
        task_version_id: version_id.clone(),
        step_id: step_id.clone(),
        execution_id: execution_id.clone(),
        attempt,
        goal: row
            .try_get("goal_text")
            .map_err(|_| ServiceError::internal("任务目标字段损坏"))?,
        input_files,
        output_requirements,
        feedback,
        model_access: None,
        tool_permissions,
    };
    input.input_sha256 = input
        .calculate_input_sha256()
        .map_err(|_| ServiceError::internal("无法生成执行输入摘要"))?;
    input
        .validate_input()
        .map_err(|_| ServiceError::internal("执行输入未通过协议校验"))?;
    let manifest_text = serde_json::to_string(&input.manifest())
        .map_err(|_| ServiceError::internal("无法保存执行输入清单"))?;
    if manifest_text.len() > 65535 {
        return Err(ServiceError::invalid(
            "执行输入清单超过 64 KiB，请把大段内容保存为任务文件",
        ));
    }
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始领取事务"))?;
    let current =
        sqlx::query("SELECT current_version_id, status FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(&task_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| ServiceError::internal("无法锁定领取任务"))?;
    let current_version: String = current
        .try_get("current_version_id")
        .map_err(|_| ServiceError::internal("任务版本损坏"))?;
    let task_status: String = current
        .try_get("status")
        .map_err(|_| ServiceError::internal("任务状态损坏"))?;
    if current_version != version_id || task_status != "Running" {
        return Ok(None);
    }
    crate::settlement::require_step_execution(&mut transaction, &version_id, &step_id).await?;
    // 条件更新是领取的最终门：租约过期或已被另一请求领取时不返回任务。
    let claimed = sqlx::query("UPDATE execution_runs SET status = 'Running', input_hash = ?, started_at = CURRENT_TIMESTAMP, lease_expires_at = DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 10 MINUTE), updated_at = CURRENT_TIMESTAMP WHERE execution_id = ? AND status = 'Assigned' AND lease_expires_at > CURRENT_TIMESTAMP")
        .bind(&input.input_sha256).bind(&execution_id).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法领取执行租约"))?;
    if claimed.rows_affected() != 1 {
        return Ok(None);
    }
    sqlx::query("INSERT INTO execution_input_snapshots (execution_id, platform_domain, input_sha256, manifest_text, created_at) VALUES (?, ?, ?, ?, CURRENT_TIMESTAMP)")
        .bind(&execution_id).bind(&input.platform_domain).bind(&input.input_sha256).bind(manifest_text)
        .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法冻结执行输入快照"))?;
    sqlx::query("UPDATE task_steps SET status = 'Running', updated_at = CURRENT_TIMESTAMP WHERE step_id = ? AND status = 'Assigned'")
        .bind(&step_id).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法更新执行步骤"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("领取事务未提交"))?;
    Ok(Some(input))
}

pub async fn submit_agent_result(
    database: &Database,
    agent_id: &str,
    expected_agent_version_id: Option<&str>,
    envelope: AgentResultEnvelope,
) -> Result<(), ServiceError> {
    // 回执须匹配执行身份、输入摘要和固定版本公钥，认证令牌本身不能替代结果签名。
    if envelope.request_id.trim().is_empty() || envelope.request_id.len() > 255 {
        return Err(ServiceError::invalid("Agent 回执必须包含 request_id"));
    }
    let pool = pool(database)?;
    let execution = sqlx::query("SELECT e.task_id, e.task_version_id, e.step_id, e.agent_id, e.agent_version_id, e.attempt, e.status, e.input_hash, i.platform_domain, i.input_sha256 FROM execution_runs e JOIN execution_input_snapshots i ON i.execution_id = e.execution_id WHERE e.execution_id = ?")
        .bind(&envelope.task.execution_id).fetch_optional(pool).await.map_err(|_| ServiceError::internal("读取执行记录失败"))?
        .ok_or_else(|| ServiceError::not_found("执行记录不存在或缺少已冻结的 v2 输入快照"))?;
    let expected_agent: String = execution
        .try_get("agent_id")
        .map_err(|_| ServiceError::internal("执行记录损坏"))?;
    if expected_agent != agent_id {
        return Err(ServiceError::conflict("Agent 不能提交不属于自己的执行记录"));
    }
    let bound_agent_version: String = execution
        .try_get("agent_version_id")
        .map_err(|_| ServiceError::internal("执行版本记录损坏"))?;
    if expected_agent_version_id.is_some_and(|value| value != bound_agent_version) {
        return Err(ServiceError::conflict("Agent 进程版本与执行记录不一致"));
    }
    let expected_task = AgentReceiptTask {
        protocol_version: platform_agent_sdk::protocol::RECEIPT_PROTOCOL.to_owned(),
        platform_domain: execution
            .try_get("platform_domain")
            .map_err(|_| ServiceError::internal("执行平台标识损坏"))?,
        input_sha256: execution
            .try_get("input_sha256")
            .map_err(|_| ServiceError::internal("执行输入摘要损坏"))?,
        task_id: execution
            .try_get("task_id")
            .map_err(|_| ServiceError::internal("执行记录损坏"))?,
        task_version_id: execution
            .try_get("task_version_id")
            .map_err(|_| ServiceError::internal("执行记录损坏"))?,
        step_id: execution
            .try_get("step_id")
            .map_err(|_| ServiceError::internal("执行记录损坏"))?,
        execution_id: envelope.task.execution_id.clone(),
        attempt: read_attempt(&execution)?,
    };
    let stored_input: Option<String> = execution
        .try_get("input_hash")
        .map_err(|_| ServiceError::internal("执行输入摘要损坏"))?;
    if expected_task != envelope.task
        || expected_task.platform_domain != platform_domain()?
        || stored_input.as_deref() != Some(expected_task.input_sha256.as_str())
    {
        return Err(ServiceError::conflict(
            "Agent 回执引用的任务代次与数据库不一致",
        ));
    }
    verify_receipt(pool, &expected_task, &envelope.result, &envelope.receipt).await?;

    let existing: Option<String> = sqlx::query_scalar("SELECT request_hash FROM idempotency_keys WHERE actor_id = ? AND idempotency_key = ? AND operation_code = 'agent_result'")
        .bind(agent_id).bind(&envelope.request_id).fetch_optional(pool).await.map_err(|_| ServiceError::internal("读取回执幂等记录失败"))?;
    if let Some(hash) = existing {
        if hash != envelope.receipt.payload_sha256 {
            return Err(ServiceError::conflict("同一幂等键不能用于不同回执"));
        }
        return Ok(());
    }
    let result_text = serde_json::to_string(&envelope.result)
        .map_err(|_| ServiceError::invalid("Agent 结果无法保存"))?;
    let result_hash = format!("sha256:{}", hex(&Sha256::digest(result_text.as_bytes())));
    let status = envelope
        .result
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| ServiceError::invalid("回执缺少结果状态"))?;
    let next_status = match status {
        "WaitingInput" | "waiting_input" => "WaitingInput",
        "Failed" | "failed" => "Failed",
        "Submitted" | "submitted" => "Submitted",
        _ => return Err(ServiceError::invalid("未知的 Agent 结果状态")),
    };
    // 校验交付物实际存在、摘要一致且绑定当前任务，不能只采信 Agent 自报的字符串。
    let typed_result: platform_agent_sdk::AgentResult =
        serde_json::from_value(envelope.result.clone())
            .map_err(|_| ServiceError::invalid("Agent 结果结构无效"))?;
    if !typed_result.artifacts.is_empty() {
        let files = crate::file_client::FileServiceClient::from_env()?;
        for artifact in &typed_result.artifacts {
            let metadata = files.metadata(&artifact.file_id).await?;
            if metadata.task_id.as_deref() != Some(expected_task.task_id.as_str())
                || metadata.sha256.as_deref() != Some(artifact.sha256.as_str())
                || metadata.file_state != "available"
                || metadata.object_state != "present"
            {
                return Err(ServiceError::conflict("交付文件任务归属、状态或摘要不匹配"));
            }
            files
                .retain_delivery(&artifact.file_id, &expected_task.execution_id)
                .await?;
        }
    }
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始保存 Agent 回执事务"))?;
    // 锁住任务和步骤，检查当前版本与运行代次，取消或返工后的迟到回执不能重新开启任务。
    let task_row =
        sqlx::query("SELECT status, current_version_id FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(&expected_task.task_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| ServiceError::internal("无法锁定任务"))?
            .ok_or_else(|| ServiceError::not_found("任务不存在"))?;
    // 两个相同回执可能同时通过事务外预查；拿到任务锁后必须再次检查幂等键。
    let accepted: Option<String> = sqlx::query_scalar("SELECT request_hash FROM idempotency_keys WHERE actor_id = ? AND idempotency_key = ? AND operation_code = 'agent_result'")
        .bind(agent_id).bind(&envelope.request_id).fetch_optional(&mut *transaction).await
        .map_err(|_| ServiceError::internal("无法核对回执幂等记录"))?;
    if let Some(hash) = accepted {
        return if hash == envelope.receipt.payload_sha256 {
            Ok(())
        } else {
            Err(ServiceError::conflict("同一幂等键不能用于不同回执"))
        };
    }
    let cancellation_requested: Option<String> = sqlx::query_scalar(
        "SELECT execution_event_id FROM execution_events WHERE execution_id = ? AND event_type = 'cancellation_requested' LIMIT 1",
    )
    .bind(&envelope.task.execution_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| ServiceError::internal("无法检查执行取消请求"))?;
    if cancellation_requested.is_some() {
        return Err(ServiceError::conflict(
            "执行已收到取消请求，不再接受迟到回执",
        ));
    }
    let current_version: Option<String> = task_row
        .try_get("current_version_id")
        .map_err(|_| ServiceError::internal("任务记录损坏"))?;
    let task_status: String = task_row
        .try_get("status")
        .map_err(|_| ServiceError::internal("任务记录损坏"))?;
    if current_version.as_deref() != Some(expected_task.task_version_id.as_str())
        || !["Running", "Assigned", "WaitingInput"].contains(&task_status.as_str())
    {
        return Err(ServiceError::conflict(
            "任务版本已变更或当前状态不再接受回执",
        ));
    }
    let newest: Option<String> = sqlx::query_scalar("SELECT execution_id FROM execution_runs WHERE step_id = ? ORDER BY attempt DESC LIMIT 1 FOR UPDATE")
        .bind(&expected_task.step_id).fetch_optional(&mut *transaction).await
        .map_err(|_| ServiceError::internal("无法检查最新执行代次"))?;
    // 同一步骤只接受最新代次，旧进程迟到的正确签名也不能覆盖新结果。
    if newest.as_deref() != Some(envelope.task.execution_id.as_str()) {
        return Err(ServiceError::conflict("旧执行代次不能覆盖新结果"));
    }
    sqlx::query("INSERT INTO idempotency_keys (idempotency_id, actor_id, idempotency_key, request_hash, operation_code, response_status, response_body, created_at) VALUES (?, ?, ?, ?, 'agent_result', 'accepted', ?, CURRENT_TIMESTAMP)")
        .bind(id("idem")).bind(agent_id).bind(&envelope.request_id).bind(&envelope.receipt.payload_sha256).bind(&result_text).execute(&mut *transaction).await.map_err(|_| ServiceError::conflict("重复回执或幂等键冲突"))?;
    let changed = sqlx::query("UPDATE execution_runs SET status = ?, output_hash = ?, finished_at = CURRENT_TIMESTAMP, lease_expires_at = NULL, updated_at = CURRENT_TIMESTAMP WHERE execution_id = ? AND status = 'Running' AND lease_expires_at > CURRENT_TIMESTAMP")
        .bind(next_status).bind(result_hash).bind(&envelope.task.execution_id).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法更新执行状态"))?;
    if changed.rows_affected() != 1 {
        return Err(ServiceError::conflict("执行记录不再接受新的回执"));
    }
    sqlx::query("UPDATE task_steps SET status = ?, updated_at = CURRENT_TIMESTAMP WHERE step_id = ? AND task_version_id = ?")
        .bind(next_status).bind(&expected_task.step_id).bind(&expected_task.task_version_id)
        .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法更新步骤状态"))?;
    for artifact in typed_result.artifacts {
        // artifact_id 由平台生成，保留文件服务的不可变 file_id 和摘要。
        sqlx::query("INSERT INTO artifacts (artifact_id, task_id, step_id, execution_id, file_id, artifact_type, name, sha256, version_no, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, '1', 'submitted', CURRENT_TIMESTAMP)")
            .bind(id("artifact")).bind(&expected_task.task_id).bind(&expected_task.step_id)
            .bind(&expected_task.execution_id).bind(&artifact.file_id).bind(&artifact.artifact_type)
            .bind(&artifact.name).bind(&artifact.sha256).execute(&mut *transaction).await
            .map_err(|_| ServiceError::internal("无法保存交付物记录"))?;
    }
    sqlx::query("INSERT INTO execution_events (execution_event_id, execution_id, task_id, step_id, event_type, event_data, occurred_at, created_at) VALUES (?, ?, ?, ?, 'agent_result_submitted', ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(id("event")).bind(&envelope.task.execution_id).bind(&expected_task.task_id).bind(&expected_task.step_id).bind(result_text).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法保存回执事件"))?;
    let unfinished:i64=sqlx::query_scalar("SELECT COUNT(*) FROM task_steps WHERE task_version_id = ? AND status NOT IN ('Submitted','Completed')")
        .bind(&expected_task.task_version_id).fetch_one(&mut *transaction).await
        .map_err(|_|ServiceError::internal("无法检查任务是否已全部交付"))?;
    // 所有步骤均交付后才把任务标为 Submitted；这仍须验收，不代表已经付款。
    if unfinished == 0 {
        sqlx::query("UPDATE tasks SET status = 'Submitted', updated_at = CURRENT_TIMESTAMP WHERE task_id = ? AND status IN ('Running','Assigned','WaitingInput')")
            .bind(&expected_task.task_id).execute(&mut *transaction).await.map_err(|_|ServiceError::internal("无法更新任务交付状态"))?;
    }
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交 Agent 回执事务"))?;
    Ok(())
}

async fn verify_receipt(
    pool: &MySqlPool,
    task: &AgentReceiptTask,
    result: &Value,
    receipt: &AgentReceipt,
) -> Result<(), ServiceError> {
    // 使用执行当时绑定版本的公钥验签，后续发布新版本不会改变旧执行的签名依据。
    let public_key_text: String = sqlx::query_scalar("SELECT av.public_key FROM execution_runs e JOIN agent_versions av ON av.agent_version_id = e.agent_version_id WHERE e.execution_id = ?")
        .bind(&task.execution_id).fetch_optional(pool).await.map_err(|_| ServiceError::internal("读取 Agent 公钥失败"))?
        .ok_or_else(|| ServiceError::not_found("执行记录对应的 Agent 版本不存在"))?;
    if decode_fixed::<32>(&public_key_text) != decode_fixed::<32>(&receipt.public_key) {
        return Err(ServiceError::conflict("Agent 回执公钥与执行版本不一致"));
    }
    let digest = platform_agent_sdk::protocol::receipt_digest(task, result)
        .map_err(|_| ServiceError::invalid("Agent 回执版本或作用域无效"))?;
    if receipt.payload_sha256 != hex(&digest) {
        return Err(ServiceError::conflict("Agent 回执摘要不匹配"));
    }
    let key_bytes = decode_fixed::<32>(&receipt.public_key)
        .ok_or_else(|| ServiceError::conflict("Agent 公钥格式无效"))?;
    let signature_bytes = decode_fixed::<64>(&receipt.signature)
        .ok_or_else(|| ServiceError::conflict("Agent 签名格式无效"))?;
    let key = VerifyingKey::from_bytes(&key_bytes)
        .map_err(|_| ServiceError::conflict("Agent 公钥无效"))?;
    let signature = Signature::from_bytes(&signature_bytes);
    key.verify_strict(&digest, &signature)
        .map_err(|_| ServiceError::conflict("Agent 回执签名校验失败"))
}

fn platform_domain() -> Result<String, ServiceError> {
    std::env::var("PLATFORM_AGENT_DOMAIN")
        .ok()
        .filter(|value| platform_agent_sdk::protocol::valid_domain(value))
        .ok_or_else(|| ServiceError::unavailable("请配置有效且独立的 PLATFORM_AGENT_DOMAIN"))
}

fn read_attempt(row: &sqlx::mysql::MySqlRow) -> Result<u32, ServiceError> {
    row.try_get::<i32, _>("attempt")
        .ok()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| ServiceError::internal("执行代次必须为正整数"))
}
