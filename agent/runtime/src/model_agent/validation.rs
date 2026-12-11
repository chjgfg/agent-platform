//! 检查模型动作和恢复游标；不允许重复调用 ID 或损坏游标触发第二次工具执行。
use super::progress::{MAX_CALLS, MAX_ROUNDS, MAX_TEXT_BYTES, Phase, Progress};
use platform_agent_sdk::{AgentError, ChatMessage, ModelToolCall};
use std::collections::HashSet;

fn invalid() -> AgentError {
    AgentError::Invalid("模型工具调用或检查点结构不合法，需核对原结果".to_owned())
}

pub(super) fn calls(calls: &[ModelToolCall], previous: &[ChatMessage]) -> Result<(), AgentError> {
    // 收集所有历史模型调用 ID，新一轮也不得重复，防止跨轮执行相同副作用。
    let mut seen: HashSet<&str> = previous
        .iter()
        .flat_map(|message| message.tool_calls.iter().map(|call| call.id.as_str()))
        .collect();
    if calls.len() > MAX_CALLS {
        return Err(invalid());
    }
    for call in calls {
        if call.id.trim().is_empty()
            || call.id.len() > 128
            || call.name.trim().is_empty()
            || call.name.len() > 64
            || call.arguments.len() > 64 * 1024
            || !seen.insert(&call.id)
            || serde_json::from_str::<serde_json::Value>(&call.arguments).is_err()
        {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn checkpoint(progress: &Progress) -> Result<(), AgentError> {
    // 与正式检查点写入器的 1 MiB 门一致；对手工修改的本机进度也执行同一限制。
    if progress.messages.is_empty()
        || progress.messages.len() > 1 + usize::from(MAX_ROUNDS) * (MAX_CALLS + 1)
        || serde_json::to_vec(progress)?.len() > 1024 * 1024
    {
        return Err(invalid());
    }
    match &progress.phase {
        Phase::ToolsReady { calls: batch, next } => {
            if batch.is_empty() || *next > batch.len() {
                return Err(invalid());
            }
            calls(batch, &[])?;
            // 找到最近一轮模型的工具批次，再比对之后保存的结果数量和 ID，防止游标被手工改退。
            let Some(index) = progress
                .messages
                .iter()
                .rposition(|item| item.role == "assistant")
            else {
                return Err(invalid());
            };
            // 游标必须恰好对应已保存的工具结果，防止游标后退导致重新执行。
            if serde_json::to_value(&progress.messages[index].tool_calls)?
                != serde_json::to_value(batch)?
                || progress.messages.len() != index + 1 + next
                || progress.messages[index + 1..]
                    .iter()
                    .zip(batch)
                    .any(|(result, call)| {
                        result.role != "tool" || result.tool_call_id.as_deref() != Some(&call.id)
                    })
            {
                return Err(invalid());
            }
        }
        Phase::OutputReady { content }
            if content.trim().is_empty() || content.len() > MAX_TEXT_BYTES =>
        {
            return Err(invalid());
        }
        _ => {}
    }
    Ok(())
}
