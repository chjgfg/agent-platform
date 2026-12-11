//! 每个工具单独记录开始和完成；已开始但未落盘的工具不允许在恢复时自动重做。
use super::{
    ensure_running,
    progress::{MAX_CALLS, Phase, Progress},
};
use platform_agent_sdk::{AgentContext, AgentError, ChatMessage, TaskInput};

pub(super) async fn execute(
    task: &TaskInput,
    context: &AgentContext,
    progress: &mut Progress,
) -> Result<(), AgentError> {
    let Phase::ToolsReady { calls, next } = progress.phase.clone() else {
        unreachable!()
    };
    if calls.len() > MAX_CALLS || next > calls.len() {
        return Err(AgentError::ExecutionUncertain(task.execution_id.clone()));
    }
    if next == calls.len() {
        progress.round += 1;
        progress.phase = Phase::Ready;
        return progress.save(context).await;
    }
    let call = &calls[next];
    let input = serde_json::from_str(&call.arguments)?;
    ensure_running(context)?;
    progress.phase = Phase::ToolStarted {
        call_id: call.id.clone(),
    };
    progress.save(context).await?;
    // 任务授权、权限等级、参数 schema 与本地实现的二次核对仍交给正式 SDK。
    let output = context
        .tools
        .execute(&task.tool_permissions, &call.name, input)
        .await
        .map_err(|_| AgentError::ExecutionUncertain(task.execution_id.clone()))?;
    progress.messages.push(ChatMessage {
        role: "tool".to_owned(),
        content: serde_json::to_string(&output)?,
        tool_call_id: Some(call.id.clone()),
        tool_calls: Vec::new(),
    });
    progress.phase = Phase::ToolsReady {
        calls,
        next: next + 1,
    };
    progress
        .save(context)
        .await
        .map_err(|_| AgentError::ExecutionUncertain(task.execution_id.clone()))
}
