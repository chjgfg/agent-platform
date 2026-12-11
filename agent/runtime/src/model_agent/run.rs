//! 按持久阶段执行，每次只推进一项业务动作；不确定阶段显式停止，禁止从头重做。
use super::{
    deliver, ensure_running, model_step,
    progress::{Phase, Progress},
    tool_step,
};
use platform_agent_sdk::{AgentContext, AgentError, AgentResult, TaskInput};

pub(super) async fn execute(
    task: &TaskInput,
    context: &AgentContext,
    mut progress: Progress,
) -> Result<AgentResult, AgentError> {
    loop {
        ensure_running(context)?;
        // 恢复严格从已落盘阶段继续；ModelReturned 消费旧回包，OutputReady 只上传旧正文。
        let outcome = match progress.phase.clone() {
            Phase::Ready => model_step::call(task, context, &mut progress).await,
            Phase::ModelReturned { .. } => {
                model_step::accept_response(context, &mut progress).await
            }
            Phase::ToolsReady { .. } => tool_step::execute(task, context, &mut progress).await,
            Phase::OutputReady { content } => {
                return deliver::upload(task, context, &progress, content).await;
            }
            Phase::ModelStarted { .. } | Phase::ToolStarted { .. } => {
                // 记录可能停在“发送前”或“发送后落盘前”；没有证据不能区分，留给人工核对。
                return Err(AgentError::ExecutionUncertain(task.execution_id.clone()));
            }
        };
        // 这里可能已有计费、工具效果或保存失败，统一保留最后落盘阶段供核对。
        // 明确的输入校验错误仍在进入执行循环之前返回。
        outcome.map_err(|_| AgentError::ExecutionUncertain(task.execution_id.clone()))?;
    }
}
