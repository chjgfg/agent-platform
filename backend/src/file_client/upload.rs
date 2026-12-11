//! 后端只保留当前待确认的数据块；恢复时查询真实偏移，避免重放已落盘内容。
use std::{format, time::Duration};

use axum::body::{Body, Bytes};
use http_body_util::BodyExt;
use reqwest::StatusCode;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{FileMetadata, FileServiceClient, canonical_file_sha256, validate_file_id};
use crate::service::ServiceError;

/// 限制单次重传保留的内容；不落盘缓存整个请求，也不把整个文件读进内存。
pub(super) const CHUNK_BYTES: usize = 256 * 1024;
const MAX_ATTEMPTS: usize = 3;

#[derive(Deserialize)]
struct CreatedUpload {
    file_id: String,
    upload_session_id: String,
}

#[derive(Deserialize)]
struct UploadProgress {
    file_id: String,
    upload_session_id: String,
    status: String,
    offset_bytes: u64,
    #[serde(default)]
    prefix_sha256: Option<String>,
}

#[derive(Deserialize)]
struct CompletedUpload {
    record: CompletedRecord,
    sha256: String,
}

#[derive(Deserialize)]
struct CompletedRecord {
    #[serde(flatten)]
    metadata: FileMetadata,
    size_bytes: u64,
}

impl FileServiceClient {
    /// 调用方流中断时拒绝完成半文件；后续请求携带同一键可核对前缀并继续。
    pub async fn upload_stream(
        &self,
        task_id: &str,
        owner_id: &str,
        filename: &str,
        content_type: &str,
        idempotency_key: &str,
        mut body: Body,
    ) -> Result<platform_agent_sdk::ArtifactRef, ServiceError> {
        // 相同上传键先查服务端进度，再对照原请求前缀，确认内容没变才继续追加。
        validate_upload_idempotency_key(idempotency_key)?;
        // 同一归属、任务和幂等键由文件服务映射到同一个文件及上传会话。
        let created: CreatedUpload = self.http.post(self.path("/api/v1/files")?)
            .bearer_auth(&self.token)
            .header("Idempotency-Key", idempotency_key)
            .json(&serde_json::json!({"owner_id": owner_id, "task_id": task_id, "filename": filename, "content_type": content_type}))
            .send().await.map_err(|_| ServiceError::unavailable("创建文件响应未确认，未自动重复创建"))?
            .error_for_status().map_err(|_| ServiceError::conflict("文件服务拒绝上传元数据"))?
            .json().await.map_err(|_| ServiceError::internal("文件创建响应格式错误"))?;
        validate_file_id(&created.file_id)?;
        if !created
            .upload_session_id
            .strip_prefix("upload_")
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err(ServiceError::internal("文件服务返回的上传会话无效"));
        }

