//! 持久化业务进度；不保存平台令牌、文件授权 URL 或供应商 Key。
use platform_agent_sdk::{
    AgentContext, AgentError, ChatMessage, ModelResponse, ModelToolCall, TaskInput, UsageSummary,
};
use serde::{Deserialize, Serialize};

pub(super) const MAX_ROUNDS: u8 = 6;
pub(super) const MAX_CALLS: usize = 8;
pub(super) const MAX_TEXT_BYTES: usize = 128 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Progress {
    /// 明确区分检查点协议，不能把其他 Handler 的 JSON 当作本实现的进度。
    schema_version: u16,
    business_sha256: String,
    pub round: u8,
    pub messages: Vec<ChatMessage>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tokens_known: bool,
    pub phase: Phase,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Phase {
    Ready,
    /// 请求前落盘；没有后续回包证据时，无法判断上游是否已经接受并计费。
    ModelStarted {
        request_id: String,
    },
    ModelReturned {
        response: ModelResponse,
    },
    ToolsReady {
        calls: Vec<ModelToolCall>,
        next: usize,
    },
    /// 工具可能产生外部副作用，缺少完成证据时不得自动执行第二次。
    ToolStarted {
        call_id: String,
    },
    OutputReady {
        content: String,
    },
}

impl Progress {
    pub fn new(task: &TaskInput, messages: Vec<ChatMessage>) -> Result<Self, AgentError> {
        Ok(Self {
            schema_version: 1,
            business_sha256: task.manifest().checkpoint_sha256()?,
            round: 0,
            messages,
            input_tokens: 0,
            output_tokens: 0,
            tokens_known: true,
            phase: Phase::Ready,
        })
    }

    pub fn restore(task: &TaskInput, value: serde_json::Value) -> Result<Self, AgentError> {
        // 损坏或其他实现的检查点也保留待核对，不能因此签一份确定失败回执。
        let progress: Self = serde_json::from_value(value)
            .map_err(|_| AgentError::ExecutionUncertain(task.execution_id.clone()))?;
        // 检查点协议、业务摘要和轮次都要有效；不能把陌生或旧格式当作首次运行。
        if progress.schema_version != 1
            || progress.business_sha256 != task.manifest().checkpoint_sha256()?
            || progress.round >= MAX_ROUNDS
        {
            return Err(AgentError::ExecutionUncertain(task.execution_id.clone()));
        }
        super::validation::checkpoint(&progress)
            .map_err(|_| AgentError::ExecutionUncertain(task.execution_id.clone()))?;
        Ok(progress)
    }

    pub async fn save(&self, context: &AgentContext) -> Result<(), AgentError> {
        context.checkpoints.save(serde_json::to_value(self)?).await
    }

    /// 逐轮累计可核对的用量；缺少任一轮计数时保留 unknown，不把预留额当总费用。
    pub fn add_usage(&mut self, usage: &UsageSummary) -> Result<(), AgentError> {
        match (usage.input_tokens, usage.output_tokens) {
            (Some(input), Some(output)) => {
                self.input_tokens = self
                    .input_tokens
                    .checked_add(input)
                    .ok_or_else(|| AgentError::Invalid("输入 token 累计溢出".to_owned()))?;
                self.output_tokens = self
                    .output_tokens
                    .checked_add(output)
                    .ok_or_else(|| AgentError::Invalid("输出 token 累计溢出".to_owned()))?;
            }
            // 任一轮缺计数就持续标记未知，后面某轮返回计数也不能补造此前的用量。
            _ => self.tokens_known = false,
        }
        Ok(())
    }

    pub fn usage(&self) -> UsageSummary {
        UsageSummary {
            input_tokens: self.tokens_known.then_some(self.input_tokens),
            output_tokens: self.tokens_known.then_some(self.output_tokens),
            estimated_cost: None,
            usage_status: if self.tokens_known {
                "pending_reconciliation"
            } else {
                "unknown"
            }
            .to_owned(),
        }
    }
}
