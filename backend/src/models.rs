use std::{format, time::Duration};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;

pub mod catalog;
mod history;
pub use history::{CallLookup, HistoryQuery, ModelCallPage, list_calls, lookup_call};
mod reconciliation;
pub use reconciliation::{ReconcileRequest, ReconciliationRecord, get_reconciliation, reconcile};
mod recovery;
pub use recovery::{RecoveryReport, recover_expired_calls};

const ADDRESS_TIMEOUT: Duration = Duration::from_secs(10);
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(120);
// 调整传输超时时必须同时复审恢复窗口，不能让正常请求先被扫描结束。
const _: () = assert!(
    recovery::RECOVERY_AGE_SECONDS > ADDRESS_TIMEOUT.as_secs() + UPSTREAM_TIMEOUT.as_secs()
);

use crate::{
    amount::{Amount, read_database_amount},
    database::Database,
    secrets,
    service::{ServiceError, id, pool},
};

#[derive(Serialize, Deserialize)]
pub struct ModelPolicy {
    pub candidates: Vec<ModelCandidate>,
}

#[derive(Serialize, Deserialize)]
pub struct ModelCandidate {
    pub channel_id: String,
    pub model_name: String,
    /// 按任务预算的最小计费单位设置单次预留上限。
    pub max_cost: String,
}

