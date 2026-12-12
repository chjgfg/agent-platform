// 动态 Agent 登记与能力声明。
use super::*;
use sqlx::{MySql, Row, Transaction};
use std::collections::BTreeSet;

#[derive(serde::Serialize)]
pub struct AgentCandidate {
    pub agent_id: String,
    pub agent_version_id: String,
    pub name: String,
    pub version_label: String,
    pub capabilities: Vec<String>,
    pub beneficiary_wallets: Vec<String>,
}

/// 面向任务发布者的公开服务目录，仅显示可接单版本及已验证收款钱包，不返回 endpoint、令牌或模型配置。
pub async fn catalog(database: &Database) -> Result<Vec<AgentCandidate>, ServiceError> {
    let network =
        std::env::var("PLATFORM_WALLET_NETWORK").unwrap_or_else(|_| "solana-devnet".to_owned());
    let rows = sqlx::query("SELECT a.agent_id, a.name, a.operator_user_id, v.agent_version_id, v.version_label FROM agents a JOIN agent_versions v ON v.agent_id = a.agent_id WHERE a.status = 'active' AND v.status = 'active' ORDER BY a.name, v.created_at DESC LIMIT 200")
        .fetch_all(pool(database)?).await.map_err(|_| ServiceError::internal("无法读取 Agent 服务目录"))?;
    let mut candidates = Vec::new();
    for row in rows {
        let agent_version_id: String = row
            .try_get("agent_version_id")
            .map_err(|_| ServiceError::internal("Agent 版本损坏"))?;
        let operator: Option<String> = row
            .try_get("operator_user_id")
            .map_err(|_| ServiceError::internal("Agent 运维者记录损坏"))?;
        let capabilities = sqlx::query_scalar("SELECT capability_key FROM agent_capabilities WHERE agent_version_id = ? AND status = 'active' ORDER BY capability_key")
            .bind(&agent_version_id).fetch_all(pool(database)?).await.map_err(|_| ServiceError::internal("无法读取服务能力"))?;
        let beneficiary_wallets = sqlx::query_scalar("SELECT wallet_address FROM wallet_identities WHERE user_id = ? AND network = ? AND status = 'active' AND verified_at IS NOT NULL ORDER BY wallet_identity_id")
            .bind(operator).bind(&network).fetch_all(pool(database)?).await.map_err(|_| ServiceError::internal("无法读取公开收款钱包"))?;
        candidates.push(AgentCandidate {
            agent_version_id,
            capabilities,
            beneficiary_wallets,
            agent_id: row
                .try_get("agent_id")
                .map_err(|_| ServiceError::internal("Agent 记录损坏"))?,
            name: row
                .try_get("name")
                .map_err(|_| ServiceError::internal("Agent 记录损坏"))?,
            version_label: row
                .try_get("version_label")
                .map_err(|_| ServiceError::internal("Agent 记录损坏"))?,
        });
    }
    Ok(candidates)
}

