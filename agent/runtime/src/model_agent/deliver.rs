//! 文本已经持久化后才上传；上传中断可以在新代次复用正文，不再调用模型。
use super::{ensure_running, progress::Progress};
use platform_agent_sdk::{AgentContext, AgentError, AgentResult, ResultStatus, TaskInput};
use std::vec;

pub(super) async fn upload(
    task: &TaskInput,
    context: &AgentContext,
    progress: &Progress,
    content: String,
) -> Result<AgentResult, AgentError> {
    // 上传前确认仍允许运行；已保存正文可供恢复复用，不需要为上传失败再生成一遍。
    ensure_running(context)?;
    // SDK 同一执行按正文摘要派生稳定上传键；跨代次会生成属于新执行的文件记录。
    let artifact = context
        .files
        .upload_bytes(
            &task.execution_id,
            "交付报告.txt",
            "text/plain",
            content.into_bytes(),
        )
        .await
        .map_err(|_| AgentError::ExecutionUncertain(task.execution_id.clone()))?;
    ensure_running(context)?;
    Ok(AgentResult {
        status: ResultStatus::Submitted,
        summary: "任务文本已生成并上传，执行进度已保存".to_owned(),
        artifacts: vec![artifact],
        usage: progress.usage(),
    })
}
