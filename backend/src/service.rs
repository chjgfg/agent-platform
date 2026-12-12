use std::{fmt, format, write};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::MySqlPool;
use uuid::Uuid;

use crate::{database::Database, task_state::TaskStatus};

/// 业务服务错误只暴露稳定 code，不把 MySQL 驱动细节返回给浏览器或 Agent。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceError {
    pub code: &'static str,
    pub message: String,
}

impl ServiceError {
    pub(crate) fn forbidden(message: &str) -> Self {
        Self {
            code: "forbidden",
            message: message.to_owned(),
        }
    }

    pub(crate) fn unauthorized(message: &str) -> Self {
        Self {
            code: "unauthorized",
            message: message.to_owned(),
        }
    }

    pub(crate) fn unavailable(message: &str) -> Self {
        Self {
            code: "database_unavailable",
            message: message.to_owned(),
        }
    }

    pub(crate) fn invalid(message: &str) -> Self {
        Self {
            code: "invalid_argument",
            message: message.to_owned(),
        }
    }

    pub(crate) fn not_found(message: &str) -> Self {
        Self {
            code: "not_found",
            message: message.to_owned(),
        }
    }

    pub(crate) fn conflict(message: &str) -> Self {
        Self {
            code: "conflict",
            message: message.to_owned(),
        }
    }

    pub(crate) fn internal(message: &str) -> Self {
        Self {
            code: "internal_error",
            message: message.to_owned(),
        }
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for ServiceError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterAgentRequest {
    pub organization_id: Option<String>,
    pub operator_user_id: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub endpoint: String,
    pub public_key: String,
    pub max_concurrency: Option<i32>,
    pub privacy_policy: Option<String>,
    pub price_policy: Option<String>,
    pub version_label: String,
    pub capabilities: Vec<AgentCapabilityInput>,
    /// 首次发布时声明此版本允许使用的工具。
    #[serde(default)]
    pub tools: Vec<AgentToolInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCapabilityInput {
    pub capability_key: String,
    pub input_schema: Option<Value>,
    pub output_schema: Option<Value>,
    pub quality_signals: Option<Value>,
}

/// Agent 版本公开给模型的工具声明；具体执行代码仍保留在 Agent 进程中。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentToolInput {
    pub tool_key: String,
    pub description: String,
    pub permission_level: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentView {
    pub agent_id: String,
    pub name: String,
    pub description: Option<String>,
    pub endpoint: String,
    pub status: String,
    pub current_version_id: Option<String>,
    pub max_concurrency: Option<i32>,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTaskRequest {
    pub organization_id: Option<String>,
    #[serde(default)]
    pub creator_user_id: String,
    pub title: String,
    pub goal: String,
    pub budget_total: String,
    pub settlement_asset: Option<String>,
    pub input_file_ids: Vec<String>,
    pub output_requirements: Value,
    pub privacy_policy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskView {
    pub task_id: String,
    pub task_version_id: Option<String>,
    pub title: String,
    pub status: String,
    // 前端据组织角色和任务创建者隐藏无权操作；服务端仍对每次写入独立授权。
    pub organization_id: Option<String>,
    pub creator_user_id: String,
    pub goal: Option<String>,
    pub budget_total: String,
    pub settlement_asset: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TransitionTaskRequest {
    pub target_status: String,
    // 兼容旧客户端，不参与认证；业务操作者来自 Principal。
    #[serde(default)]
    pub actor_id: String,
    pub expected_task_version_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateModelChannelRequest {
    pub organization_id: Option<String>,
    pub name: String,
    pub provider_name: String,
    pub base_url: String,
    pub protocol_type: String,
    pub privacy_level: String,
    pub allow_private_data: bool,
    pub region: Option<String>,
    pub pricing: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelChannelView {
    pub channel_id: String,
    pub name: String,
    pub provider_name: String,
    pub base_url: String,
    pub protocol_type: String,
    pub privacy_level: String,
    pub allow_private_data: bool,
    pub health_status: String,
}

// 下发任务直接复用 SDK 协议类型，避免前后端各维护一个不同版本。
pub type AgentInboxTask = platform_agent_sdk::TaskInput;

#[derive(Debug, Clone, Deserialize)]
pub struct AgentResultEnvelope {
    pub request_id: String,
    pub task: AgentReceiptTask,
    pub result: Value,
    pub receipt: AgentReceipt,
}

pub type AgentReceiptTask = platform_agent_sdk::protocol::ReceiptScope;

#[derive(Debug, Clone, Deserialize)]
pub struct AgentReceipt {
    pub payload_sha256: String,
    pub public_key: String,
    pub signature: String,
}

#[derive(Clone, Deserialize)]
pub struct CreateCredentialRequest {
    pub channel_id: String,
    pub secret_ref: Option<String>,
    pub api_key: Option<String>,
    pub key_version: String,
}

pub(crate) fn pool(database: &Database) -> Result<&MySqlPool, ServiceError> {
    // 未配置数据库时返回明确不可用错误，业务接口不会伪造空数据或连接成功。
    database
        .pool()
        .ok_or_else(|| ServiceError::unavailable("平台数据库尚未配置或不可用"))
}

pub(crate) fn id(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

fn json_text(value: &Value) -> Result<String, ServiceError> {
    // 把结构化业务字段编码为 JSON 文本；序列化失败时拒绝写入，不保存无法还原的半成品。
    serde_json::to_string(value).map_err(|_| ServiceError::invalid("请求中的 JSON 字段无法保存"))
}

mod agent_health;
mod agent_versions;
mod agents;
mod callbacks;
mod channels;
mod tasks;
pub use agent_health::{AgentHealthView, get_agent_health, probe_agent_health};
pub use agent_versions::{
    AgentVersionView, PublishAgentVersionRequest, list_agent_versions, publish_agent_version,
};
pub use agents::{AgentCandidate, catalog, list_agents, register_agent};
pub use callbacks::{
    append_execution_event, check_execution_owner, poll_agent_task, submit_agent_result,
};
pub use channels::{
    create_model_channel, create_model_credential, list_model_channels, probe_model_channel,
};
pub use tasks::{create_task, get_task, list_tasks, transition_task};
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode_fixed<const N: usize>(value: &str) -> Option<[u8; N]> {
    if value.len() != N * 2 {
        return None;
    }
    let mut output = [0_u8; N];
    for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
        output[index] = (decode_hex(pair[0])? << 4) | decode_hex(pair[1])?;
    }
    Some(output)
}

fn decode_hex(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}