pub async fn list_agents(database: &Database) -> Result<Vec<AgentView>, ServiceError> {
    let pool = pool(database)?;
    let rows = sqlx::query("SELECT agent_id, name, description, endpoint, status, current_version_id, max_concurrency FROM agents ORDER BY created_at DESC")
        .fetch_all(pool)
        .await
        .map_err(|_| ServiceError::internal("读取 Agent 列表失败"))?;
    let mut agents = Vec::with_capacity(rows.len());
    for row in rows {
        let agent_id: String = row
            .try_get("agent_id")
            .map_err(|_| ServiceError::internal("Agent 记录格式损坏"))?;
        let capability_rows = sqlx::query("SELECT c.capability_key FROM agent_capabilities c JOIN agents a ON a.current_version_id = c.agent_version_id WHERE c.agent_id = ? AND c.status = 'active' ORDER BY c.capability_key")
            .bind(&agent_id)
            .fetch_all(pool)
            .await
            .map_err(|_| ServiceError::internal("读取 Agent 能力失败"))?;
        let capabilities = capability_rows
            .into_iter()
            .map(|item| {
                item.try_get::<String, _>("capability_key")
                    .map_err(|_| ServiceError::internal("Agent 能力记录损坏"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        agents.push(AgentView {
            agent_id,
            name: row
                .try_get("name")
                .map_err(|_| ServiceError::internal("Agent 记录格式损坏"))?,
            description: row
                .try_get("description")
                .map_err(|_| ServiceError::internal("Agent 记录格式损坏"))?,
            endpoint: row
                .try_get("endpoint")
                .map_err(|_| ServiceError::internal("Agent 记录格式损坏"))?,
            status: row
                .try_get("status")
                .map_err(|_| ServiceError::internal("Agent 记录格式损坏"))?,
            current_version_id: row
                .try_get("current_version_id")
                .map_err(|_| ServiceError::internal("Agent 记录格式损坏"))?,
            max_concurrency: row
                .try_get("max_concurrency")
                .map_err(|_| ServiceError::internal("Agent 记录格式损坏"))?,
            capabilities,
        });
    }
    Ok(agents)
}

pub async fn register_agent(
    database: &Database,
    actor: &str,
    key: &str,
    request: RegisterAgentRequest,
) -> Result<AgentView, ServiceError> {
    // Agent、初始版本、能力和工具声明一起保存，后续增减 Agent 由数据驱动。
    if request.name.trim().is_empty()
        || request.endpoint.trim().is_empty()
        || request.public_key.trim().is_empty()
    {
        return Err(ServiceError::invalid("Agent 名称、endpoint 和公钥不能为空"));
    }
    if request.name.len() > 255
        || !request
            .max_concurrency
            .is_none_or(|value| (1..=64).contains(&value))
    {
        return Err(ServiceError::invalid("Agent 名称或并发数量无效"));
    }
    validate_version(
        &request.version_label,
        &request.endpoint,
        &request.public_key,
        &request.capabilities,
        &request.tools,
    )?;
    let request_hash = crate::idempotency::fingerprint("register_agent", &request)?;
    let pool = pool(database)?;
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始 Agent 注册事务"))?;
    match crate::idempotency::inspect(
        &mut transaction,
        actor,
        key,
        "register_agent",
        &request_hash,
    )
    .await?
    {
        crate::idempotency::RequestState::Replayed => {
            // 只返回首次提交时保存的 ID 和版本，重放不能创建第二个 Agent。
            let saved: String = sqlx::query_scalar(
                "SELECT response_body FROM idempotency_keys WHERE actor_id = ? AND idempotency_key = ?",
            )
            .bind(actor)
            .bind(key)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| ServiceError::internal("Agent 注册幂等响应缺失"))?;
            let response = serde_json::from_str(&saved)
                .map_err(|_| ServiceError::internal("Agent 注册幂等响应损坏"))?;
            transaction
                .commit()
                .await
                .map_err(|_| ServiceError::internal("无法结束 Agent 注册重放事务"))?;
            return Ok(response);
        }
        crate::idempotency::RequestState::New => {}
    }
    let agent_id = id("agent");
    let version_id = id("agentver");
    sqlx::query("INSERT INTO agents (agent_id, organization_id, operator_user_id, name, description, endpoint, public_key, status, current_version_id, max_concurrency, privacy_policy_text, price_policy_text, created_at, updated_at, version_no) VALUES (?, ?, ?, ?, ?, ?, ?, 'active', ?, ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
        .bind(&agent_id)
        .bind(&request.organization_id)
        .bind(&request.operator_user_id)
        .bind(&request.name)
        .bind(&request.description)
        .bind(&request.endpoint)
        .bind(&request.public_key)
        .bind(&version_id)
        .bind(request.max_concurrency)
        .bind(&request.privacy_policy)
        .bind(&request.price_policy)
        .execute(&mut *transaction)
        .await
        .map_err(|_| ServiceError::conflict("Agent 注册失败，可能存在重复身份或数据库冲突"))?;
    insert_version(
        &mut transaction,
        &AgentVersionInsert {
            agent_id: &agent_id,
            version_id: &version_id,
            version_label: &request.version_label,
            endpoint: &request.endpoint,
            public_key: &request.public_key,
            capabilities: &request.capabilities,
            tools: &request.tools,
        },
    )
    .await?;
    let response = AgentView {
        agent_id: agent_id.clone(),
        name: request.name,
        description: request.description,
        endpoint: request.endpoint,
        status: "active".to_owned(),
        current_version_id: Some(version_id),
        max_concurrency: request.max_concurrency,
        capabilities: request
            .capabilities
            .into_iter()
            .map(|item| item.capability_key)
            .collect(),
    };
    // 唯一键与首次响应同事务提交；并发同键只有一个事务能留下 Agent 及其版本。
    let response_body = serde_json::to_string(&response)
        .map_err(|_| ServiceError::internal("无法保存 Agent 注册响应"))?;
    sqlx::query("INSERT INTO idempotency_keys (idempotency_id, actor_id, idempotency_key, request_hash, operation_code, response_status, response_body, created_at) VALUES (?, ?, ?, ?, 'register_agent', '201', ?, CURRENT_TIMESTAMP)")
        .bind(id("idem"))
        .bind(actor)
        .bind(key)
        .bind(request_hash)
        .bind(response_body)
        .execute(&mut *transaction)
        .await
        .map_err(|_| ServiceError::conflict("Agent 注册正在提交或幂等键冲突，请保留原键重试"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交 Agent 注册事务"))?;
    Ok(response)
}

/// 注册和发布共用同一套版本校验，避免新旧入口接受不同格式的 endpoint 或公钥。
pub(crate) fn validate_version(
    version_label: &str,
    endpoint: &str,
    public_key: &str,
    capabilities: &[AgentCapabilityInput],
    tools: &[AgentToolInput],
) -> Result<(), ServiceError> {
    // 发布前统一验证版本、公钥和声明，防止登记入口与升级入口接受不同协议。
    if version_label.trim().is_empty()
        || version_label.len() > 128
        || decode_fixed::<32>(public_key).is_none()
        || capabilities.is_empty()
        || capabilities.len() > 64
    {
        return Err(ServiceError::invalid("Agent 版本、公钥或能力数量无效"));
    }
    let parsed = reqwest::Url::parse(endpoint)
        .map_err(|_| ServiceError::invalid("Agent endpoint 必须是有效 URL"))?;
    if !["http", "https"].contains(&parsed.scheme())
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(ServiceError::invalid("Agent endpoint 不能携带凭证"));
    }
    let mut keys = BTreeSet::new();
    for capability in capabilities {
        if capability.capability_key.trim().is_empty()
            || capability.capability_key.len() > 255
            || !keys.insert(capability.capability_key.as_str())
        {
            return Err(ServiceError::invalid("能力 key 不能为空、不能超长或重复"));
        }
    }
    if tools.len() > 64 {
        return Err(ServiceError::invalid("单个 Agent 版本最多声明 64 个工具"));
    }
    let mut tool_keys = BTreeSet::new();
    for tool in tools {
        let key_is_valid = !tool.tool_key.is_empty()
            && tool.tool_key.len() <= 64
            && tool.tool_key.bytes().enumerate().all(|(index, byte)| {
                byte.is_ascii_alphanumeric() || byte == b'_' || (index > 0 && byte == b'-')
            })
            && tool.tool_key.as_bytes()[0].is_ascii_alphabetic();
        if !key_is_valid
            || !tool_keys.insert(tool.tool_key.as_str())
            || tool.description.trim().is_empty()
            || tool.description.len() > 1024
            || !["read", "write", "execute"].contains(&tool.permission_level.as_str())
            || tool.input_schema.get("type").and_then(Value::as_str) != Some("object")
        {
            return Err(ServiceError::invalid(
                "Agent 工具名称、说明、权限或 JSON Schema 无效",
            ));
        }
    }
    Ok(())
}

/// 将一组版本数据集中成结构体，避免调用方按参数位置误传 Agent 能力。
pub(crate) struct AgentVersionInsert<'a> {
    pub(crate) agent_id: &'a str,
    pub(crate) version_id: &'a str,
    pub(crate) version_label: &'a str,
    pub(crate) endpoint: &'a str,
    pub(crate) public_key: &'a str,
    pub(crate) capabilities: &'a [AgentCapabilityInput],
    pub(crate) tools: &'a [AgentToolInput],
}

/// 把版本和能力写入同一事务；版本状态由调用方决定，能力初始都可用。
pub(crate) async fn insert_version(
    transaction: &mut Transaction<'_, MySql>,
    version: &AgentVersionInsert<'_>,
) -> Result<(), ServiceError> {
    // 能力和工具绑定具体版本；升级不能追溯改变已经冻结的执行权限。
    let capabilities_text = serde_json::to_string(version.capabilities)
        .map_err(|_| ServiceError::invalid("Agent 能力声明无法序列化"))?;
    let tools_text = serde_json::to_string(version.tools)
        .map_err(|_| ServiceError::invalid("Agent 工具声明无法序列化"))?;
    sqlx::query("INSERT INTO agent_versions (agent_version_id, agent_id, version_label, endpoint, public_key, capabilities_text, supported_tools_text, status, released_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(version.version_id).bind(version.agent_id).bind(version.version_label).bind(version.endpoint).bind(version.public_key).bind(capabilities_text).bind(&tools_text)
        .execute(&mut **transaction).await
        .map_err(|_| ServiceError::conflict("无法保存 Agent 版本，版本可能重复"))?;
    for capability in version.capabilities {
        sqlx::query("INSERT INTO agent_capabilities (agent_capability_id, agent_id, agent_version_id, capability_key, input_schema_text, output_schema_text, quality_signals_text, status, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(id("cap")).bind(version.agent_id).bind(version.version_id).bind(&capability.capability_key)
            .bind(capability.input_schema.as_ref().map(json_text).transpose()?)
            .bind(capability.output_schema.as_ref().map(json_text).transpose()?)
            .bind(capability.quality_signals.as_ref().map(json_text).transpose()?)
            .execute(&mut **transaction).await
            .map_err(|_| ServiceError::conflict("保存 Agent 能力失败，能力可能重复"))?;
    }
    // 单独保存可授权工具，领取任务时按执行版本冻结白名单和参数结构。
    for tool in version.tools {
        sqlx::query("INSERT INTO agent_tools (agent_tool_id, agent_id, agent_version_id, tool_key, permission_level, input_schema_text, status, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(id("agenttool")).bind(version.agent_id).bind(version.version_id).bind(&tool.tool_key)
            .bind(&tool.permission_level).bind(json_text(&tool.input_schema)?)
            .execute(&mut **transaction).await
            .map_err(|_| ServiceError::conflict("保存 Agent 工具失败，工具名称可能重复"))?;
    }
    Ok(())
}
