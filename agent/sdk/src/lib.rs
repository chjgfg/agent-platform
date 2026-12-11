use std::{collections::HashMap, format, matches, path::Path, sync::Arc, time::Duration};

pub use async_trait::async_trait;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::{fs::File, io::AsyncWriteExt};
pub use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod model_history;
pub mod protocol;
pub use model_history::ModelCallRecord;

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("网络请求失败：{0}")]
    Network(#[from] reqwest::Error),
    #[error("平台返回 HTTP {status}：{message}")]
    Http { status: StatusCode, message: String },
    #[error("数据格式错误：{0}")]
    Serialization(#[from] serde_json::Error),
    #[error("文件操作失败：{0}")]
    File(#[from] std::io::Error),
    #[error("签名校验失败")]
    Signature,
    #[error("参数无效：{0}")]
    Invalid(String),
    #[error("执行结果尚不确定，需要核对后恢复：{0}")]
    // 外部请求可能已计费或已产生副作用，无法确认时单独表达为待核对，不能当作可安全重试的失败。
    ExecutionUncertain(String),
    #[error("模型请求 {request_id} 未取得成功响应，请查询原请求记录：{source}")]
    ModelRequest {
        request_id: String,
        #[source]
        source: Box<AgentError>,
    },
    #[error("运行账本错误：{0}")]
    Journal(String),
    #[error("当前执行没有调用此工具的授权：{0}")]
    UnauthorizedTool(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDescriptor {
    pub agent_id: String,
    pub version: String,
    pub name: String,
    pub endpoint: String,
    pub public_key: String,
    pub capabilities: Vec<Capability>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capability {
    pub capability_key: String,
    pub input_schema: serde_json::Value,
    pub output_schema: serde_json::Value,
    pub supported_tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskInput {
    // 以下字段是本次执行的冻结输入；身份、版本和代次用于阻止旧进程接收或回传另一轮任务。
    pub platform_domain: String,
    pub input_sha256: String,
    pub task_id: String,
    pub task_version_id: String,
    pub step_id: String,
    pub execution_id: String,
    pub attempt: u32,
    // 目标与交付要求来自任务版本；Agent 不能从模型输出自行改变验收条款。
    pub goal: String,
    pub input_files: Vec<FileGrant>,
    pub output_requirements: serde_json::Value,
    #[serde(default)]
    pub feedback: Option<String>,
    pub model_access: Option<ModelAccess>,
    #[serde(default)]
    pub tool_permissions: Vec<ToolPermission>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileGrant {
    pub file_id: String,
    pub filename: String,
    pub sha256: String,
    pub read_url: String,
    pub upload_url: Option<String>,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelAccess {
    // 这里保存的是平台模型代理访问能力；供应商 URL 和 API Key 由后端渠道配置管理。
    pub execution_id: String,
    pub logical_model: String,
    pub call_url: String,
    pub access_token: String,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolPermission {
    pub tool_key: String,
    pub permission_level: String,
    pub input_schema: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentResult {
    pub status: ResultStatus,
    pub summary: String,
    pub artifacts: Vec<ArtifactRef>,
    pub usage: UsageSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultStatus {
    Submitted,
    WaitingInput,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub artifact_id: String,
    pub file_id: String,
    pub sha256: String,
    pub artifact_type: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageSummary {
    // 没有计数用 None 表示未知；estimated_cost 也不能代替供应商确认后的实际费用。
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub estimated_cost: Option<String>,
    pub usage_status: String,
}

#[async_trait]
pub trait AgentHandler: Send + Sync {
    async fn handle(
        &self,
        task: TaskInput,
        context: AgentContext,
    ) -> Result<AgentResult, AgentError>;

    /// 只有明确实现了恢复逻辑的 Agent 才能从先前检查点继续执行。
    /// 默认拒绝恢复，避免把已产生不确定副作用的任务从头再做。
    async fn resume(
        &self,
        task: TaskInput,
        _context: AgentContext,
        _checkpoint: serde_json::Value,
    ) -> Result<AgentResult, AgentError> {
        // 默认没有恢复实现就停下，不能把检查点丢掉后从头执行可能有副作用的任务。
        Err(AgentError::ExecutionUncertain(task.execution_id))
    }
}

/// Agent 在业务步骤之间保存进度的能力；检查点仅属于当前任务输入和执行代次。
#[async_trait]
pub trait CheckpointWriter: Send + Sync {
    /// 保存可序列化的业务进度，不应包含凭证或尚未确认的外部副作用结果。
    async fn save(&self, checkpoint: serde_json::Value) -> Result<(), AgentError>;
}

#[derive(Clone)]
pub struct AgentContext {
    pub task: TaskInput,
    pub files: FileClient,
    pub model: Option<ModelClient>,
    pub tools: ToolRegistry,
    /// 平台请求停止当前执行时置位；Handler 应在可安全停下的业务边界检查它。
    pub cancellation: CancellationToken,
    /// 把 Agent 的可恢复业务进度写入本机运行账本。
    pub checkpoints: Arc<dyn CheckpointWriter>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    /// true 表示平台已将执行转入 Unknown，Agent 必须停止并保留待核对记录。
    pub cancellation_requested: bool,
}

#[derive(Clone)]
pub struct AgentClient {
    http: Client,
    backend_url: String,
    agent_id: String,
    access_token: String,
    platform_domain: String,
    // 固定运行版本后，旧进程不会误领取新版本的执行。
    agent_version_id: Option<String>,
}

impl AgentClient {
    pub fn new(
        backend_url: impl Into<String>,
        agent_id: impl Into<String>,
        access_token: impl Into<String>,
        platform_domain: impl Into<String>,
    ) -> Result<Self, AgentError> {
        let backend_url = backend_url.into().trim_end_matches('/').to_owned();
        let platform_domain = platform_domain.into();
        let parsed = reqwest::Url::parse(&backend_url)
            .map_err(|_| AgentError::Invalid("backend URL 无效".to_owned()))?;
        if !["http", "https"].contains(&parsed.scheme())
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || !protocol::valid_domain(&platform_domain)
        {
            return Err(AgentError::Invalid("backend URL 或平台标识无效".to_owned()));
        }
        // 禁止自动跟随重定向，避免平台访问令牌被带到配置以外的地址。
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(150))
            .build()?;
        Ok(Self {
            http,
            backend_url,
            agent_id: agent_id.into(),
            access_token: access_token.into(),
            platform_domain,
            agent_version_id: None,
        })
    }

    /// 将进程绑定到数据库中的一个已发布版本；升级时启动新进程并更换这个值。
    pub fn with_agent_version_id(
        mut self,
        version_id: impl Into<String>,
    ) -> Result<Self, AgentError> {
        let version_id = version_id.into();
        if version_id.trim().is_empty() || version_id.len() > 128 {
            return Err(AgentError::Invalid(
                "Agent 版本 ID 不能为空或超长".to_owned(),
            ));
        }
        self.agent_version_id = Some(version_id);
        Ok(self)
    }

    fn version_header(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.agent_version_id {
            Some(version_id) => request.header("x-agent-version-id", version_id),
            None => request,
        }
    }

    pub async fn poll_task(&self) -> Result<Option<TaskInput>, AgentError> {
        let request = self
            .http
            .get(format!("{}/api/v1/agent/inbox", self.backend_url))
            .bearer_auth(&self.access_token)
            .header("x-agent-id", &self.agent_id);
        let response = self.version_header(request).send().await?;
        // 204 仅表示当前没有任务；其他错误需要交回运行时判断，不能全部当成空队列。
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let mut task: TaskInput = decode_response(response).await?;
        if task.platform_domain != self.platform_domain {
            return Err(AgentError::Invalid("任务不属于当前配置的平台".to_owned()));
        }
        // 平台标识先匹配本机配置，再核对输入摘要；只有验证后的业务输入才进入 Handler。
        task.validate_input()?;
        // 使用当前 Agent 的平台访问令牌；模型渠道 URL 和 Key 均不下发。
        task.model_access = Some(ModelAccess {
            execution_id: task.execution_id.clone(),
            logical_model: "policy_default".to_owned(),
            call_url: format!("{}/api/v1/agent/model/chat", self.backend_url),
            access_token: self.access_token.clone(),
            expires_at: None,
        });
        Ok(Some(task))
    }

    pub async fn submit_result(
        &self,
        task: &TaskInput,
        result: &AgentResult,
        receipt: &SignedReceipt,
    ) -> Result<(), AgentError> {
        // 相同执行与相同回执始终使用同一个幂等键。重发不重新调用业务 Handler。
        let request_id = format!("{}:{}", task.execution_id, receipt.payload_sha256);
        if task.platform_domain != self.platform_domain {
            return Err(AgentError::Invalid("不能向另一个平台投递回执".to_owned()));
        }
        // 发送前重新核对签名与执行作用域，防止拿另一次执行的结果或回执投递。
        receipt.verify(task, result)?;
        let payload = serde_json::json!({"request_id": request_id, "task": task.receipt_scope(), "result": result, "receipt": receipt});
        let request = self
            .http
            .post(format!(
                "{}/api/v1/executions/{}/result",
                self.backend_url, task.execution_id
            ))
            .bearer_auth(&self.access_token)
            .header("x-agent-id", &self.agent_id)
            .json(&payload);
        let response = self.version_header(request).send().await?;
        ensure_success(response).await
    }

    pub async fn submit_event(
        &self,
        execution_id: &str,
        event_type: &str,
        event_data: serde_json::Value,
    ) -> Result<(), AgentError> {
        let request = self
            .http
            .post(format!(
                "{}/api/v1/executions/{execution_id}/events",
                self.backend_url
            ))
            .bearer_auth(&self.access_token)
            .header("x-agent-id", &self.agent_id)
            .json(&serde_json::json!({"event_type": event_type, "event_data": event_data}));
        let response = self.version_header(request).send().await?;
        ensure_success(response).await
    }

    /// 心跳续租或接收平台停止请求；取消后的执行不会自动重做。
    pub async fn heartbeat(&self, execution_id: &str) -> Result<HeartbeatResponse, AgentError> {
        let request = self
            .http
            .post(format!(
                "{}/api/v1/executions/{execution_id}/heartbeat",
                self.backend_url
            ))
            .bearer_auth(&self.access_token)
            .header("x-agent-id", &self.agent_id);
        let response = self.version_header(request).send().await?;
        decode_response(response).await
    }

    pub fn file_client(&self) -> FileClient {
        FileClient {
            http: self.http.clone(),
            backend_url: self.backend_url.clone(),
            access_token: self.access_token.clone(),
            agent_version_id: self.agent_version_id.clone(),
        }
    }

    pub fn model_client(&self, access: ModelAccess) -> ModelClient {
        ModelClient::new(self.http.clone(), access, self.agent_version_id.clone())
    }
}

#[derive(Clone)]
pub struct FileClient {
    http: Client,
    backend_url: String,
    access_token: String,
    agent_version_id: Option<String>,
}

impl FileClient {
    /// 小型文本产物可直接提交。大型文件应使用流式上传适配器，不能在此接口拼接整个视频。
    pub async fn upload_bytes(
        &self,
        execution_id: &str,
        filename: &str,
        content_type: &str,
        content: Vec<u8>,
    ) -> Result<ArtifactRef, AgentError> {
        // 内容摘要与执行、文件名共同生成稳定键；同一执行重试同一产物会复用上传会话。
        let mut key_hasher = Sha256::new();
        key_hasher.update(b"agent-platform-artifact-upload-v1\0");
        key_hasher.update(execution_id.as_bytes());
        key_hasher.update([0]);
        key_hasher.update(filename.as_bytes());
        key_hasher.update([0]);
        key_hasher.update(content_type.as_bytes());
        key_hasher.update([0]);
        key_hasher.update(Sha256::digest(&content));
        let idempotency_key = format!("artifact-{}", hex(&key_hasher.finalize()));
        let request = self
            .http
            .post(format!(
                "{}/api/v1/executions/{execution_id}/files",
                self.backend_url
            ))
            .bearer_auth(&self.access_token)
            .query(&[("filename", filename), ("content_type", content_type)])
            .header("Idempotency-Key", idempotency_key)
            .body(content);
        let request = match &self.agent_version_id {
            Some(version_id) => request.header("x-agent-version-id", version_id),
            None => request,
        };
        let response = request.send().await?;
        decode_response(response).await
    }
    pub async fn download(
        &self,
        grant: &FileGrant,
        destination: impl AsRef<Path>,
    ) -> Result<String, AgentError> {
        if !protocol::valid_sha256(&grant.sha256) {
            return Err(AgentError::Invalid("文件授权缺少有效摘要".to_owned()));
        }
        // 文件授权 URL 自带单文件权限；下载时不附加平台总访问令牌。
        let mut response = self.http.get(&grant.read_url).send().await?;
        response.error_for_status_ref()?;
        let mut file = File::create(destination).await?;
        let mut hasher = Sha256::new();
        while let Some(chunk) = response.chunk().await? {
            hasher.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        // 下载结束仍须匹配冻结摘要；磁盘中途可能有部分数据，调用方应以成功返回为可用依据。
        verify_content_sha256(&grant.sha256, &hasher.finalize())?;
        Ok(grant.file_id.clone())
    }

    pub async fn read_text(&self, grant: &FileGrant) -> Result<String, AgentError> {
        if !protocol::valid_sha256(&grant.sha256) {
            return Err(AgentError::Invalid("文件授权缺少有效摘要".to_owned()));
        }
        let mut response = self
            .http
            .get(&grant.read_url)
            .send()
            .await?
            .error_for_status()?;
        let mut bytes = Vec::new();
        // 文本读取单独限制到 16 MiB；大文件要走流式工具，避免占满 Agent 内存。
        while let Some(chunk) = response.chunk().await? {
            if bytes.len().saturating_add(chunk.len()) > 16 * 1024 * 1024 {
                return Err(AgentError::Invalid(
                    "文本输入超过 16 MiB，请使用专门的流式文件工具".to_owned(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        verify_content_sha256(&grant.sha256, &Sha256::digest(&bytes))?;
        String::from_utf8(bytes)
            .map_err(|_| AgentError::Invalid("输入不是有效的 UTF-8 文本".to_owned()))
    }
}

#[derive(Clone)]
pub struct ModelClient {
    http: Client,
    access: ModelAccess,
    agent_version_id: Option<String>,
}

impl ModelClient {
    pub fn new(http: Client, access: ModelAccess, agent_version_id: Option<String>) -> Self {
        Self {
            http,
            access,
            agent_version_id,
        }
    }

    pub async fn chat(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<serde_json::Value>,
    ) -> Result<ModelResponse, AgentError> {
        // 便利入口每次生成新请求 ID；需要恢复的业务应改用提前持久化 ID 的专用入口。
        let request_id = Uuid::new_v4().simple().to_string();
        self.chat_with_request_id(&request_id, messages, tools)
            .await
    }

    /// 调用方可提前持久化请求 ID；失败后查询同一 ID，不能另造 ID 自动重发。
    pub async fn chat_with_request_id(
        &self,
        request_id: &str,
        messages: Vec<ChatMessage>,
        tools: Vec<serde_json::Value>,
    ) -> Result<ModelResponse, AgentError> {
        if request_id.is_empty() || request_id.len() > 128 {
            return Err(AgentError::Invalid(
                "模型请求 ID 必须为 1 到 128 字节".to_owned(),
            ));
        }
        // Agent 只调用平台发放的逻辑模型令牌，不接触其他渠道的 API Key。
        let mut payload = serde_json::json!({
            "execution_id": self.access.execution_id,
            "request_id": request_id,
            "messages": messages,
            "max_output_tokens": 4096,
        });
        if !tools.is_empty() {
            payload["tools"] = serde_json::Value::Array(tools);
            payload["tool_choice"] = serde_json::json!("auto");
        }
        let request = self
            .http
            .post(&self.access.call_url)
            .bearer_auth(&self.access.access_token)
            .json(&payload);
        let request = match &self.agent_version_id {
            Some(version_id) => request.header("x-agent-version-id", version_id),
            None => request,
        };
        let outcome = async {
            let response = request.send().await?;
            decode_response(response).await
        }
        .await;
        // 错误保留原请求 ID，调用方可以查询原账本；这里不自动生成新 ID 重发。
        outcome.map_err(|source| AgentError::ModelRequest {
            request_id: request_id.to_owned(),
            source: Box::new(source),
        })
    }

    /// 只读取账本状态，不请求供应商，也不重放文本或工具输出。
    pub async fn call_status(&self, request_id: &str) -> Result<ModelCallRecord, AgentError> {
        let base = self
            .access
            .call_url
            .strip_suffix("/chat")
            .ok_or_else(|| AgentError::Invalid("模型代理地址不符合平台路由".to_owned()))?;
        let mut url = reqwest::Url::parse(&format!("{base}/calls"))
            .map_err(|_| AgentError::Invalid("模型代理地址无效".to_owned()))?;
        // 用查询参数编码传递身份，避免手工拼接 request_id 改变 URL 语义。
        url.query_pairs_mut()
            .append_pair("execution_id", &self.access.execution_id)
            .append_pair("request_id", request_id);
        let request = self.http.get(url).bearer_auth(&self.access.access_token);
        let request = match &self.agent_version_id {
            Some(version) => request.header("x-agent-version-id", version),
            None => request,
        };
        decode_response(request.send().await?).await
    }

    /// 运行一轮受控工具调用；每次模型请求都重新使用平台发放的逻辑模型能力。
    pub async fn chat_with_tools(
        &self,
        task: &TaskInput,
        mut messages: Vec<ChatMessage>,
        registry: &ToolRegistry,
    ) -> Result<ModelResponse, AgentError> {
        const MAX_TOOL_ROUNDS: usize = 6;
        const MAX_TOOL_CALLS_PER_ROUND: usize = 8;

        // 模型只能看到任务授权且本地确有实现的工具，不能把注册表全部暴露出去。
        let available = registry.definitions_for(&task.tool_permissions);
        let function_tools = available
            .iter()
            .map(|definition| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": definition.tool_key,
                        "description": definition.description,
                        "parameters": definition.input_schema,
                    }
                })
            })
            .collect::<Vec<_>>();
        let mut total_input_tokens = 0_u64;
        let mut total_output_tokens = 0_u64;
        let mut usage_known = true;

        // 限制协作轮次防止无限调用；这是便利循环，持久恢复由运行时 ModelAgent 的阶段账本实现。
        for _round in 0..MAX_TOOL_ROUNDS {
            let response = self.chat(messages.clone(), function_tools.clone()).await?;
            if let Some(value) = response.usage.input_tokens {
                total_input_tokens = total_input_tokens
                    .checked_add(value)
                    .ok_or_else(|| AgentError::Invalid("模型输入 token 累计溢出".to_owned()))?;
            } else {
                usage_known = false;
            }
            if let Some(value) = response.usage.output_tokens {
                total_output_tokens = total_output_tokens
                    .checked_add(value)
                    .ok_or_else(|| AgentError::Invalid("模型输出 token 累计溢出".to_owned()))?;
            } else {
                usage_known = false;
            }

            // 没有工具请求时结束该循环；只要任一轮缺计数，汇总用量保持 unknown。
            if response.tool_calls.is_empty() {
                return Ok(ModelResponse {
                    content: response.content,
                    request_id: response.request_id,
                    tool_calls: Vec::new(),
                    usage: UsageSummary {
                        input_tokens: usage_known.then_some(total_input_tokens),
                        output_tokens: usage_known.then_some(total_output_tokens),
                        // 每轮模型费用分别记在平台账本；SDK 不把单轮预留额度伪装成总费用。
                        estimated_cost: None,
                        usage_status: if usage_known {
                            "pending_reconciliation".to_owned()
                        } else {
                            "unknown".to_owned()
                        },
                    },
                });
            }
            if response.tool_calls.len() > MAX_TOOL_CALLS_PER_ROUND {
                return Err(AgentError::Invalid(
                    "单轮模型工具调用数量超过上限".to_owned(),
                ));
            }

            messages.push(ChatMessage {
                role: "assistant".to_owned(),
                content: response.content,
                tool_call_id: None,
                tool_calls: response.tool_calls.clone(),
            });

            // 模型只提出工具调用建议，真正执行前仍由注册表重新检查任务权限和输入结构。
            for call in response.tool_calls {
                let input: serde_json::Value = serde_json::from_str(&call.arguments)?;
                let output = registry
                    .execute(&task.tool_permissions, &call.name, input)
                    .await?;
                messages.push(ChatMessage {
                    role: "tool".to_owned(),
                    content: serde_json::to_string(&output)?,
                    tool_call_id: Some(call.id),
                    tool_calls: Vec::new(),
                });
            }
        }

        Err(AgentError::Invalid(
            "模型工具调用超过六轮，请收紧工具或任务目标".to_owned(),
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ModelToolCall>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelResponse {
    pub content: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ModelToolCall>,
    pub usage: UsageSummary,
}

#[async_trait]
pub trait AgentTool: Send + Sync {
    /// 返回工具公开给模型的名称、说明、权限级别和输入结构。
    fn definition(&self) -> ToolDefinition;

    /// 只接收已通过任务授权和输入结构校验的 JSON 参数。
    async fn execute(&self, input: serde_json::Value) -> Result<serde_json::Value, AgentError>;
}

struct RegisteredTool {
    definition: ToolDefinition,
    implementation: Arc<dyn AgentTool>,
}

#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<RegisteredTool>>,
}

impl ToolRegistry {
    /// 注册由 Agent 开发者编写的具体工具，重复名称直接报错。
    pub fn register<T: AgentTool + 'static>(&mut self, tool: T) -> Result<(), AgentError> {
        // 注册时固定工具定义；重复名称拒绝，防止后注册实现悄悄替换已有权限语义。
        let definition = tool.definition();
        validate_tool_definition(&definition)?;
        if self.tools.contains_key(&definition.tool_key) {
            return Err(AgentError::Invalid("工具名称重复".to_owned()));
        }
        let tool_key = definition.tool_key.clone();
        self.tools.insert(
            tool_key,
            Arc::new(RegisteredTool {
                definition,
                implementation: Arc::new(tool),
            }),
        );
        Ok(())
    }

    pub fn allowed(&self, key: &str) -> Option<&ToolDefinition> {
        self.tools.get(key).map(|tool| &tool.definition)
    }

    /// 只把本地有实现、且数据库授权和输入结构与实现完全一致的工具提供给模型。
    pub fn definitions_for(&self, permissions: &[ToolPermission]) -> Vec<ToolDefinition> {
        let mut definitions = Vec::new();
        for permission in permissions {
            let matching_grants = permissions
                .iter()
                .filter(|candidate| candidate.tool_key == permission.tool_key)
                .count();
            let Some(tool) = self.tools.get(&permission.tool_key) else {
                continue;
            };
            // 重复授权视为歧义而不取第一条；名称、权限级别和参数结构都须与实现一致。
            if matching_grants == 1
                && tool.definition.permission_level == permission.permission_level
                && tool.definition.input_schema == permission.input_schema
            {
                definitions.push(tool.definition.clone());
            }
        }
        definitions
    }

    /// 执行前再次核对任务授权、权限级别和 JSON Schema 子集。
    pub async fn execute(
        &self,
        permissions: &[ToolPermission],
        tool_key: &str,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, AgentError> {
        // 执行时再次读当前快照中的授权，不能只相信模型已经看过某工具说明。
        let grants = permissions
            .iter()
            .filter(|permission| permission.tool_key == tool_key)
            .collect::<Vec<_>>();
        if grants.len() != 1 {
            return Err(AgentError::UnauthorizedTool(tool_key.to_owned()));
        }
        let permission = grants[0];
        let tool = self
            .tools
            .get(tool_key)
            .ok_or_else(|| AgentError::UnauthorizedTool(tool_key.to_owned()))?;
        if tool.definition.permission_level != permission.permission_level
            || tool.definition.input_schema != permission.input_schema
        {
            return Err(AgentError::UnauthorizedTool(tool_key.to_owned()));
        }

        // 参数先限大小再校验结构；未通过之前不会进入有副作用的工具实现。
        let input_size = serde_json::to_vec(&input)?.len();
        if input_size > 64 * 1024 {
            return Err(AgentError::Invalid("工具输入超过 64 KiB".to_owned()));
        }
        validate_json_schema(&input, &tool.definition.input_schema, "参数")?;

        // 输出大小检查发生在工具执行后，超限并不意味着外部效果已撤销，恢复时须保留这个边界。
        let output = tool.implementation.execute(input).await?;
        if serde_json::to_vec(&output)?.len() > 256 * 1024 {
            return Err(AgentError::Invalid("工具输出超过 256 KiB".to_owned()));
        }
        Ok(output)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub tool_key: String,
    pub description: String,
    pub permission_level: String,
    pub input_schema: serde_json::Value,
}

fn validate_tool_definition(definition: &ToolDefinition) -> Result<(), AgentError> {
    let key_is_valid = !definition.tool_key.is_empty()
        && definition.tool_key.len() <= 64
        && definition
            .tool_key
            .bytes()
            .enumerate()
            .all(|(index, byte)| {
                byte.is_ascii_alphanumeric() || byte == b'_' || (index > 0 && byte == b'-')
            })
        && definition.tool_key.as_bytes()[0].is_ascii_alphabetic();
    if !key_is_valid || definition.description.trim().is_empty() {
        return Err(AgentError::Invalid("工具名称或说明无效".to_owned()));
    }
    if !matches!(
        definition.permission_level.as_str(),
        "read" | "write" | "execute"
    ) {
        return Err(AgentError::Invalid("工具权限级别无效".to_owned()));
    }
    let schema_type = definition
        .input_schema
        .get("type")
        .and_then(|value| value.as_str());
    if schema_type != Some("object") {
        return Err(AgentError::Invalid(
            "工具输入结构必须以 JSON Schema object 开始".to_owned(),
        ));
    }
    Ok(())
}

fn validate_json_schema(
    value: &serde_json::Value,
    schema: &serde_json::Value,
    path: &str,
) -> Result<(), AgentError> {
    let schema_type = schema
        .get("type")
        .and_then(|value| value.as_str())
        .ok_or_else(|| AgentError::Invalid(format!("{path}结构缺少 type")))?;
    // 这里只实现明确列出的 JSON Schema 子集，类型不支持就拒绝，不假装完整标准校验器。
    let type_matches = match schema_type {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => {
            return Err(AgentError::Invalid(format!(
                "{path}使用不支持的 JSON Schema type"
            )));
        }
    };
    if !type_matches {
        return Err(AgentError::Invalid(format!(
            "{path}类型与工具输入结构不匹配"
        )));
    }

    if let Some(allowed_values) = schema.get("enum").and_then(|value| value.as_array())
        && !allowed_values.contains(value)
    {
        return Err(AgentError::Invalid(format!("{path}不在允许的 enum 范围内")));
    }

    if let Some(object) = value.as_object() {
        // 先检查必填字段，再递归检查已声明属性；additionalProperties=false 时拒绝额外字段。
        if let Some(required) = schema.get("required").and_then(|value| value.as_array()) {
            for key in required.iter().filter_map(|value| value.as_str()) {
                if !object.contains_key(key) {
                    return Err(AgentError::Invalid(format!("{path}缺少必填字段 {key}")));
                }
            }
        }
        let properties = schema.get("properties").and_then(|value| value.as_object());
        for (key, property_value) in object {
            if let Some(property_schema) = properties.and_then(|properties| properties.get(key)) {
                let property_path = format!("{path}.{key}");
                validate_json_schema(property_value, property_schema, &property_path)?;
            } else if schema.get("additionalProperties") == Some(&serde_json::Value::Bool(false)) {
                return Err(AgentError::Invalid(format!("{path}包含未声明字段 {key}")));
            }
        }
    }

    // 只有数组值和 items 子结构同时存在时，才逐项套用同一条参数规则。
    if let (Some(items), Some(item_schema)) = (value.as_array(), schema.get("items")) {
        for (index, item) in items.iter().enumerate() {
            validate_json_schema(item, item_schema, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tool_tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::{AgentError, AgentTool, ToolDefinition, ToolPermission, ToolRegistry, async_trait};

    struct CountTool {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl AgentTool for CountTool {
        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                tool_key: "count-items".to_owned(),
                description: "读取一个正整数并返回它".to_owned(),
                permission_level: "read".to_owned(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": { "count": { "type": "integer" } },
                    "required": ["count"],
                    "additionalProperties": false
                }),
            }
        }

        async fn execute(&self, input: serde_json::Value) -> Result<serde_json::Value, AgentError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(input)
        }
    }

    fn grant(permission_level: &str) -> ToolPermission {
        ToolPermission {
            tool_key: "count-items".to_owned(),
            permission_level: permission_level.to_owned(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "count": { "type": "integer" } },
                "required": ["count"],
                "additionalProperties": false
            }),
        }
    }

    #[tokio::test]
    async fn tool_execution_requires_the_task_grant_and_valid_input() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::default();
        registry
            .register(CountTool {
                calls: Arc::clone(&calls),
            })
            .expect("测试工具应能注册");

        assert!(registry.definitions_for(&[]).is_empty());
        assert!(matches!(
            registry
                .execute(&[], "count-items", serde_json::json!({"count": 3}))
                .await,
            Err(AgentError::UnauthorizedTool(_))
        ));
        assert!(
            registry
                .execute(
                    &[grant("read")],
                    "count-items",
                    serde_json::json!({"unexpected": 3})
                )
                .await
                .is_err()
        );
        assert!(
            registry
                .execute(
                    &[grant("write")],
                    "count-items",
                    serde_json::json!({"count": 3})
                )
                .await
                .is_err()
        );
        // 检查调用次数为零，证明错误授权和参数在进入工具实现之前被拒绝。
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "拒绝授权或无效参数不能进入工具实现"
        );

        assert_eq!(registry.definitions_for(&[grant("read")]).len(), 1);
        let result = registry
            .execute(
                &[grant("read")],
                "count-items",
                serde_json::json!({"count": 3}),
            )
            .await
            .expect("已授权且符合结构的参数应能执行");
        assert_eq!(result, serde_json::json!({"count": 3}));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn duplicate_grants_and_tool_names_are_rejected() {
        let mut registry = ToolRegistry::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let tool = CountTool { calls };
        registry
            .register(CountTool {
                calls: Arc::clone(&tool.calls),
            })
            .expect("首次注册应成功");
        assert!(registry.register(tool).is_err(), "重复工具名称必须拒绝");

        let duplicated_grants = [grant("read"), grant("read")];
        assert!(registry.definitions_for(&duplicated_grants).is_empty());
        assert!(matches!(
            registry
                .execute(
                    &duplicated_grants,
                    "count-items",
                    serde_json::json!({"count": 1})
                )
                .await,
            Err(AgentError::UnauthorizedTool(_))
        ));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedReceipt {
    pub payload_sha256: String,
    pub public_key: String,
    pub signature: String,
}

impl SignedReceipt {
    pub fn sign(
        task: &TaskInput,
        result: &AgentResult,
        signing_key: &SigningKey,
    ) -> Result<Self, AgentError> {
        task.validate_input()?;
        let digest =
            protocol::receipt_digest(&task.receipt_scope(), &serde_json::to_value(result)?)?;
        let signature = signing_key.sign(&digest);
        Ok(Self {
            payload_sha256: hex(&digest),
            public_key: hex(signing_key.verifying_key().as_bytes()),
            signature: hex(&signature.to_bytes()),
        })
    }

    pub fn verify(&self, task: &TaskInput, result: &AgentResult) -> Result<(), AgentError> {
        // 重传账本已移除文件授权，只按已冻结的 scope 验证，不重新推导输入清单。
        let digest =
            protocol::receipt_digest(&task.receipt_scope(), &serde_json::to_value(result)?)?;
        if self.payload_sha256 != hex(&digest) {
            return Err(AgentError::Signature);
        }
        // 验签确认这把公钥签过原摘要；公钥是否属于登记 Agent，仍由平台对照冻结版本检查。
        let public_key = VerifyingKey::from_bytes(&decode_fixed::<32>(&self.public_key)?)
            .map_err(|_| AgentError::Signature)?;
        let signature = Signature::from_bytes(&decode_fixed::<64>(&self.signature)?);
        public_key
            .verify_strict(&digest, &signature)
            .map_err(|_| AgentError::Signature)
    }
}

async fn ensure_success(response: reqwest::Response) -> Result<(), AgentError> {
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    // 原始 HTTP 错误正文可能带上游 URL 或敏感信息，SDK 只取稳定错误码。
    let message = response
        .json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|value| {
            value
                .get("code")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "platform_request_failed".to_owned());
    Err(AgentError::Http { status, message })
}

async fn decode_response<T: for<'de> Deserialize<'de>>(
    response: reqwest::Response,
) -> Result<T, AgentError> {
    let status = response.status();
    if !status.is_success() {
        let message = response
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|value| {
                value
                    .get("code")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "platform_request_failed".to_owned());
        return Err(AgentError::Http { status, message });
    }
    Ok(response.json().await?)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn verify_content_sha256(expected: &str, actual: &[u8]) -> Result<(), AgentError> {
    if expected != hex(actual) {
        return Err(AgentError::Invalid(
            "文件内容与冻结的 SHA-256 不一致，不能作为任务输入".to_owned(),
        ));
    }
    Ok(())
}

fn decode_fixed<const N: usize>(value: &str) -> Result<[u8; N], AgentError> {
    if value.len() != N * 2 {
        return Err(AgentError::Signature);
    }
    // 固定长度解码同时用于公钥和签名；长度不符或非十六进制内容一律拒绝。
    let mut output = [0_u8; N];
    for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
        output[index] = (hex_value(pair[0])? << 4) | hex_value(pair[1])?;
    }
    Ok(output)
}

fn hex_value(value: u8) -> Result<u8, AgentError> {
    match value {
        b'0'..=b'9' => Ok(value - b'0'),
        b'a'..=b'f' => Ok(value - b'a' + 10),
        b'A'..=b'F' => Ok(value - b'A' + 10),
        _ => Err(AgentError::Signature),
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    #[test]
    fn file_content_must_match_the_frozen_digest() {
        let expected = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(super::verify_content_sha256(expected, &Sha256::digest(b"hello")).is_ok());
        assert!(super::verify_content_sha256(expected, &Sha256::digest(b"changed")).is_err());
    }
}