        // 首先读取服务端实际偏移及已落盘前缀摘要，确认重放的文件内容相同再续传。
        let progress = self
            .confirmed_upload_progress(&created.file_id, true)
            .await?;
        if progress.file_id != created.file_id
            || progress.upload_session_id != created.upload_session_id
            || !["open", "finalizing", "completed"].contains(&progress.status.as_str())
        {
            return Err(ServiceError::conflict("上传会话状态或身份不匹配，停止恢复"));
        }
        let expected_prefix = progress
            .prefix_sha256
            .as_deref()
            .filter(|value| platform_agent_sdk::protocol::valid_sha256(value))
            .ok_or_else(|| ServiceError::conflict("文件服务没有提供有效的已接收前缀摘要"))?;
        let mut size = 0_u64;
        let mut digest = Sha256::new();
        let mut prefix_digest = Sha256::new();
        // 跨请求续传先消费并核对已经落盘的原前缀，这一段只参与摘要，不重复追加。
        let mut prefix_remaining = progress.offset_bytes;
        let mut prefix_verified = prefix_remaining == 0;
        if prefix_verified && expected_prefix != format!("{:x}", Sha256::digest([])) {
            return Err(ServiceError::conflict("空上传前缀摘要与文件服务记录不匹配"));
        }
        // 已完成或正在收尾的文件只允许核对原请求，不再向已封存对象写入。
        let can_append = progress.status == "open";
        let mut pending = Vec::with_capacity(CHUNK_BYTES);
        while let Some(frame) = body.frame().await {
            let frame =
                frame.map_err(|_| ServiceError::unavailable("调用方上传流中断，文件未完成"))?;
            let Ok(data) = frame.into_data() else {
                continue;
            };
            let mut remaining = data.as_ref();
            // 已接收字节只参与摘要核对，不再次写入；前缀不匹配时本次不会追加内容。
            if prefix_remaining > 0 {
                let take = remaining
                    .len()
                    .min(usize::try_from(prefix_remaining).unwrap_or(usize::MAX));
                let prefix = &remaining[..take];
                digest.update(prefix);
                prefix_digest.update(prefix);
                size = size
                    .checked_add(take as u64)
                    .ok_or_else(|| ServiceError::invalid("上传文件大小溢出"))?;
                prefix_remaining -= take as u64;
                remaining = &remaining[take..];
                if prefix_remaining == 0 {
                    let actual = format!("{:x}", prefix_digest.clone().finalize());
                    if actual != expected_prefix {
                        return Err(ServiceError::conflict("重传文件与服务端已接收内容不一致"));
                    }
                    prefix_verified = true;
                }
            }
            if !prefix_verified {
                continue;
            }
            if !can_append {
                // 完成中的对象不能追加；最终大小和摘要检查会拒绝多出或变化的请求体。
                digest.update(remaining);
                size = size
                    .checked_add(remaining.len() as u64)
                    .ok_or_else(|| ServiceError::invalid("上传文件大小溢出"))?;
                continue;
            }
            // 小网络帧合并成块，大网络帧分块，避免一个小帧就发一次跨服务请求。
            while !remaining.is_empty() {
                let take = remaining.len().min(CHUNK_BYTES - pending.len());
                pending.extend_from_slice(&remaining[..take]);
                remaining = &remaining[take..];
                if pending.len() == CHUNK_BYTES {
                    self.flush_chunk(&created, &pending, &mut size, &mut digest)
                        .await?;
                    pending.clear();
                }
            }
        }
        if !pending.is_empty() {
            self.flush_chunk(&created, &pending, &mut size, &mut digest)
                .await?;
        }
        if prefix_remaining != 0 {
            return Err(ServiceError::conflict(
                "重传内容短于服务端已接收前缀，不能恢复上传",
            ));
        }
        let sha256 = format!("{:x}", digest.finalize());
        let completed = self.complete_confirmed(&created.file_id).await?;
        let metadata = &completed.record.metadata;
        if metadata.file_id != created.file_id
            || metadata.task_id.as_deref() != Some(task_id)
            || metadata.owner_id.as_deref() != Some(owner_id)
            || metadata.file_state != "available"
            || metadata.object_state != "present"
            || completed.record.size_bytes != size
            || canonical_file_sha256(&completed.sha256).map_err(ServiceError::internal)? != sha256
            || metadata.sha256.as_deref() != Some(&sha256)
        {
            return Err(ServiceError::conflict(
                "上传完成后的大小、摘要、归属或状态不匹配",
            ));
        }
        Ok(platform_agent_sdk::ArtifactRef {
            artifact_id: String::new(),
            file_id: created.file_id,
            sha256,
            artifact_type: content_type.to_owned(),
            name: Some(filename.to_owned()),
        })
    }

    /// 仅在整个块确认后累计总长度与摘要；重试过程中不会重复计算同一段。
    async fn flush_chunk(
        &self,
        upload: &CreatedUpload,
        bytes: &[u8],
        size: &mut u64,
        digest: &mut Sha256,
    ) -> Result<(), ServiceError> {
        let end = size
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| ServiceError::invalid("上传文件大小溢出"))?;
        self.append_confirmed(upload, *size, Bytes::copy_from_slice(bytes))
            .await?;
        digest.update(bytes);
        *size = end;
        Ok(())
    }

    /// 失败响应不代表未写入；只有服务端偏移位于本块范围内才允许补传。
    async fn append_confirmed(
        &self,
        upload: &CreatedUpload,
        start: u64,
        bytes: Bytes,
    ) -> Result<(), ServiceError> {
        // 每个块失败后先查真实偏移，只补本块剩余字节，避免重复落盘。
        let end = start + bytes.len() as u64;
        let mut offset = start;
        for attempt in 0..MAX_ATTEMPTS {
            let sent = self
                .http
                .put(self.path(&format!("/api/v1/files/{}/content", upload.file_id))?)
                .bearer_auth(&self.token)
                .header("Upload-Offset", offset)
                .body(bytes.slice((offset - start) as usize..))
                .send()
                .await;
            // 文件服务读取流中断会返回 400；只有偏移前进才能证明发生了部分写入。
            let mut requires_progress = false;
            match sent {
                Ok(response) if response.status().is_success() => return Ok(()),
                Ok(response) if response.status() == StatusCode::BAD_REQUEST => {
                    requires_progress = true;
                }
                Ok(response) if !can_retry(response.status()) => {
                    return Err(ServiceError::conflict("文件服务拒绝上传内容，不自动重试"));
                }
                _ => {}
            }
            // 先取到已确认进度再发内容；查询也失败时，不能盲发旧偏移。
            let progress = self
                .confirmed_upload_progress(&upload.file_id, false)
                .await?;
            if progress.file_id != upload.file_id
                || progress.upload_session_id != upload.upload_session_id
                || progress.status != "open"
                || progress.offset_bytes < offset
                || progress.offset_bytes > end
            {
                return Err(ServiceError::conflict(
                    "上传进度与当前数据块不一致，停止续传",
                ));
            }
            if requires_progress && progress.offset_bytes == offset {
                return Err(ServiceError::conflict(
                    "文件服务拒绝内容且进度未前进，停止重试",
                ));
            }
            offset = progress.offset_bytes;
            if offset == end {
                return Ok(());
            }
            if attempt + 1 < MAX_ATTEMPTS {
                retry_delay(attempt).await;
            }
        }
        Err(ServiceError::unavailable(
            "上传内容仍未确认，保留会话等待核对",
        ))
    }

    /// 进度接口短暂不可用时只重查，不重发内容；超过查询预算直接结束本次代理。
    async fn confirmed_upload_progress(
        &self,
        file_id: &str,
        include_prefix_digest: bool,
    ) -> Result<UploadProgress, ServiceError> {
        let mut progress_url = self.path(&format!("/api/v1/files/{file_id}/upload"))?;
        if include_prefix_digest {
            progress_url
                .query_pairs_mut()
                .append_pair("include_prefix_digest", "true");
        }
        for attempt in 0..MAX_ATTEMPTS {
            let queried = self
                .http
                .get(progress_url.clone())
                .bearer_auth(&self.token)
                .send()
                .await;
            match queried {
                Ok(response) if response.status().is_success() => {
                    return response
                        .json()
                        .await
                        .map_err(|_| ServiceError::internal("上传进度响应损坏"));
                }
                Ok(response) if !can_retry(response.status()) => {
                    return Err(ServiceError::conflict("文件服务拒绝查询上传进度"));
                }
                _ => {}
            }
            if attempt + 1 < MAX_ATTEMPTS {
                retry_delay(attempt).await;
            }
        }
        Err(ServiceError::unavailable(
            "无法确认上传进度，未重复发送内容",
        ))
    }

    /// 文件服务完成入口本身幂等；只对同一个 file_id 重试，不创建新文件。
    async fn complete_confirmed(&self, file_id: &str) -> Result<CompletedUpload, ServiceError> {
        // 完成接口按原 file_id 幂等重试，不新建文件，也不重新上传正文。
        for attempt in 0..MAX_ATTEMPTS {
            let result = self
                .http
                .post(self.path(&format!("/api/v1/files/{file_id}/complete"))?)
                .bearer_auth(&self.token)
                .send()
                .await;
            match result {
                Ok(response) if response.status().is_success() => {
                    // 响应体也可能在传输途中断开；重试幂等完成入口可重新取得同一结果。
                    if let Ok(completed) = response.json().await {
                        return Ok(completed);
                    }
                }
                Ok(response) if !can_retry(response.status()) => {
                    return Err(ServiceError::conflict("交付文件验证失败，不自动重试"));
                }
                _ => {}
            }
            if attempt + 1 < MAX_ATTEMPTS {
                retry_delay(attempt).await;
            }
        }
        Err(ServiceError::unavailable(
            "文件完成状态未确认，保留会话等待核对",
        ))
    }
}

fn can_retry(status: StatusCode) -> bool {
    // 只把限流、暂时服务故障和偏移冲突纳入恢复；确定的业务拒绝不能无限重试。
    status.is_server_error()
        || status == StatusCode::CONFLICT
        || status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
}

/// 上传恢复必须使用可稳定重放的 ASCII 键，且不能把任意头内容带到文件服务。
fn validate_upload_idempotency_key(value: &str) -> Result<(), ServiceError> {
    if (16..=128).contains(&value.len())
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || byte == b'-'
                || byte == b'_'
                || byte == b'.'
                || byte == b':'
        })
    {
        Ok(())
    } else {
        Err(ServiceError::invalid("上传 Idempotency-Key 格式无效"))
    }
}

async fn retry_delay(attempt: usize) {
    tokio::time::sleep(Duration::from_millis(100 * (attempt as u64 + 1))).await;
}
