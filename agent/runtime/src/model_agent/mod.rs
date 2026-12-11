//! 通用模型 Agent：任务目标和角色来自数据库，模型、工具和文件都经过平台授权。
//! 业务进度先持久化再发起副作用；恢复不确定请求时拒绝自动重发。
mod deliver;
mod model_step;
mod progress;
mod prompt;
mod run;
mod tool_step;
mod validation;

#[cfg(test)]
mod tests;

use platform_agent_sdk::{
    AgentContext, AgentError, AgentHandler, AgentResult, TaskInput, async_trait,
};
use progress::Progress;

/// 不按研究、报告等角色写分支；多个数据库 Agent 可以复用同一个实现。
#[derive(Default)]
pub struct ModelAgent;

#[async_trait]
impl AgentHandler for ModelAgent {
    async fn handle(
        &self,
        task: TaskInput,
        context: AgentContext,
    ) -> Result<AgentResult, AgentError> {
        task.validate_input()?;
        let messages = prompt::build(&task, &context).await?;
        let progress = Progress::new(&task, messages)?;
        // 开始调用模型前先保存初始阶段；保存失败就不会进入后续外部请求。
        progress.save(&context).await?;
        run::execute(&task, &context, progress).await
    }

    async fn resume(
        &self,
        task: TaskInput,
        context: AgentContext,
        checkpoint: serde_json::Value,
    ) -> Result<AgentResult, AgentError> {
        task.validate_input()?;
        // 外层运行时核对输入；业务实现仍核对自己的检查点版本和业务摘要。
        let progress = Progress::restore(&task, checkpoint)?;
        run::execute(&task, &context, progress).await
    }
}

/// 取消只阻止继续发起下一步；已经发生的模型费用和工具副作用不声称可撤销。
fn ensure_running(context: &AgentContext) -> Result<(), AgentError> {
    if context.cancellation.is_cancelled() {
        return Err(AgentError::ExecutionUncertain(
            context.task.execution_id.clone(),
        ));
    }
    Ok(())
}