pub async fn put_policy(
    database: &Database,
    agent_id: &str,
    policy: ModelPolicy,
) -> Result<(), ServiceError> {
    if policy.candidates.is_empty() || policy.candidates.len() > 16 {
        return Err(ServiceError::invalid("模型候选数量必须在 1 到 16 之间"));
    }
    let pool = pool(database)?;
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始策略事务"))?;
    let exists: Option<String> =
        sqlx::query_scalar("SELECT agent_id FROM agents WHERE agent_id = ? FOR UPDATE")
            .bind(agent_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| ServiceError::internal("无法检查 Agent"))?;
    if exists.is_none() {
        return Err(ServiceError::not_found("Agent 不存在"));
    }
    sqlx::query("UPDATE agent_model_policies SET status = 'retired', updated_at = CURRENT_TIMESTAMP WHERE agent_id = ? AND status = 'active'")
        .bind(agent_id).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法停用旧模型策略"))?;
    let policy_id = id("policy");
    sqlx::query("INSERT INTO agent_model_policies (policy_id, agent_id, name, selection_mode, task_override_allowed, status, created_at, updated_at, version_no) VALUES (?, ?, '默认策略', 'priority', 0, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
        .bind(&policy_id).bind(agent_id).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法保存模型策略"))?;
    for (priority, candidate) in policy.candidates.iter().enumerate() {
        if candidate.model_name.trim().is_empty() {
            return Err(ServiceError::invalid("候选模型名称不能为空"));
        }
        if Amount::parse(&candidate.max_cost)?.value() == 0 {
            return Err(ServiceError::invalid("单次费用预留必须大于零"));
        }
        let channel: Option<String> = sqlx::query_scalar(
            "SELECT channel_id FROM model_channels WHERE channel_id = ? AND status = 'active'",
        )
        .bind(&candidate.channel_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| ServiceError::internal("无法检查候选渠道"))?;
        if channel.is_none() {
            return Err(ServiceError::not_found("候选渠道不存在或已停用"));
        }
        // 策略只能引用已登记且启用的精确模型名；不再把拼错名称留到供应商扣费阶段。
        catalog::require_for_call(
            &mut transaction,
            &candidate.channel_id,
            &candidate.model_name,
            1,
            false,
        )
        .await?;
        sqlx::query("INSERT INTO agent_model_policy_candidates (candidate_id, policy_id, channel_id, model_name, priority_no, max_cost_text, status, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(id("candidate")).bind(&policy_id).bind(&candidate.channel_id).bind(&candidate.model_name)
            .bind(priority as i32).bind(&candidate.max_cost).execute(&mut *transaction).await
            .map_err(|_| ServiceError::internal("无法保存模型候选"))?;
    }
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交模型策略事务"))?;
    Ok(())
}

pub async fn get_policy(database: &Database, agent_id: &str) -> Result<ModelPolicy, ServiceError> {
    let rows = sqlx::query("SELECT c.channel_id, c.model_name, c.max_cost_text FROM agent_model_policy_candidates c JOIN agent_model_policies p ON p.policy_id = c.policy_id WHERE p.agent_id = ? AND p.status = 'active' AND c.status = 'active' ORDER BY c.priority_no")
        .bind(agent_id).fetch_all(pool(database)?).await.map_err(|_| ServiceError::internal("无法读取模型策略"))?;
    let candidates = rows
        .into_iter()
        .map(|row| {
            Ok(ModelCandidate {
                channel_id: row
                    .try_get("channel_id")
                    .map_err(|_| ServiceError::internal("模型策略损坏"))?,
                model_name: row
                    .try_get("model_name")
                    .map_err(|_| ServiceError::internal("模型策略损坏"))?,
                max_cost: row
                    .try_get("max_cost_text")
                    .map_err(|_| ServiceError::internal("模型策略损坏"))?,
            })
        })
        .collect::<Result<_, ServiceError>>()?;
    Ok(ModelPolicy { candidates })
}

#[derive(Deserialize)]
pub struct ChatRequest {
    pub execution_id: String,
    pub request_id: String,
    pub messages: Vec<platform_agent_sdk::ChatMessage>,
    /// Agent 只可声明当前执行输入快照批准的工具。
    #[serde(default)]
    pub tools: Vec<Value>,
    pub max_output_tokens: u32,
}

/// 一个调用只发送给一个渠道。超时属于未知结果，不能立刻换渠道而重复计费或执行工具。
pub async fn chat(
    database: &Database,
    agent_id: &str,
    agent_version_id: Option<&str>,
    request: ChatRequest,
) -> Result<platform_agent_sdk::ModelResponse, ServiceError> {
    if request.request_id.is_empty()
        || request.request_id.len() > 128
        || request.messages.is_empty()
        || request.max_output_tokens == 0
        || request.max_output_tokens > 65536
    {
        return Err(ServiceError::invalid("模型调用标识、消息或输出上限无效"));
    }
    crate::service::check_execution_owner(database, &request.execution_id, agent_id).await?;
    let pool = pool(database)?;
    let context = sqlx::query("SELECT e.task_id, e.task_version_id, e.step_id, e.status, t.privacy_policy_text FROM execution_runs e JOIN tasks t ON t.task_id = e.task_id WHERE e.execution_id = ?")
        .bind(&request.execution_id).fetch_one(pool).await.map_err(|_| ServiceError::internal("无法读取模型调用上下文"))?;
    let execution_status: String = context
        .try_get("status")
        .map_err(|_| ServiceError::internal("执行状态损坏"))?;
    if execution_status != "Running" {
        return Err(ServiceError::conflict("只有运行中的执行允许调用模型"));
    }
    if !request.tools.is_empty() {
        let manifest_text: String = sqlx::query_scalar(
            "SELECT manifest_text FROM execution_input_snapshots WHERE execution_id = ?",
        )
        .bind(&request.execution_id)
        .fetch_optional(pool)
        .await
        .map_err(|_| ServiceError::internal("无法读取执行工具授权快照"))?
        .ok_or_else(|| ServiceError::conflict("执行缺少冻结的输入授权快照"))?;
        let manifest: platform_agent_sdk::protocol::InputManifest =
            serde_json::from_str(&manifest_text)
                .map_err(|_| ServiceError::internal("执行授权快照格式损坏"))?;
        validate_requested_tools(&request.tools, &manifest.tool_permissions)?;
    }
    let privacy: Option<String> = context
        .try_get("privacy_policy_text")
        .map_err(|_| ServiceError::internal("隐私规则损坏"))?;
    let private_data = privacy.as_deref() != Some("public");
    // 只把当前已经生效的凭证纳入候选；过期 Key 不能挡住同一 Agent 的备用渠道。
    let selected = sqlx::query("SELECT p.policy_id, c.channel_id, c.model_name, c.max_cost_text, h.base_url FROM agent_model_policies p JOIN agent_model_policy_candidates c ON c.policy_id = p.policy_id JOIN model_channels h ON h.channel_id = c.channel_id JOIN model_channel_models m ON m.channel_id = c.channel_id AND BINARY m.model_name = BINARY c.model_name WHERE p.agent_id = ? AND p.status = 'active' AND c.status = 'active' AND h.status = 'active' AND h.protocol_type = 'openai_chat' AND h.health_status <> 'unhealthy' AND m.status = 'active' AND m.max_output_tokens >= ? AND (? = 0 OR m.tool_calling = 1) AND (? = 0 OR h.allow_private_data = 1) AND EXISTS (SELECT 1 FROM model_credentials k WHERE k.channel_id = h.channel_id AND k.status = 'active' AND k.revoked_at IS NULL AND (k.valid_from IS NULL OR k.valid_from <= CURRENT_TIMESTAMP) AND (k.valid_until IS NULL OR k.valid_until > CURRENT_TIMESTAMP)) ORDER BY c.priority_no LIMIT 1")
        .bind(agent_id).bind(request.max_output_tokens).bind(i32::from(!request.tools.is_empty())).bind(if private_data {1} else {0}).fetch_optional(pool).await
        .map_err(|_| ServiceError::internal("无法选择模型渠道"))?
        .ok_or_else(|| ServiceError::conflict("没有满足策略、隐私和模型能力要求的渠道"))?;
    let channel_id: String = selected
        .try_get("channel_id")
        .map_err(|_| ServiceError::internal("渠道记录损坏"))?;
    let model: String = selected
        .try_get("model_name")
        .map_err(|_| ServiceError::internal("模型名称损坏"))?;
    let policy_id: String = selected
        .try_get("policy_id")
        .map_err(|_| ServiceError::internal("策略记录损坏"))?;
    let max_cost: String = selected
        .try_get("max_cost_text")
        .map_err(|_| ServiceError::internal("调用上限损坏"))?;
    let reserve = Amount::parse(&max_cost)?;
    if reserve.value() == 0 {
        return Err(ServiceError::invalid("模型调用预留额度必须大于零"));
    }
    let base_url: String = selected
        .try_get("base_url")
        .map_err(|_| ServiceError::internal("渠道 URL 损坏"))?;
    let url = completion_url(&base_url)?;
    let credential = sqlx::query("SELECT credential_id, key_version, secret_ref, secret_ciphertext FROM model_credentials WHERE channel_id = ? AND status = 'active' AND revoked_at IS NULL AND (valid_from IS NULL OR valid_from <= CURRENT_TIMESTAMP) AND (valid_until IS NULL OR valid_until > CURRENT_TIMESTAMP) ORDER BY created_at DESC, credential_id DESC LIMIT 1")
        .bind(&channel_id).fetch_optional(pool).await.map_err(|_| ServiceError::internal("无法读取渠道凭证"))?
        .ok_or_else(|| ServiceError::conflict("渠道没有有效凭证"))?;
    let credential_id: String = credential
        .try_get("credential_id")
        .map_err(|_| ServiceError::internal("凭证记录损坏"))?;
    let reference: Option<String> = credential
        .try_get("secret_ref")
        .map_err(|_| ServiceError::internal("凭证记录损坏"))?;
    let encrypted: Option<String> = credential
        .try_get("secret_ciphertext")
        .map_err(|_| ServiceError::internal("凭证记录损坏"))?;
    let secret = match (reference, encrypted) {
        (Some(reference), None) => secrets::from_reference(&reference)?,
        (None, Some(encrypted)) => {
            secrets::decrypt(&encrypted, &format!("{channel_id}:{credential_id}"))?
        }
        _ => return Err(ServiceError::internal("凭证存储方式不唯一")),
    };
    let task_id: String = context
        .try_get("task_id")
        .map_err(|_| ServiceError::internal("任务记录损坏"))?;
    let task_version: String = context
        .try_get("task_version_id")
        .map_err(|_| ServiceError::internal("任务版本损坏"))?;
    let step_id: String = context
        .try_get("step_id")
        .map_err(|_| ServiceError::internal("步骤记录损坏"))?;
    let call_id = id("call");
    let selection_id = id("selection");
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始模型预算事务"))?;
    // 和交付共用状态门；检查与意图落库同事务，不能用取消心跳的传播延迟继续花钱。
    crate::execution::authorize_running_in_transaction(
        &mut transaction,
        &task_id,
        &request.execution_id,
        agent_id,
        agent_version_id,
    )
    .await?;
    let budget = sqlx::query("SELECT CAST(budget_total AS CHAR) AS budget_text, settlement_asset, status FROM tasks WHERE task_id = ? FOR UPDATE")
        .bind(&task_id).fetch_one(&mut *transaction).await.map_err(|_| ServiceError::internal("无法锁定任务预算"))?;
    let status: String = budget
        .try_get("status")
        .map_err(|_| ServiceError::internal("任务状态损坏"))?;
    if status != "Running" {
        return Err(ServiceError::conflict("任务当前不允许模型支出"));
    }
    crate::settlement::require_step_execution(&mut transaction, &task_version, &step_id).await?;
    // 选择和支出之间可能有人停用模型；同事务锁住能力记录后才允许登记意图。
    catalog::require_for_call(
        &mut transaction,
        &channel_id,
        &model,
        request.max_output_tokens,
        !request.tools.is_empty(),
    )
    .await?;
    let duplicate: Option<String> =
        sqlx::query_scalar("SELECT status FROM model_calls WHERE request_id = ?")
            .bind(&request.request_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| ServiceError::internal("无法检查模型请求幂等"))?;
    if duplicate.is_some() {
        return Err(ServiceError::conflict(
            "模型请求已登记，请查询调用记录，不要重复发送",
        ));
    }
    let total_text: String = budget
        .try_get("budget_text")
        .map_err(|_| ServiceError::internal("任务预算损坏"))?;
    let total = Amount::parse(&read_database_amount(&total_text)?)?;
    let reserved_text: String = sqlx::query_scalar("SELECT CAST(COALESCE(SUM(amount),0) AS CHAR) FROM budget_reservations WHERE task_id = ? AND status IN ('reserved','spent','unknown')")
        .bind(&task_id).fetch_one(&mut *transaction).await.map_err(|_| ServiceError::internal("无法累计预留预算"))?;
    let reserved = Amount::parse(&read_database_amount(&reserved_text)?)?;
    if reserved.checked_add(reserve)? > total {
        return Err(ServiceError::conflict("模型调用会超过任务预算"));
    }
    sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, step_id, execution_id, amount, currency_code, status, reason_code, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'reserved', 'model_call', CURRENT_TIMESTAMP)")
        .bind(&call_id).bind(&task_id).bind(&task_version).bind(&step_id).bind(&request.execution_id)
        .bind(&max_cost).bind("platform_units")
        .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法预留模型预算"))?;
    sqlx::query("INSERT INTO model_selections (selection_id, task_id, task_version_id, step_id, execution_id, agent_id, policy_id, channel_id, model_name, credential_id, credential_version, selection_reason, privacy_check, budget_check, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'policy_priority', 'passed', 'passed', 'selected', CURRENT_TIMESTAMP)")
        .bind(&selection_id).bind(&task_id).bind(&task_version).bind(&step_id).bind(&request.execution_id).bind(agent_id)
        .bind(policy_id).bind(&channel_id).bind(&model).bind(&credential_id)
        .bind(credential.try_get::<String,_>("key_version").map_err(|_| ServiceError::internal("凭证版本损坏"))?)
        .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法保存模型选择"))?;
    sqlx::query("INSERT INTO model_calls (call_id, selection_id, task_id, step_id, execution_id, agent_id, channel_id, model_name, request_id, status, usage_status, started_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', 'unknown', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(&call_id).bind(&selection_id).bind(&task_id).bind(&step_id).bind(&request.execution_id).bind(agent_id)
        .bind(&channel_id).bind(&model).bind(&request.request_id).execute(&mut *transaction).await
        .map_err(|_| ServiceError::conflict("模型调用已存在或保存失败"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交模型调用意图"))?;

    // 请求前重新解析并固定公网 DNS 结果，避免数据库里过期的域名解析转向内网。
    // 这一步失败时尚未发送请求，因此明确释放预算，不把它误记为上游结果未知。
    let http = match tokio::time::timeout(
        ADDRESS_TIMEOUT,
        crate::secure_url::client_for_public_https(&url, UPSTREAM_TIMEOUT),
    )
    .await
    {
        Ok(Ok(client)) => client,
        Ok(Err(error)) => {
            mark_not_sent(pool, &call_id, "channel_address_rejected").await?;
            return Err(error);
        }
        Err(_) => {
            // 安全客户端还未构造完成，没有调用发送；此分支可以确认未发生供应商请求。
            mark_not_sent(pool, &call_id, "channel_lookup_timeout").await?;
            return Err(ServiceError::unavailable(
                "模型渠道地址解析超时，请核对调用记录",
            ));
        }
    };
    let mut upstream_request = json!({
        "model": model, "messages": request.messages, "max_tokens": request.max_output_tokens, "stream": false,
    });
    if !request.tools.is_empty() {
        upstream_request["tools"] = Value::Array(request.tools.clone());
        upstream_request["tool_choice"] = json!("auto");
    }
    // DNS/线程暂停后复核持久状态；恢复 worker 已结束的调用不能继续正常发送。
    ensure_sendable(pool, &call_id).await?;
    let response = http
        .post(url)
        .bearer_auth(secret)
        .json(&upstream_request)
        .send()
        .await;
    let response = match response {
        Ok(response) if response.status().is_success() => response,
        _ => {
            mark_unknown(pool, &call_id, "upstream_unconfirmed").await?;
            return Err(ServiceError::unavailable(
                "模型调用结果未确认，已保留预算并停止自动重试",
            ));
        }
    };
    let value: Value = match response.json().await {
        Ok(value) => value,
        Err(_) => {
            mark_unknown(pool, &call_id, "invalid_upstream_response").await?;
            return Err(ServiceError::unavailable("模型返回不完整，调用待核对"));
        }
    };
    complete_upstream_response(
        pool,
        &call_id,
        value,
        &request.tools,
        request.request_id,
        max_cost,
    )
    .await
}

/// 只检查一次发送资格；过期不猜测此前副作用，按 unknown 保留预算。
async fn ensure_sendable(pool: &sqlx::MySqlPool, call_id: &str) -> Result<(), ServiceError> {
    let active: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM model_calls WHERE call_id = ? AND status = 'pending' AND finished_at IS NULL AND actual_cost IS NULL AND COALESCE(started_at, created_at) > DATE_SUB(CURRENT_TIMESTAMP, INTERVAL ? SECOND))")
        .bind(call_id).bind(recovery::RECOVERY_AGE_SECONDS).fetch_one(pool).await
        .map_err(|_| ServiceError::internal("无法复核模型发送资格，停止本次发送"))?;
    if !active {
        mark_unknown(pool, call_id, "model_send_window_closed").await?;
        return Err(ServiceError::conflict(
            "模型调用已结束或发送窗口已过期，请核对原记录",
        ));
    }
    Ok(())
}

/// HTTP 正文已解码之后统一落账；测试直接覆盖此边界，不放宽生产出站地址校验。
async fn complete_upstream_response(
    pool: &sqlx::MySqlPool,
    call_id: &str,
    value: Value,
    tools: &[Value],
    request_id: String,
    max_cost: String,
) -> Result<platform_agent_sdk::ModelResponse, ServiceError> {
    let Some(message) = value
        .pointer("/choices/0/message")
        .filter(|message| message.is_object())
    else {
        // 请求已经发出，缺少输出不能证明供应商没有扣费；必须收尾为待核对并保留预算。
        mark_unknown(pool, call_id, "missing_model_message").await?;
        return Err(ServiceError::unavailable(
            "模型响应缺少有效 message，调用待核对",
        ));
    };
    let content = message.get("content").and_then(Value::as_str).unwrap_or("");
    let tool_calls = match parse_tool_calls(message.get("tool_calls"), tools) {
        Ok(calls) => calls,
        Err(()) => {
            mark_unknown(pool, call_id, "invalid_tool_call").await?;
            return Err(ServiceError::conflict("模型返回了无效或未授权的工具调用"));
        }
    };
    if content.is_empty() && tool_calls.is_empty() {
        mark_unknown(pool, call_id, "unsupported_model_output").await?;
        return Err(ServiceError::conflict("模型未返回文本或工具调用"));
    }
    let input_tokens = value
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64);
    let output_tokens = value
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64);
    // 只收尾仍在途的原请求；迟到或重复输出不能覆盖人工核对及已经终结的记录。
    let updated = sqlx::query("UPDATE model_calls SET status = 'completed', input_tokens = ?, output_tokens = ?, usage_status = 'pending_reconciliation', finished_at = CURRENT_TIMESTAMP WHERE call_id = ? AND status = 'pending' AND finished_at IS NULL AND actual_cost IS NULL AND COALESCE(started_at, created_at) > DATE_SUB(CURRENT_TIMESTAMP, INTERVAL ? SECOND)")
        .bind(input_tokens.and_then(|value| i64::try_from(value).ok())).bind(output_tokens.and_then(|value| i64::try_from(value).ok()))
        .bind(call_id).bind(recovery::RECOVERY_AGE_SECONDS).execute(pool).await.map_err(|_| ServiceError::internal("模型已返回但账本更新失败，请核对调用记录"))?;
    if updated.rows_affected() != 1 {
        mark_unknown(pool, call_id, "model_response_window_closed").await?;
        return Err(ServiceError::conflict("模型调用已经结束，请查询原记录核对"));
    }
    // token 用量不等于已核实费用，预留额保持不释放，后续对账后才允许退款。
    Ok(platform_agent_sdk::ModelResponse {
        content: content.to_owned(),
        request_id,
        tool_calls,
        usage: platform_agent_sdk::UsageSummary {
            input_tokens,
            output_tokens,
            estimated_cost: Some(max_cost),
            usage_status: "pending_reconciliation".to_owned(),
        },
    })
}

/// 校验 Agent 发送给模型的工具声明与本次执行已冻结的数据库授权完全一致。
fn validate_requested_tools(
    tools: &[Value],
    permissions: &[platform_agent_sdk::ToolPermission],
) -> Result<(), ServiceError> {
    if tools.len() > 64 {
        return Err(ServiceError::invalid("单次模型调用的工具数量超过上限"));
    }
    let mut names = std::collections::BTreeSet::new();
    for tool in tools {
        let function = tool
            .get("function")
            .ok_or_else(|| ServiceError::invalid("工具声明缺少 function"))?;
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| ServiceError::invalid("工具声明缺少名称"))?;
        let description = function
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        let schema = function
            .get("parameters")
            .ok_or_else(|| ServiceError::invalid("工具声明缺少参数结构"))?;
        let matching = permissions
            .iter()
            .filter(|permission| permission.tool_key == name)
            .collect::<Vec<_>>();
        if name.is_empty()
            || name.len() > 64
            || !names.insert(name.to_owned())
            || description.len() > 1024
            || schema.get("type").and_then(Value::as_str) != Some("object")
            || matching.len() != 1
            || matching[0].input_schema != *schema
        {
            return Err(ServiceError::forbidden(
                "工具未获授权或参数结构与任务快照不同",
            ));
        }
    }
    Ok(())
}

