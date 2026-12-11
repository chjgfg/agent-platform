use super::*;

#[derive(Debug, serde::Deserialize)]
pub struct ReferenceRequest {
    pub source_type: String,
    pub source_id: String,
    pub reference_type: String,
}

impl FileStore {
    /// 引用先于平台交付记录落盘。平台事务失败时宁可保留待核对引用，也不允许误删证据。
    pub async fn retain_reference(
        &self,
        file_id: &str,
        request: &ReferenceRequest,
    ) -> Result<String, String> {
        if !["task", "execution", "audit"].contains(&request.source_type.as_str())
            || request.source_id.trim().is_empty()
            || request.source_id.len() > 128
            || request.reference_type.trim().is_empty()
            || request.reference_type.len() > 64
        {
            return Err("引用来源或类型无效".to_owned());
        }
        // 新增引用和删除共用上传锁，防止刚检查完可用状态，文件就被另一个请求删除。
        let _guard = self.upload_lock.lock().await;
        let reference_id = reference_id(file_id, request)?;
        let mut transaction = self.pool.begin().await.map_err(|_| failed())?;
        let state: Option<String> = sqlx::query_scalar(
            "SELECT file_state FROM files WHERE file_id = ? AND object_state = 'present'",
        )
        .bind(file_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| failed())?;
        if state.as_deref() != Some("available") {
            return Err("文件不可用，不能新增引用".to_owned());
        }
        // 引用编号由业务归属确定，重复保留同一引用会重新激活，不会增加重复关联。
        let existing: Option<String> =
            sqlx::query_scalar("SELECT reference_id FROM file_references WHERE reference_id = ?")
                .bind(&reference_id)
                .fetch_optional(&mut *transaction)
                .await
                .map_err(|_| failed())?;
        if existing.is_some() {
            sqlx::query("UPDATE file_references SET status = 'active', released_at = NULL WHERE reference_id = ?")
                .bind(&reference_id).execute(&mut *transaction).await.map_err(|_| failed())?;
        } else {
            sqlx::query("INSERT INTO file_references (reference_id, file_id, source_type, source_id, reference_type, status, created_at) VALUES (?, ?, ?, ?, ?, 'active', ?)")
                .bind(&reference_id).bind(file_id).bind(&request.source_type).bind(&request.source_id)
                .bind(&request.reference_type).bind(now_string()).execute(&mut *transaction).await.map_err(|_| failed())?;
        }
        transaction.commit().await.map_err(|_| failed())?;
        Ok(reference_id)
    }

    /// 释放引用不删除文件。删除仍需单独请求，并再次检查其他引用和保留期。
    pub async fn release_reference(&self, file_id: &str, reference_id: &str) -> Result<(), String> {
        let _guard = self.upload_lock.lock().await;
        let changed = sqlx::query("UPDATE file_references SET status = 'released', released_at = ? WHERE reference_id = ? AND file_id = ?")
            .bind(now_string()).bind(reference_id).bind(file_id).execute(&self.pool).await.map_err(|_| failed())?;
        if changed.rows_affected() != 1 {
            return Err("文件引用不存在".to_owned());
        }
        Ok(())
    }
}

fn reference_id(file_id: &str, request: &ReferenceRequest) -> Result<String, String> {
    // 将各字段按结构序列化再散列，避免直接拼接不同字段时产生相同字符串。
    let bytes = serde_json::to_vec(&(
        file_id,
        &request.source_type,
        &request.source_id,
        &request.reference_type,
    ))
    .map_err(|_| failed())?;
    Ok(format!("ref_{}", sha256_hex(&bytes)))
}

fn failed() -> String {
    "文件引用事务未完成".to_owned()
}
