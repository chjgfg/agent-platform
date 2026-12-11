//! 一轮模型调用：先保存请求 ID，再发送；确认回包保存后才允许继续工具或交付。
use super::{
    ensure_running,
    progress::{MAX_CALLS, MAX_ROUNDS, MAX_TEXT_BYTES, Phase, Progress},
};
use platform_agent_sdk::{AgentContext, AgentError, ChatMessage, TaskInput};
use serde_json::json;
use std::format;

pub(super) async fn call(
    task: &TaskInput,
    context: &AgentContext,
    progress: &mut Progress,
) -> Result<(), AgentError> {
    if progress.round >= MAX_ROUNDS {
        return Err(AgentError::Invalid("模型工具协作超过六轮".to_owned()));
    }
    let model = context
        .model
        .as_ref()
        .ok_or_else(|| AgentError::Invalid("任务没有模型访问能力".to_owned()))?;
    let tools = context
        .tools
        .definitions_for(&task.tool_permissions)
        .into_iter()
        .map(|definition| {
            json!({
                "type": "function",
                "function": {
                    "name": definition.tool_key,
                    "description": definition.description,
                    "parameters": definition.input_schema,
                }
            })
        })
        .collect();
    ensure_running(context)?;
    // 请求 ID 由冻结输入和轮次确定，先随 ModelStarted 落盘，响应丢失后仍能定位原请求。
    let request_id = format!("model-agent-{}-{}", task.input_sha256, progress.round);
    progress.phase = Phase::ModelStarted {
        request_id: request_id.clone(),
    };
    progress.save(context).await?;
    let response = model
        .chat_with_request_id(&request_id, progress.messages.clone(), tools)
        .await
        .map_err(|_| AgentError::ExecutionUncertain(task.execution_id.clone()))?;
    // 返回的 ID 必须匹配本轮，避免把错配响应推进为已确认结果。
    if response.request_id != request_id {
        return Err(AgentError::ExecutionUncertain(task.execution_id.clone()));
    }
    progress.phase = Phase::ModelReturned { response };
    // 回包已拿到但落盘失败也不重发；已有 ModelStarted 仍可定位原请求供核对。
    progress
        .save(context)
        .await
        .map_err(|_| AgentError::ExecutionUncertain(task.execution_id.clone()))
}

pub(super) async fn accept_response(
    context: &AgentContext,
    progress: &mut Progress,
) -> Result<(), AgentError> {
    let Phase::ModelReturned { response } = progress.phase.clone() else {
        unreachable!()
    };
    if response.tool_calls.len() > MAX_CALLS || response.content.len() > MAX_TEXT_BYTES {
        return Err(AgentError::Invalid(
            "模型结果超过通用 Agent 单轮限制".to_owned(),
        ));
    }
    // 一个调用 ID 只能代表一个工具动作；跨轮重复同样拒绝，防止重复产生副作用。
    super::validation::calls(&response.tool_calls, &progress.messages)?;
    let allowed = context
        .tools
        .definitions_for(&context.task.tool_permissions);
    if response.tool_calls.iter().any(|call| {
        !allowed
            .iter()
            .any(|definition| definition.tool_key == call.name)
    }) {
        return Err(AgentError::Invalid("模型请求了未获批的工具".to_owned()));
    }
    // 只在消费已保存回包时累计本轮用量，随后连同新阶段持久化，恢复时按原阶段继续。
    progress.add_usage(&response.usage)?;
    if response.tool_calls.is_empty() {
        if response.content.trim().is_empty() {
            return Err(AgentError::Invalid("模型没有产生文本交付物".to_owned()));
        }
        progress.phase = Phase::OutputReady {
            content: response.content,
        };
    } else {
        progress.messages.push(ChatMessage {
            role: "assistant".to_owned(),
            content: response.content,
            tool_call_id: None,
            tool_calls: response.tool_calls.clone(),
        });
        progress.phase = Phase::ToolsReady {
            calls: response.tool_calls,
            next: 0,
        };
    }
    progress.save(context).await
}