/// 只把上游返回且本轮已授权的函数调用交给 Agent SDK。
fn parse_tool_calls(
    value: Option<&Value>,
    requested_tools: &[Value],
) -> Result<Vec<platform_agent_sdk::ModelToolCall>, ()> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    // OpenAI 兼容渠道可能显式返回 null；它与省略字段都表示本轮没有工具调用。
    if value.is_null() {
        return Ok(Vec::new());
    }
    let items = value.as_array().ok_or(())?;
    if items.len() > 8 {
        return Err(());
    }
    let allowed_names = requested_tools
        .iter()
        .filter_map(|tool| tool.pointer("/function/name").and_then(Value::as_str))
        .collect::<std::collections::BTreeSet<_>>();
    let mut ids = std::collections::BTreeSet::new();
    items
        .iter()
        .map(|item| {
            if item.get("type").and_then(Value::as_str) != Some("function") {
                return Err(());
            }
            let id = item.get("id").and_then(Value::as_str).ok_or(())?;
            let function = item.get("function").ok_or(())?;
            let name = function.get("name").and_then(Value::as_str).ok_or(())?;
            let arguments = function
                .get("arguments")
                .and_then(Value::as_str)
                .ok_or(())?;
            if id.is_empty()
                || id.len() > 128
                || !ids.insert(id)
                || !allowed_names.contains(name)
                || arguments.len() > 65536
                || serde_json::from_str::<Value>(arguments).is_err()
            {
                return Err(());
            }
            Ok(platform_agent_sdk::ModelToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                arguments: arguments.to_owned(),
            })
        })
        .collect()
}

