//! 平台任务文件入口：用户不接触独立文件服务的全站管理令牌。
use sqlx::Row;

use crate::{
    auth::Principal,
    database::Database,
    file_client::FileServiceClient,
    permissions::{self, TaskAccess},
    service::{ServiceError, pool},
};

/// 上传前固定任务权限和状态，传输后再次核对，返回的文件不会自动改变已发布约定。
pub async fn upload(
    database: &Database,
    principal: &Principal,
    task_id: &str,
    filename: &str,
    content_type: &str,
    idempotency_key: &str,
    body: axum::body::Body,
) -> Result<platform_agent_sdk::ArtifactRef, ServiceError> {
    check_upload(database, principal, task_id).await?;
    let file = FileServiceClient::from_env()?
        .upload_stream(
            task_id,
            principal.user_id(),
            filename,
            content_type,
            idempotency_key,
            body,
        )
        .await?;
    // 网络传输期间可能被发布、撤权或退出。失败文件保留待核对，绝不擅自加进约定。
    check_upload(database, principal, task_id).await?;
    Ok(file)
}

async fn check_upload(
    database: &Database,
    principal: &Principal,
    task_id: &str,
) -> Result<(), ServiceError> {
    // 锁任务并复核当前会话写权限，只有草稿可上传输入，已发布约定不能被文件上传悄悄改动。
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    permissions::authorize_task(&mut transaction, principal, task_id, TaskAccess::Write).await?;
    let status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE task_id = ?")
        .bind(task_id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| failed())?;
    if status != "Draft" {
        return Err(ServiceError::conflict("只有任务草稿允许上传输入文件"));
    }
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

/// 可读任务不代表可预览全站文件：只允许本任务绑定的文件或当前约定明确引用的文件。
pub async fn preview(
    database: &Database,
    principal: &Principal,
    task_id: &str,
    file_id: &str,
) -> Result<platform_agent_sdk::FileGrant, ServiceError> {
    // 先核对任务读取权限，再核对文件归属或已确认约定引用，避免全站服务令牌越权读文件。
    permissions::require_read(database, principal, task_id).await?;
    let client = FileServiceClient::from_env()?;
    let metadata = client.metadata(file_id).await?;
    if metadata.task_id.as_deref() != Some(task_id) {
        let version = sqlx::query("SELECT v.input_file_ids_text FROM tasks t JOIN task_versions v ON v.task_version_id = t.current_version_id WHERE t.task_id = ? AND v.status = 'confirmed'")
            .bind(task_id).fetch_optional(pool(database)?).await.map_err(|_| failed())?;
        let files: Vec<String> = if let Some(version) = version {
            let text: Option<String> = version
                .try_get("input_file_ids_text")
                .map_err(|_| failed())?;
            serde_json::from_str(text.as_deref().unwrap_or("[]")).map_err(|_| failed())?
        } else {
            Vec::new()
        };
        if !files.iter().any(|file| file == file_id) {
            return Err(ServiceError::not_found("文件不属于此任务可读范围"));
        }
    }
    // 限时链接为持有即授权；不得持久化或转发，撤销任务成员不会追溯销毁已签发链接。
    client.grant(file_id, principal.user_id()).await
}

fn failed() -> ServiceError {
    ServiceError::internal("任务文件权限核对失败")
}
