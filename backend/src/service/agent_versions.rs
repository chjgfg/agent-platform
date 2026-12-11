//! Agent 版本只追加、不覆盖；目录版本与已冻结任务的执行版本分别维护。
use super::*;
use sqlx::{MySql, Row, Transaction};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishAgentVersionRequest {
    pub expected_current_version_id: String,
    pub version_label: String,
    pub endpoint: String,
    pub public_key: String,
    pub capabilities: Vec<AgentCapabilityInput>,
    /// 新版本的工具白名单和参数结构，发布后不可被旧任务追溯修改。
    #[serde(default)]
    pub tools: Vec<AgentToolInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentVersionView {
    pub agent_version_id: String,
    pub agent_id: String,
    pub version_label: String,
    pub endpoint: String,
    pub public_key: String,
    pub capabilities: Vec<AgentCapabilityInput>,
    pub tools: Vec<AgentToolInput>,
    pub status: String,
    pub is_current: bool,
}

pub async fn list_agent_versions(
    database: &Database,
    agent_id: &str,
) -> Result<Vec<AgentVersionView>, ServiceError> {
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    // 在同一个读取事务内取得指针与历史，避免页面把刚切换的指针配上旧列表。
    let current: Option<Option<String>> =
        sqlx::query_scalar("SELECT current_version_id FROM agents WHERE agent_id = ? FOR SHARE")
            .bind(agent_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    let current = current.ok_or_else(|| ServiceError::not_found("Agent 不存在"))?;
    let rows = sqlx::query(
        "SELECT agent_version_id, agent_id, version_label, endpoint, public_key, capabilities_text, supported_tools_text, status FROM agent_versions WHERE agent_id = ? ORDER BY created_at DESC, agent_version_id DESC",
    ).bind(agent_id).fetch_all(&mut *transaction).await.map_err(|_| failed())?;
    let versions = rows
        .iter()
        .map(|row| {
            let version_id: String = row.try_get("agent_version_id").map_err(|_| failed())?;
            let text: Option<String> = row.try_get("capabilities_text").map_err(|_| failed())?;
            let tools_text: Option<String> =
                row.try_get("supported_tools_text").map_err(|_| failed())?;
            Ok(AgentVersionView {
                is_current: current.as_deref() == Some(version_id.as_str()),
                agent_version_id: version_id,
                agent_id: row.try_get("agent_id").map_err(|_| failed())?,
                version_label: row.try_get("version_label").map_err(|_| failed())?,
                endpoint: row.try_get("endpoint").map_err(|_| failed())?,
                public_key: row.try_get("public_key").map_err(|_| failed())?,
                capabilities: serde_json::from_str(text.as_deref().unwrap_or("[]"))
                    .map_err(|_| failed())?,
                tools: serde_json::from_str(tools_text.as_deref().unwrap_or("[]"))
                    .map_err(|_| failed())?,
                status: row.try_get("status").map_err(|_| failed())?,
            })
        })
        .collect::<Result<Vec<_>, ServiceError>>()?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(versions)
}

pub async fn publish_agent_version(
    database: &Database,
    agent_id: &str,
    actor: &str,
    key: &str,
    request: PublishAgentVersionRequest,
) -> Result<AgentVersionView, ServiceError> {
    // 先验证声明，再锁 Agent 检查旧指针；成功发布后仍保留旧版本用于原任务收尾。
    agents::validate_version(
        &request.version_label,
        &request.endpoint,
        &request.public_key,
        &request.capabilities,
        &request.tools,
    )?;
    let hash = crate::idempotency::fingerprint(agent_id, &request)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    // 发布、暂停和调度都锁 Agent 行；同一身份的两次并发发布只能依次发生。
    let row =
        sqlx::query("SELECT current_version_id, status FROM agents WHERE agent_id = ? FOR UPDATE")
            .bind(agent_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| failed())?
            .ok_or_else(|| ServiceError::not_found("Agent 不存在"))?;
    match crate::idempotency::inspect(&mut transaction, actor, key, "publish_agent_version", &hash)
        .await?
    {
        crate::idempotency::RequestState::Replayed => {
            // 响应丢失后返回原发布结果，即使此后又发布了其他版本，也不再移动指针。
            let saved: String = sqlx::query_scalar(
                "SELECT response_body FROM idempotency_keys WHERE actor_id = ? AND idempotency_key = ?",
            ).bind(actor).bind(key).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
            return serde_json::from_str(&saved).map_err(|_| failed());
        }
        crate::idempotency::RequestState::New => {}
    }
    let current: Option<String> = row.try_get("current_version_id").map_err(|_| failed())?;
    if current.as_deref() != Some(request.expected_current_version_id.as_str()) {
        return Err(ServiceError::conflict(
            "当前 Agent 版本已变化，请刷新后再发布",
        ));
    }
    let status: String = row.try_get("status").map_err(|_| failed())?;
    if !["active", "paused"].contains(&status.as_str()) {
        return Err(ServiceError::conflict("当前 Agent 状态不允许发布版本"));
    }
    let duplicate: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM agent_versions WHERE agent_id = ? AND version_label = ?",
    )
    .bind(agent_id)
    .bind(&request.version_label)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|_| failed())?;
    // 版本标签不可复用，历史公钥、能力和工具权限才能长期对应原执行证据。
    if duplicate != 0 {
        return Err(ServiceError::conflict("版本标签已经使用，历史版本不可覆盖"));
    }

    let version_id = id("agentver");
    agents::insert_version(
        &mut transaction,
        &agents::AgentVersionInsert {
            agent_id,
            version_id: &version_id,
            version_label: &request.version_label,
            endpoint: &request.endpoint,
            public_key: &request.public_key,
            capabilities: &request.capabilities,
            tools: &request.tools,
        },
    )
    .await?;
    // draining 保留旧公钥和能力。新资金绑定只能选择当前 active，旧资金绑定仍可调度。
    let changed = sqlx::query(
        "UPDATE agent_versions SET status = 'draining', retired_at = CURRENT_TIMESTAMP WHERE agent_version_id = ? AND agent_id = ? AND status = 'active'",
    ).bind(&request.expected_current_version_id).bind(agent_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    if changed.rows_affected() != 1 {
        return Err(ServiceError::conflict("旧版本状态不允许切换"));
    }
    sqlx::query(
        "UPDATE agents SET current_version_id = ?, endpoint = ?, public_key = ?, updated_at = CURRENT_TIMESTAMP WHERE agent_id = ?",
    ).bind(&version_id).bind(&request.endpoint).bind(&request.public_key).bind(agent_id)
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    let response = AgentVersionView {
        agent_version_id: version_id,
        agent_id: agent_id.to_owned(),
        version_label: request.version_label,
        endpoint: request.endpoint,
        public_key: request.public_key,
        capabilities: request.capabilities,
        tools: request.tools,
        status: "active".to_owned(),
        is_current: true,
    };
    remember(&mut transaction, actor, key, &hash, &response).await?;
    sqlx::query(
        "INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, details_text, created_at) VALUES (?, ?, 'user', 'agent_version_published', 'agent', ?, ?, CURRENT_TIMESTAMP)",
    ).bind(id("audit")).bind(actor).bind(agent_id)
        .bind(serde_json::json!({"previous_version_id":request.expected_current_version_id,
            "agent_version_id":response.agent_version_id}).to_string())
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(response)
}

async fn remember(
    transaction: &mut Transaction<'_, MySql>,
    actor: &str,
    key: &str,
    hash: &str,
    response: &AgentVersionView,
) -> Result<(), ServiceError> {
    let body = serde_json::to_string(response).map_err(|_| failed())?;
    sqlx::query(
        "INSERT INTO idempotency_keys (idempotency_id, actor_id, idempotency_key, request_hash, operation_code, response_status, response_body, created_at) VALUES (?, ?, ?, ?, 'publish_agent_version', '201', ?, CURRENT_TIMESTAMP)",
    ).bind(id("idem")).bind(actor).bind(key).bind(hash).bind(body)
        .execute(&mut **transaction).await.map_err(|_| ServiceError::conflict("发布请求正在提交或幂等键冲突，请保留原键核对"))?;
    Ok(())
}

fn failed() -> ServiceError {
    ServiceError::internal("Agent 版本记录读写失败")
}