async fn mark_unknown(
    pool: &sqlx::MySqlPool,
    call_id: &str,
    code: &str,
) -> Result<(), ServiceError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法记录未知模型调用"))?;
    let updated = sqlx::query("UPDATE model_calls SET status = 'unknown', error_code = ?, finished_at = CURRENT_TIMESTAMP WHERE call_id = ? AND status = 'pending' AND actual_cost IS NULL")
        .bind(code).bind(call_id).execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法记录调用状态"))?;
    if updated.rows_affected() == 0 {
        // 另一条终结分支已经生效；不能把已记实际支出的预算重新变成 unknown。
        return Ok(());
    }
    sqlx::query("UPDATE budget_reservations SET status = 'unknown' WHERE reservation_id = ?")
        .bind(call_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| ServiceError::internal("无法保留未知调用预算"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交未知调用事务"))?;
    Ok(())
}

/// 只用于确认 HTTP 请求尚未发送的失败；释放预留并留下可审计的失败记录。
async fn mark_not_sent(
    pool: &sqlx::MySqlPool,
    call_id: &str,
    code: &str,
) -> Result<(), ServiceError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法记录未发送的模型调用"))?;
    let updated = sqlx::query("UPDATE model_calls SET status = 'failed', usage_status = 'not_applicable', error_code = ?, error_text = '请求发送前被安全校验拒绝', finished_at = CURRENT_TIMESTAMP WHERE call_id = ? AND status = 'pending' AND actual_cost IS NULL")
        .bind(code)
        .bind(call_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| ServiceError::internal("无法记录模型调用失败"))?;
    if updated.rows_affected() == 0 {
        return Ok(());
    }
    sqlx::query("UPDATE budget_reservations SET status = 'released', released_at = CURRENT_TIMESTAMP WHERE reservation_id = ? AND status = 'reserved'")
        .bind(call_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| ServiceError::internal("无法释放未使用的模型预算"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交未发送调用的释放事务"))?;
    Ok(())
}

fn completion_url(base: &str) -> Result<Url, ServiceError> {
    let url = Url::parse(&format!("{}/chat/completions", base.trim_end_matches('/')))
        .map_err(|_| ServiceError::invalid("渠道 URL 无效"))?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ServiceError::invalid(
            "渠道 URL 只允许 HTTPS，且不能包含用户凭证、查询参数或片段",
        ));
    }
    Ok(url)
}

#[cfg(test)]
mod tool_request_tests {
    use super::{parse_tool_calls, validate_requested_tools};
    use platform_agent_sdk::ToolPermission;
    use serde_json::json;

    fn permission() -> ToolPermission {
        ToolPermission {
            tool_key: "word_count".to_owned(),
            permission_level: "read".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"],
                "additionalProperties": false
            }),
        }
    }

    fn declaration() -> serde_json::Value {
        json!({
            "type": "function",
            "function": {
                "name": "word_count",
                "description": "统计文本词数",
                "parameters": permission().input_schema
            }
        })
    }

    #[test]
    fn only_exact_task_authorized_tool_declarations_are_forwarded() {
        let allowed = vec![declaration()];
        assert!(validate_requested_tools(&allowed, &[permission()]).is_ok());

        let mut changed_schema = declaration();
        changed_schema["function"]["parameters"]["required"] = json!([]);
        assert!(validate_requested_tools(&[changed_schema], &[permission()]).is_err());

        let mut unknown_tool = declaration();
        unknown_tool["function"]["name"] = json!("shell");
        assert!(validate_requested_tools(&[unknown_tool], &[permission()]).is_err());
    }

    #[test]
    fn upstream_tool_calls_must_match_the_forwarded_allowlist() {
        let allowed = vec![declaration()];
        let response = json!([{
            "id": "call_1",
            "type": "function",
            "function": { "name": "word_count", "arguments": "{\"text\":\"hello\"}" }
        }]);
        assert_eq!(
            parse_tool_calls(Some(&response), &allowed).unwrap().len(),
            1
        );

        let unapproved = json!([{
            "id": "call_2",
            "type": "function",
            "function": { "name": "shell", "arguments": "{}" }
        }]);
        assert!(parse_tool_calls(Some(&unapproved), &allowed).is_err());
    }
}

#[cfg(test)]
#[path = "model_response_tests.rs"]
mod response_tests;
