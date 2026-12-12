use std::{
    format,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{
    Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::{matches, vec};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
};
use uuid::Uuid;

const FILES_SQL: &str = include_str!("../文件服务 SQLite 建表.sql");
#[cfg(test)]
mod access_audit;
mod audit;
mod references;
#[cfg(test)]
mod upload_audit;
pub use references::{ReconcileReferencesRequest, ReferenceRequest};

#[derive(Clone)]
pub struct FileStore {
    pool: SqlitePool,
    objects_root: PathBuf,
    max_upload_bytes: u64,
    max_storage_bytes: Option<u64>,
    // 多个分块同时写同一临时文件会打乱偏移，先用简单锁串行保护上传变更。
    upload_lock: Arc<Mutex<()>>,
    // HTTP 请求级锁，防止两个上传流交错追加；与分块存储锁分开，避免重入死锁。
    content_lock: Arc<Mutex<()>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileRecord {
    pub file_id: String,
    pub task_id: Option<String>,
    pub owner_id: Option<String>,
    pub original_name: String,
    pub safe_display_name: String,
    pub content_type: Option<String>,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub object_path: Option<String>,
    pub file_state: String,
    pub object_state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UploadResult {
    pub record: FileRecord,
    pub sha256: String,
}

/// 管理页面展示的业务用量；剩余容量不预留给尚未写入的上传会话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StorageUsage {
    pub used_bytes: u64,
    pub limit_bytes: Option<u64>,
    pub remaining_bytes: Option<u64>,
    pub max_upload_bytes: u64,
}

/// 从磁盘长度读取续传位置，不能只依赖上次 SQL 提交的进度。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UploadProgress {
    pub file_id: String,
    pub upload_session_id: String,
    pub status: String,
    pub offset_bytes: u64,
    pub expected_size_bytes: Option<u64>,
    pub expires_at: String,
    // 仅恢复跨请求上传时返回；常规分块查询不重复扫描整份临时文件。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantResult {
    pub grant_id: String,
    pub token: String,
    pub expires_at: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedFile {
    pub record: FileRecord,
    pub grant_id: String,
}

/// 已通过授权且已打开对象的文件访问；文件句柄在删除可开始前取得。
pub struct OpenedAuthorizedFile {
    pub record: FileRecord,
    pub file: fs::File,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletionProcessResult {
    /// 当前没有到期的清理任务。
    NoWork,
    /// 对象已删除，数据库状态已经落为 deleted。
    Completed,
    /// 物理删除失败，任务保留为 pending 并等待下次重试。
    RetryScheduled,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RecoveryReport {
    pub expired_upload_sessions: u64,
    pub missing_objects: u64,
    pub queued_deletions: u64,
    pub quarantined_objects: u64,
}

impl FileStore {
    /// 仅在独占实例锁取得后执行一次。处理中断的清理任务重新排队；已删对象按幂等方式完成。
    pub async fn recover_deletion_claims(&self) -> Result<(), String> {
        // 独占实例锁保证旧进程已经退出，才可以把它未完成的清理任务重新排队。
        sqlx::query("UPDATE deletion_jobs SET status = 'pending', available_at = ? WHERE status = 'processing'")
            .bind(now_string()).execute(&self.pool).await.map_err(|_| "无法恢复中断的物理清理任务".to_owned())?;
        Ok(())
    }
    pub async fn open(
        database_path: &Path,
        objects_root: &Path,
        max_upload_bytes: u64,
        max_storage_bytes: Option<u64>,
    ) -> Result<Self, String> {
        Self::open_with_journal_mode(
            database_path,
            objects_root,
            max_upload_bytes,
            max_storage_bytes,
            SqliteJournalMode::Wal,
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn open_for_tests(
        database_path: &Path,
        objects_root: &Path,
        max_upload_bytes: u64,
        max_storage_bytes: Option<u64>,
    ) -> Result<Self, String> {
        // Windows 测试结束时需要尽快释放 SQLite 文件句柄，DELETE 日志模式更适合临时目录清理。
        Self::open_with_journal_mode(
            database_path,
            objects_root,
            max_upload_bytes,
            max_storage_bytes,
            SqliteJournalMode::Delete,
        )
        .await
    }

    async fn open_with_journal_mode(
        database_path: &Path,
        objects_root: &Path,
        max_upload_bytes: u64,
        max_storage_bytes: Option<u64>,
        journal_mode: SqliteJournalMode,
    ) -> Result<Self, String> {
        if let Some(parent) = database_path.parent() {
            fs::create_dir_all(parent)
                .await
                .map_err(|_| "无法创建文件服务数据库目录".to_owned())?;
        }
        fs::create_dir_all(objects_root)
            .await
            .map_err(|_| "无法创建文件对象目录".to_owned())?;

        // 数据库路径来自配置，建表和文件对象都落在磁盘；重启后继续打开同一份数据。
        let options = SqliteConnectOptions::new()
            .filename(database_path)
            .create_if_missing(true)
            .journal_mode(journal_mode);
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await
            .map_err(|_| "无法打开文件服务 SQLite".to_owned())?;
        apply_schema(&pool).await?;

        Ok(Self {
            pool,
            objects_root: objects_root.to_owned(),
            max_upload_bytes,
            max_storage_bytes,
            upload_lock: Arc::new(Mutex::new(())),
            content_lock: Arc::new(Mutex::new(())),
        })
    }

    /// 测试和正常关机时关闭 SQLite 池，确保 WAL 数据完整落盘。
    pub async fn close(self) {
        self.pool.close().await;
    }

    pub async fn lock_content(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.content_lock.lock().await
    }

    pub async fn create_upload(
        &self,
        owner_id: Option<&str>,
        task_id: Option<&str>,
        original_name: &str,
        content_type: Option<&str>,
        expected_size: Option<u64>,
        expected_sha256: Option<&str>,
    ) -> Result<(String, String), String> {
        self.create_upload_with_idempotency(
            owner_id,
            task_id,
            original_name,
            content_type,
            expected_size,
            expected_sha256,
            None,
        )
        .await
    }

    /// 稳定幂等键映射到同一个文件记录，使后端进程重启后也能找到未完成上传。
    #[allow(clippy::too_many_arguments)]
    pub async fn create_upload_with_idempotency(
        &self,
        owner_id: Option<&str>,
        task_id: Option<&str>,
        original_name: &str,
        content_type: Option<&str>,
        expected_size: Option<u64>,
        expected_sha256: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<(String, String), String> {
        let _upload_guard = self.upload_lock.lock().await;
        let safe_name = safe_display_name(original_name);
        if safe_name.is_empty() {
            return Err("文件名不能为空".to_owned());
        }
        if expected_size.is_some_and(|size| size > self.max_upload_bytes || size > i64::MAX as u64)
        {
            return Err("文件超过服务端大小限制".to_owned());
        }

        // 相同幂等键先找原会话；只有归属、文件描述和预期内容都一致才允许重放。
        let file_id = match idempotency_key {
            Some(key) => {
                let file_id = idempotent_file_id(owner_id, task_id, key)?;
                if let Some(session_id) = self
                    .existing_idempotent_upload(
                        &file_id,
                        owner_id,
                        task_id,
                        original_name,
                        &safe_name,
                        content_type,
                        expected_size,
                        expected_sha256,
                    )
                    .await?
                {
                    return Ok((file_id, session_id));
                }
                file_id
            }
            None => format!("file_{}", Uuid::new_v4().simple()),
        };
        let version_id = format!("fver_{}", Uuid::new_v4().simple());
        let session_id = format!("upload_{}", Uuid::new_v4().simple());
        let temp_path = self.temp_path(&session_id);
        if let Some(parent) = temp_path.parent() {
            fs::create_dir_all(parent)
                .await
                .map_err(|_| "无法创建临时对象目录".to_owned())?;
        }
        let now = now_string();
        // 上传会话只保留一小时；到期后由恢复扫描登记失败，保留残留对象供核对。
        let expires_at = add_seconds(&now, 3600);

        // 已知大小在创建时预检；这里没有预占容量，真正追加时仍必须重新检查。
        if let Some(quota) = self.max_storage_bytes {
            let used = self.storage_usage_bytes(None).await?;
            if expected_size.is_some_and(|size| used.saturating_add(size) > quota) {
                return Err("文件服务存储配额不足".to_owned());
            }
        }

        // 文件、版本、上传会话必须一起提交，避免只留下其中一张表的半条业务记录。
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| "无法开始创建文件事务".to_owned())?;
        sqlx::query(
            "INSERT INTO files (file_id, owner_id, task_id, original_name, safe_display_name, content_type, size_bytes, current_version, object_state, file_state, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, 0, '1', 'temporary', 'uploading', ?, ?)",
        )
        .bind(&file_id)
        .bind(owner_id)
        .bind(task_id)
        .bind(original_name)
        .bind(&safe_name)
        .bind(content_type)
        .bind(&now)
        .bind(&now)
        .execute(&mut *transaction)
        .await
        .map_err(|_| "无法创建文件记录".to_owned())?;

        sqlx::query(
            "INSERT INTO file_versions (file_version_id, file_id, version_no, original_name, safe_display_name, content_type, size_bytes, object_state, created_at) VALUES (?, ?, '1', ?, ?, ?, 0, 'temporary', ?)",
        )
        .bind(&version_id)
        .bind(&file_id)
        .bind(original_name)
        .bind(&safe_name)
        .bind(content_type)
        .bind(&now)
        .execute(&mut *transaction)
        .await
        .map_err(|_| "无法创建文件版本记录".to_owned())?;

        sqlx::query(
            "INSERT INTO upload_sessions (upload_session_id, file_id, file_version_id, temp_path, expected_size_bytes, expected_sha256, received_size_bytes, received_parts, status, expires_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, 0, 0, 'open', ?, ?, ?)",
        )
        .bind(&session_id)
        .bind(&file_id)
        .bind(&version_id)
        // 持久化相对路径，备份恢复到另一台机器时不依赖原来的磁盘位置。
        .bind(format!(".tmp/{session_id}.part"))
        .bind(expected_size.map(|value| value as i64))
        .bind(expected_sha256)
        .bind(&expires_at)
        .bind(&now)
        .bind(&now)
        .execute(&mut *transaction)
        .await
        .map_err(|_| "无法创建上传会话".to_owned())?;

        // 临时文件创建失败就不提交数据库；创建后提交失败的残留由恢复扫描识别。
        fs::File::create(&temp_path)
            .await
            .map_err(|_| "无法创建临时对象".to_owned())?;
        // 只记会话和声明长度，不把原始文件内容、摘要或临时磁盘路径写入审计详情。
        audit::write_event(
            &mut transaction,
            &file_id,
            "file_upload_started",
            "success",
            &serde_json::json!({
                "upload_session_id":session_id,
                "expected_size_bytes":expected_size,
                "owner_id":owner_id,
                "task_id":task_id
            }),
        )
        .await?;
        transaction
            .commit()
            .await
            .map_err(|_| "无法提交创建文件事务".to_owned())?;
        Ok((file_id, session_id))
    }

    /// 重放必须匹配原上传的归属和描述；不同请求不能借同一个键覆盖文件。
    #[allow(clippy::too_many_arguments)]
    async fn existing_idempotent_upload(
        &self,
        file_id: &str,
        owner_id: Option<&str>,
        task_id: Option<&str>,
        original_name: &str,
        safe_name: &str,
        content_type: Option<&str>,
        expected_size: Option<u64>,
        expected_sha256: Option<&str>,
    ) -> Result<Option<String>, String> {
        let row = sqlx::query("SELECT f.owner_id, f.task_id, f.original_name, f.safe_display_name, f.content_type, u.upload_session_id, u.expected_size_bytes, u.expected_sha256 FROM files f JOIN upload_sessions u ON u.file_id = f.file_id WHERE f.file_id = ? ORDER BY u.created_at DESC LIMIT 1")
            .bind(file_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| "无法查询幂等上传记录".to_owned())?;
        let Some(row) = row else {
            return Ok(None);
        };
        let saved_owner: Option<String> = row
            .try_get("owner_id")
            .map_err(|_| "幂等上传归属记录损坏".to_owned())?;
        let saved_task: Option<String> = row
            .try_get("task_id")
            .map_err(|_| "幂等上传任务记录损坏".to_owned())?;
        let saved_name: String = row
            .try_get("original_name")
            .map_err(|_| "幂等上传文件名记录损坏".to_owned())?;
        let saved_safe_name: String = row
            .try_get("safe_display_name")
            .map_err(|_| "幂等上传显示名记录损坏".to_owned())?;
        let saved_content_type: Option<String> = row
            .try_get("content_type")
            .map_err(|_| "幂等上传类型记录损坏".to_owned())?;
        let saved_size: Option<i64> = row
            .try_get("expected_size_bytes")
            .map_err(|_| "幂等上传大小记录损坏".to_owned())?;
        let saved_sha: Option<String> = row
            .try_get("expected_sha256")
            .map_err(|_| "幂等上传摘要记录损坏".to_owned())?;
        if saved_owner.as_deref() != owner_id
            || saved_task.as_deref() != task_id
            || saved_name != original_name
            || saved_safe_name != safe_name
            || saved_content_type.as_deref() != content_type
            || saved_size != expected_size.map(|value| value as i64)
            || saved_sha.as_deref() != expected_sha256
        {
            return Err("幂等键已用于不同文件或归属".to_owned());
        }
        let session_id: String = row
            .try_get("upload_session_id")
            .map_err(|_| "幂等上传会话记录损坏".to_owned())?;
        if !is_session_id(&session_id) {
            return Err("幂等上传会话编号无效".to_owned());
        }
        Ok(Some(session_id))
    }

    // 旧式无偏移入口仅供现有测试辅助；生产调用必须使用带偏移校验的 append_upload_at。
    #[cfg(test)]
    async fn append_upload(&self, session_id: &str, body: &[u8]) -> Result<(), String> {
        self.append_upload_checked(session_id, None, body)
            .await
            .map(|_| ())
    }

    /// 起始偏移必须等于磁盘当前长度。旧请求重发会冲突，客户端查进度后只发送剩余内容。
    pub async fn append_upload_at(
        &self,
        session_id: &str,
        offset: u64,
        body: &[u8],
    ) -> Result<u64, String> {
        self.append_upload_checked(session_id, Some(offset), body)
            .await
    }

    async fn append_upload_checked(
        &self,
        session_id: &str,
        offset: Option<u64>,
        body: &[u8],
    ) -> Result<u64, String> {
        // 创建、追加和完成共用上传锁，配额检查与后续写入不能被另一个上传穿插。
        let _upload_guard = self.upload_lock.lock().await;
        // 先检查会话仍有效且开放；过期、取消或已完成的会话都不能继续写入。
        let row = sqlx::query(
            "SELECT expected_size_bytes, status FROM upload_sessions WHERE upload_session_id = ? AND expires_at > ?",
        )
        .bind(session_id)
        .bind(now_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| "无法查询上传会话".to_owned())?
        .ok_or_else(|| "上传会话不存在".to_owned())?;
        let status: String = row
            .try_get("status")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        if status != "open" {
            return Err("上传会话已经关闭".to_owned());
        }
        let expected: Option<i64> = row
            .try_get("expected_size_bytes")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        if !session_id.starts_with("upload_")
            || !session_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err("上传会话编号无效".to_owned());
        }
        let path = self.temp_path(session_id);
        // 续传位置以磁盘已写入长度为准，不能把数据库尚未确认的字节再次追加。
        let disk_size = fs::metadata(&path)
            .await
            .map_err(|_| "临时对象不存在".to_owned())?
            .len();
        if offset.is_some_and(|expected| expected != disk_size) {
            return Err("上传偏移冲突，请重新查询进度".to_owned());
        }
        let disk_size = i64::try_from(disk_size).map_err(|_| "文件大小超出支持范围".to_owned())?;
        let new_size = disk_size.saturating_add(body.len() as i64);
        if new_size < 0
            || new_size as u64 > self.max_upload_bytes
            || expected.is_some_and(|size| new_size > size)
        {
            return Err("上传内容超过允许大小".to_owned());
        }
        if let Some(quota) = self.max_storage_bytes {
            let used_without_current = self.storage_usage_bytes(Some(session_id)).await?;
            let new_size = u64::try_from(new_size).map_err(|_| "上传内容大小无效".to_owned())?;
            if used_without_current.saturating_add(new_size) > quota {
                return Err("文件服务存储配额不足".to_owned());
            }
        }
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .await
            .map_err(|_| "无法打开临时对象".to_owned())?;
        file.write_all(body)
            .await
            .map_err(|_| "无法写入临时对象".to_owned())?;
        file.flush()
            .await
            .map_err(|_| "无法刷新临时对象".to_owned())?;
        // 客户端收到确认后会丢弃此前的分片；确认前必须把内容交给持久存储。
        file.sync_data()
            .await
            .map_err(|_| "无法持久化临时对象".to_owned())?;

        // 先把本次分片同步到磁盘，再记录进度；SQL 失败后客户端应重新查偏移恢复。
        sqlx::query("UPDATE upload_sessions SET received_size_bytes = ?, updated_at = ? WHERE upload_session_id = ? AND status = 'open'")
            .bind(new_size)
            .bind(now_string())
            .bind(session_id)
            .execute(&self.pool)
            .await
            .map_err(|_| "无法更新上传进度".to_owned())?;
        Ok(new_size as u64)
    }

    pub async fn complete_upload(&self, session_id: &str) -> Result<UploadResult, String> {
        let _upload_guard = self.upload_lock.lock().await;
        let row = sqlx::query("SELECT file_id, file_version_id, expected_size_bytes, expected_sha256, status, expires_at FROM upload_sessions WHERE upload_session_id = ?")
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| "无法查询上传会话".to_owned())?
            .ok_or_else(|| "上传会话不存在".to_owned())?;
        let status: String = row
            .try_get("status")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        let file_id: String = row
            .try_get("file_id")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        // completed 可以跨过会话到期时间重读结果，但删除、缺失对象不能冒充完成成功。
        if status == "completed" {
            return self.completed_upload_result(&file_id, true).await;
        }
        let expires_at: String = row
            .try_get("expires_at")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        if status != "open" || expires_at <= now_string() {
            return Err("上传会话已关闭或已过期".to_owned());
        }
        let version_id: String = row
            .try_get("file_version_id")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        if !session_id.starts_with("upload_")
            || !session_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err("上传会话编号无效".to_owned());
        }
        let temp_path = self.temp_path(session_id);
        let expected_size: Option<i64> = row
            .try_get("expected_size_bytes")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        let expected_sha: Option<String> = row
            .try_get("expected_sha256")
            .map_err(|_| "上传会话数据损坏".to_owned())?;

        if !is_generated_file_id(&file_id) {
            return Err("文件记录中的编号无效".to_owned());
        }
        let object_path = self.object_path(&file_id);
        // 重命名成功后数据库提交失败，重试须核验同一个正式对象，不能再要求临时文件存在。
        let already_moved = !fs::try_exists(&temp_path)
            .await
            .map_err(|_| "无法检查临时对象".to_owned())?;
        let source_path = if already_moved {
            &object_path
        } else {
            &temp_path
        };
        let mut temp_file = fs::File::open(source_path)
            .await
            .map_err(|_| "无法读取临时对象".to_owned())?;
        // 分块重算全文件摘要和长度，确认实际内容完整；不只相信客户端声明的大小。
        let mut hasher = Sha256::new();
        let mut buffer = [0_u8; 64 * 1024];
        let mut size = 0_u64;
        loop {
            let read_count = temp_file
                .read(&mut buffer)
                .await
                .map_err(|_| "无法读取临时对象".to_owned())?;
            if read_count == 0 {
                break;
            }
            size = size
                .checked_add(read_count as u64)
                .ok_or_else(|| "文件大小超出支持范围".to_owned())?;
            hasher.update(&buffer[..read_count]);
        }
        let size = i64::try_from(size).map_err(|_| "文件大小超出支持范围".to_owned())?;
        // 完成操作也核对实际内容，防止服务重启调小限额后把旧的大上传转为可用文件。
        if size as u64 > self.max_upload_bytes {
            return Err("上传内容超过允许大小".to_owned());
        }
        if let Some(quota) = self.max_storage_bytes {
            let others = self.storage_usage_bytes(Some(session_id)).await?;
            if others.saturating_add(size as u64) > quota {
                return Err("文件服务存储配额不足".to_owned());
            }
        }
        if expected_size.is_some_and(|value| value != size) {
            return Err("上传大小与预期不一致".to_owned());
        }
        let digest = digest_to_hex(hasher.finalize().as_slice());
        let expected_sha = expected_sha
            .as_deref()
            .map(|value| value.strip_prefix("sha256:").unwrap_or(value));
        if expected_sha.is_some_and(|value| !constant_time_equal(value, &digest)) {
            return Err("上传摘要与预期不一致".to_owned());
        }

        // 先关闭读取句柄再重命名，兼容 Windows；正式对象与临时对象同时存在时拒绝自动覆盖。
        drop(temp_file);
        if let Some(parent) = object_path.parent() {
            fs::create_dir_all(parent)
                .await
                .map_err(|_| "无法创建对象分片目录".to_owned())?;
        }
        if !already_moved {
            if fs::try_exists(&object_path)
                .await
                .map_err(|_| "无法检查正式对象".to_owned())?
            {
                return Err("临时对象与正式对象同时存在，需要人工核对".to_owned());
            }
            fs::rename(&temp_path, &object_path)
                .await
                .map_err(|_| "无法原子移动文件对象".to_owned())?;
        }
        let now = now_string();
        let relative_path = object_path
            .strip_prefix(&self.objects_root)
            .unwrap_or(&object_path)
            .to_string_lossy()
            .replace('\\', "/");
        let sha256 = format!("sha256:{digest}");

        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| "无法开始文件完成事务".to_owned())?;
        // 文件已移动到正式路径后，才将会话、文件、版本一起改为可用；事务失败保留重试依据。
        let completed_session = sqlx::query("UPDATE upload_sessions SET status = 'completed', completed_at = ?, updated_at = ? WHERE upload_session_id = ? AND status = 'open'")
            .bind(&now)
            .bind(&now)
            .bind(session_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法完成上传会话".to_owned())?;
        if completed_session.rows_affected() != 1 {
            return Err("上传会话已被其他请求完成".to_owned());
        }
        sqlx::query("UPDATE files SET size_bytes = ?, sha256 = ?, object_path = ?, object_state = 'present', file_state = 'available', updated_at = ? WHERE file_id = ?")
            .bind(size)
            .bind(&sha256)
            .bind(&relative_path)
            .bind(&now)
            .bind(&file_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法更新文件状态".to_owned())?;
        sqlx::query("UPDATE file_versions SET size_bytes = ?, sha256 = ?, object_path = ?, object_state = 'present', verified_at = ? WHERE file_version_id = ?")
            .bind(size)
            .bind(&sha256)
            .bind(&relative_path)
            .bind(&now)
            .bind(&version_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法更新文件版本".to_owned())?;
        // 完成事件只记录长度；完整内容和 SHA-256 仍保存在文件版本业务字段中。
        audit::write_event(
            &mut transaction,
            &file_id,
            "file_upload_completed",
            "success",
            &serde_json::json!({"upload_session_id":session_id,"size_bytes":size}),
        )
        .await?;
        transaction
            .commit()
            .await
            .map_err(|_| "无法提交文件完成事务".to_owned())?;

        let record = self
            .get_file(&file_id)
            .await?
            .ok_or_else(|| "文件完成后记录不存在".to_owned())?;
        Ok(UploadResult { record, sha256 })
    }

    pub async fn get_file(&self, file_id: &str) -> Result<Option<FileRecord>, String> {
        let row = sqlx::query("SELECT file_id, task_id, owner_id, original_name, safe_display_name, content_type, size_bytes, sha256, object_path, file_state, object_state FROM files WHERE file_id = ?")
            .bind(file_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| "无法查询文件".to_owned())?;
        row.map(|row| {
            Ok(FileRecord {
                task_id: row
                    .try_get("task_id")
                    .map_err(|_| "文件记录损坏".to_owned())?,
                owner_id: row
                    .try_get("owner_id")
                    .map_err(|_| "文件记录损坏".to_owned())?,
                file_id: row
                    .try_get("file_id")
                    .map_err(|_| "文件记录损坏".to_owned())?,
                original_name: row
                    .try_get("original_name")
                    .map_err(|_| "文件记录损坏".to_owned())?,
                safe_display_name: row
                    .try_get("safe_display_name")
                    .map_err(|_| "文件记录损坏".to_owned())?,
                content_type: row
                    .try_get("content_type")
                    .map_err(|_| "文件记录损坏".to_owned())?,
                size_bytes: row
                    .try_get::<i64, _>("size_bytes")
                    .map_err(|_| "文件记录损坏".to_owned())?
                    .max(0) as u64,
                sha256: row
                    .try_get("sha256")
                    .map_err(|_| "文件记录损坏".to_owned())?,
                object_path: row
                    .try_get("object_path")
                    .map_err(|_| "文件记录损坏".to_owned())?,
                file_state: row
                    .try_get("file_state")
                    .map_err(|_| "文件记录损坏".to_owned())?,
                object_state: row
                    .try_get("object_state")
                    .map_err(|_| "文件记录损坏".to_owned())?,
            })
        })
        .transpose()
    }

    /// 查询与追加共用上传锁，避免完成上传转移对象时读取到两个阶段的混合结果。
    pub async fn storage_usage(&self) -> Result<StorageUsage, String> {
        let _upload_guard = self.upload_lock.lock().await;
        let used_bytes = self.storage_usage_bytes(None).await?;
        Ok(StorageUsage {
            used_bytes,
            limit_bytes: self.max_storage_bytes,
            remaining_bytes: self
                .max_storage_bytes
                .map(|limit| limit.saturating_sub(used_bytes)),
            max_upload_bytes: self.max_upload_bytes,
        })
    }

    /// 统计正式文件记录和未完成上传，作为服务可管理文件用量的配额口径。
    ///
    /// 未完成上传同时核对数据库进度和临时文件长度，磁盘已写入但进度尚未落库时也会计入。
    /// 这不是整个磁盘的硬上限：隔离目录或无会话记录的孤儿对象仍需独立清理和磁盘监控。
    /// 当前上传会话可以排除，调用方随后再把本次追加后的字节计入，避免重复计算。
    async fn storage_usage_bytes(&self, exclude_session_id: Option<&str>) -> Result<u64, String> {
        // 正式文件和开放上传分别统计，追加调用排除自身后再加新长度，避免重复占用。
        let present_row = sqlx::query(
            "SELECT COALESCE(SUM(size_bytes), 0) AS total_size, COALESCE(MIN(size_bytes), 0) AS minimum_size FROM files WHERE file_state IN ('uploading', 'available', 'deleting')",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|_| "无法读取文件服务存储用量".to_owned())?;
        let present: i64 = present_row
            .try_get("total_size")
            .map_err(|_| "文件服务存储用量损坏".to_owned())?;
        let minimum: i64 = present_row
            .try_get("minimum_size")
            .map_err(|_| "文件服务存储用量损坏".to_owned())?;
        // 负数用量表示账本损坏，直接拒绝；不能将它当作额外可用空间。
        if minimum < 0 {
            return Err("文件服务存储用量损坏".to_owned());
        }
        let sessions = if let Some(session_id) = exclude_session_id {
            sqlx::query(
                "SELECT upload_session_id, file_id, received_size_bytes FROM upload_sessions WHERE status = 'open' AND upload_session_id <> ?",
            )
            .bind(session_id)
            .fetch_all(&self.pool)
            .await
        } else {
            sqlx::query(
                "SELECT upload_session_id, file_id, received_size_bytes FROM upload_sessions WHERE status = 'open'",
            )
            .fetch_all(&self.pool)
            .await
        }
        .map_err(|_| "无法读取上传临时用量".to_owned())?;
        let mut temporary_total = 0_u64;
        for row in sessions {
            let session_id: String = row
                .try_get("upload_session_id")
                .map_err(|_| "上传会话数据损坏".to_owned())?;
            if !is_session_id(&session_id) {
                return Err("上传会话编号无效".to_owned());
            }
            let file_id: String = row
                .try_get("file_id")
                .map_err(|_| "上传会话数据损坏".to_owned())?;
            if !is_generated_file_id(&file_id) {
                return Err("上传会话文件编号无效".to_owned());
            }
            let received: i64 = row
                .try_get("received_size_bytes")
                .map_err(|_| "上传会话数据损坏".to_owned())?;
            let received = u64::try_from(received).map_err(|_| "上传临时用量损坏".to_owned())?;
            let temporary_size = match fs::metadata(self.temp_path(&session_id)).await {
                Ok(metadata) => metadata.len(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
                Err(_) => return Err("无法读取上传临时用量".to_owned()),
            };
            // 完成上传先重命名临时文件再提交数据库；两步之间中断时也计入正式对象。
            let object_size = match fs::metadata(self.object_path(&file_id)).await {
                Ok(metadata) => metadata.len(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
                Err(_) => return Err("无法读取上传临时用量".to_owned()),
            };
            // 取数据库进度、临时文件和正式对象的最大值，避免中断时低估占用。
            temporary_total = temporary_total
                .checked_add(received.max(temporary_size).max(object_size))
                .ok_or_else(|| "上传临时用量超出支持范围".to_owned())?;
        }
        let present = u64::try_from(present).map_err(|_| "文件服务存储用量损坏".to_owned())?;
        present
            .checked_add(temporary_total)
            .ok_or_else(|| "文件服务存储用量超出支持范围".to_owned())
    }

    pub async fn create_grant(
        &self,
        file_id: &str,
        action: &str,
        subject_id: Option<&str>,
        ttl_seconds: i64,
        max_uses: Option<i64>,
    ) -> Result<GrantResult, String> {
        // 授权、删除和引用共用上传锁，保证文件状态检查后不会在本实例内被并发删除。
        let _upload_guard = self.upload_lock.lock().await;
        // 分享权限只支持预览或下载；期限和次数都在发令牌时检查，避免无法管控的授权。
        if !matches!(action, "read" | "download") {
            return Err("不支持的文件授权动作".to_owned());
        }
        if !(1..=7 * 24 * 3600).contains(&ttl_seconds) {
            return Err("授权有效期必须在 1 秒到 7 天之间".to_owned());
        }
        if max_uses.is_some_and(|value| value <= 0) {
            return Err("最大使用次数必须大于 0".to_owned());
        }
        let record = self
            .get_file(file_id)
            .await?
            .ok_or_else(|| "文件不存在".to_owned())?;
        if record.file_state != "available" || record.object_state != "present" {
            return Err("文件当前不可访问".to_owned());
        }
        // 原始令牌只在签发响应中返回，数据库保存摘要；拿到数据库也不能直接还原链接。
        let token = format!("st_{}", Uuid::new_v4().simple());
        let grant_id = format!("grant_{}", Uuid::new_v4().simple());
        let now = now_string();
        let expires_at = add_seconds(&now, ttl_seconds);
        let digest = sha256_hex(token.as_bytes());
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| "无法开始创建文件授权事务".to_owned())?;
        sqlx::query("INSERT INTO access_grants (grant_id, file_id, token_digest, action, subject_id, max_uses, used_count, expires_at, created_at) VALUES (?, ?, ?, ?, ?, ?, 0, ?, ?)")
            .bind(&grant_id)
            .bind(file_id)
            .bind(digest)
            .bind(action)
            .bind(subject_id)
            .bind(max_uses)
            .bind(&expires_at)
            .bind(&now)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法创建文件授权".to_owned())?;
        // 只记录授权编号、动作和主体，不记录原始分享令牌或摘要。
        audit::write_event(
            &mut transaction,
            file_id,
            "file_grant_created",
            "success",
            &serde_json::json!({"grant_id":grant_id,"action":action,"subject_id":subject_id}),
        )
        .await?;
        transaction
            .commit()
            .await
            .map_err(|_| "无法提交文件授权事务".to_owned())?;
        Ok(GrantResult {
            grant_id,
            token,
            expires_at,
            display_name: record.safe_display_name,
        })
    }

    pub async fn complete_file(&self, file_id: &str) -> Result<UploadResult, String> {
        // 按文件编号找到原上传会话，再复用完成逻辑；重复点击不会创建第二个文件。
        let session_id: String = sqlx::query_scalar("SELECT upload_session_id FROM upload_sessions WHERE file_id = ? AND status IN ('open', 'completed') ORDER BY created_at DESC LIMIT 1")
            .bind(file_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| "无法查询文件上传会话".to_owned())?
            .ok_or_else(|| "没有可完成的上传会话".to_owned())?;
        self.complete_upload(&session_id).await
    }

    /// 完成重试只返回仍可读取的原文件，不重新生成对象、摘要或版本。
    async fn completed_upload_result(
        &self,
        file_id: &str,
        verify_content: bool,
    ) -> Result<UploadResult, String> {
        let record = self
            .get_file(file_id)
            .await?
            .ok_or_else(|| "文件记录不存在".to_owned())?;
        // 成功重放仍须确认文件可用；元数据存在不代表磁盘对象一定完整。
        if record.file_state != "available" || record.object_state != "present" {
            return Err("已完成文件当前不可用".to_owned());
        }
        let relative = record
            .object_path
            .as_deref()
            .ok_or_else(|| "已完成文件缺少对象路径".to_owned())?;
        let object_path = self.object_absolute_path(relative)?;
        let metadata = fs::metadata(&object_path)
            .await
            .map_err(|_| "已完成文件对象缺失".to_owned())?;
        if !metadata.is_file() || metadata.len() != record.size_bytes {
            return Err("已完成文件对象大小不一致".to_owned());
        }
        let sha256 = record
            .sha256
            .clone()
            .ok_or_else(|| "已完成文件缺少摘要".to_owned())?;
        // 显式完成重试会重算摘要，识别同长度但被替换的文件；普通进度查询不做全量扫描。
        if verify_content {
            let mut file = fs::File::open(object_path)
                .await
                .map_err(|_| "已完成文件对象缺失".to_owned())?;
            let mut hasher = Sha256::new();
            let mut buffer = [0_u8; 64 * 1024];
            loop {
                let count = file
                    .read(&mut buffer)
                    .await
                    .map_err(|_| "无法校验已完成文件".to_owned())?;
                if count == 0 {
                    break;
                }
                hasher.update(&buffer[..count]);
            }
            let actual = format!("sha256:{}", digest_to_hex(hasher.finalize().as_slice()));
            if !constant_time_equal(&sha256, &actual) {
                return Err("已完成文件摘要与记录不一致".to_owned());
            }
        }
        Ok(UploadResult { record, sha256 })
    }

    pub async fn upload_progress(&self, file_id: &str) -> Result<UploadProgress, String> {
        self.upload_progress_inner(file_id, false).await
    }

    /// 跨请求恢复需要一次性校验客户端重放的字节前缀，普通分块查询不计算整文件摘要。
    pub async fn upload_progress_with_prefix_digest(
        &self,
        file_id: &str,
    ) -> Result<UploadProgress, String> {
        self.upload_progress_inner(file_id, true).await
    }

    async fn upload_progress_inner(
        &self,
        file_id: &str,
        include_prefix_digest: bool,
    ) -> Result<UploadProgress, String> {
        // 与追加、完成共用锁，防止读到临时路径已移动而数据库尚未更新的混合状态。
        let _upload_guard = self.upload_lock.lock().await;
        let row = sqlx::query("SELECT upload_session_id, status, expected_size_bytes, expires_at FROM upload_sessions WHERE file_id = ? ORDER BY created_at DESC LIMIT 1")
            .bind(file_id).fetch_optional(&self.pool).await
            .map_err(|_| "无法查询上传进度".to_owned())?.ok_or_else(|| "上传会话不存在".to_owned())?;
        let session_id: String = row
            .try_get("upload_session_id")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        if !is_session_id(&session_id) || !is_generated_file_id(file_id) {
            return Err("上传会话编号无效".to_owned());
        }
        let mut status: String = row
            .try_get("status")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        let expires_at: String = row
            .try_get("expires_at")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        // 查询时将过期会话呈现为 expired，提醒客户端停止续传；定期扫描负责后续修复。
        if status == "open" && expires_at <= now_string() {
            status = "expired".to_owned();
        }
        let expected: Option<i64> = row
            .try_get("expected_size_bytes")
            .map_err(|_| "上传会话数据损坏".to_owned())?;
        let expected_size_bytes = expected
            .map(u64::try_from)
            .transpose()
            .map_err(|_| "上传大小数据损坏".to_owned())?;
        let (offset_bytes, content_path) = if status == "completed" {
            let size = self
                .completed_upload_result(file_id, false)
                .await?
                .record
                .size_bytes;
            (size, self.object_path(file_id))
        } else {
            let path = self.temp_path(&session_id);
            match fs::metadata(path).await {
                Ok(metadata) => (metadata.len(), self.temp_path(&session_id)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // 完成时已重命名但 SQL 未提交，应先重试完成，不能继续追加。
                    let object_path = self.object_path(file_id);
                    let metadata = fs::metadata(&object_path)
                        .await
                        .map_err(|_| "上传内容缺失".to_owned())?;
                    if status == "open" {
                        status = "finalizing".to_owned();
                    }
                    (metadata.len(), object_path)
                }
                Err(_) => return Err("无法读取上传进度".to_owned()),
            }
        };
        // 只有跨请求恢复才计算前缀摘要，让客户端确认续传的是同一份内容。
        let prefix_sha256 = if include_prefix_digest {
            Some(digest_file_prefix(&content_path, offset_bytes).await?)
        } else {
            None
        };
        Ok(UploadProgress {
            file_id: file_id.to_owned(),
            upload_session_id: session_id,
            status,
            offset_bytes,
            expected_size_bytes,
            expires_at,
            prefix_sha256,
        })
    }

    pub async fn upload_session_id(&self, file_id: &str) -> Result<String, String> {
        sqlx::query_scalar("SELECT upload_session_id FROM upload_sessions WHERE file_id = ? AND status = 'open' ORDER BY created_at DESC LIMIT 1")
            .bind(file_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| "无法查询文件上传会话".to_owned())?
            .ok_or_else(|| "没有可用的上传会话".to_owned())
    }

    pub async fn soft_delete(&self, file_id: &str) -> Result<(), String> {
        let _upload_guard = self.upload_lock.lock().await;
        let now = now_string();
        // 先在事务中检查保留期、活动引用和状态，再把删除意图与清理任务一起保存。
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| "无法开始文件删除事务".to_owned())?;
        let row = sqlx::query(
            "SELECT object_path, file_state, retention_until FROM files WHERE file_id = ?",
        )
        .bind(file_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| "无法查询待删除文件".to_owned())?
        .ok_or_else(|| "文件不存在".to_owned())?;
        let state: String = row
            .try_get("file_state")
            .map_err(|_| "文件记录损坏".to_owned())?;
        // 重复删除返回成功，避免响应丢失后的重试反复创建清理任务。
        if state == "deleted" || state == "deleting" {
            return Ok(());
        }
        let retention_until: Option<String> = row
            .try_get("retention_until")
            .map_err(|_| "文件保留字段损坏".to_owned())?;
        if retention_until
            .as_deref()
            .is_some_and(|until| until > now.as_str())
        {
            return Err("文件尚在保留期内，不能删除".to_owned());
        }
        // 任务和审计仍引用的交付物不能删；释放引用和删除文件是两个独立操作。
        let active_references: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM file_references WHERE file_id = ? AND status = 'active'",
        )
        .bind(file_id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| "无法检查文件引用".to_owned())?;
        if active_references > 0 {
            return Err("文件仍被任务或审计记录引用，不能删除".to_owned());
        }
        // 删除请求和完成上传可能同时到达；关闭会话后，完成路径还会二次检查状态。
        let open_upload_sessions: Vec<String> = sqlx::query_scalar(
            "SELECT upload_session_id FROM upload_sessions WHERE file_id = ? AND status = 'open'",
        )
        .bind(file_id)
        .fetch_all(&mut *transaction)
        .await
        .map_err(|_| "无法查询待取消的上传会话".to_owned())?;
        sqlx::query("UPDATE upload_sessions SET status = 'cancelled', updated_at = ? WHERE file_id = ? AND status = 'open'")
            .bind(&now)
            .bind(file_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法关闭待删除文件的上传会话".to_owned())?;
        if !open_upload_sessions.is_empty() {
            // 删除请求关闭未完成上传时，保留会话编号和原因，便于追踪被取消的分片会话。
            audit::write_event(
                &mut transaction,
                file_id,
                "file_upload_cancelled",
                "success",
                &serde_json::json!({
                    "reason":"file_delete_requested",
                    "upload_session_ids":open_upload_sessions
                }),
            )
            .await?;
        }
        let object_path: Option<String> = row
            .try_get("object_path")
            .map_err(|_| "文件记录损坏".to_owned())?;
        // 尚无正式对象时直接结束元数据状态；临时残留交给恢复扫描登记处理。
        let Some(object_path) = object_path else {
            sqlx::query("UPDATE files SET file_state = 'deleted', object_state = 'missing', deleted_at = ?, updated_at = ? WHERE file_id = ?")
                .bind(&now)
                .bind(&now)
                .bind(file_id)
                .execute(&mut *transaction)
                .await
                .map_err(|_| "无法更新文件删除状态".to_owned())?;
            audit::write_event(
                &mut transaction,
                file_id,
                "file_delete_requested",
                "success",
                &serde_json::json!({"has_object":false}),
            )
            .await?;
            transaction
                .commit()
                .await
                .map_err(|_| "无法提交文件删除事务".to_owned())?;
            return Ok(());
        };
        let job_id = format!("delete_{}", Uuid::new_v4().simple());
        sqlx::query("UPDATE files SET file_state = 'deleting', updated_at = ? WHERE file_id = ?")
            .bind(&now)
            .bind(file_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法更新文件删除状态".to_owned())?;
        // 软删除立即撤销分享授权；即使后台尚未完成物理清理，旧链接也不能再读取。
        sqlx::query(
            "UPDATE access_grants SET revoked_at = ? WHERE file_id = ? AND revoked_at IS NULL",
        )
        .bind(&now)
        .bind(file_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| "无法撤销文件访问授权".to_owned())?;
        sqlx::query("INSERT INTO deletion_jobs (deletion_job_id, file_id, object_path, reason_code, status, available_at, attempt_count, created_at) VALUES (?, ?, ?, 'user_requested', 'pending', ?, 0, ?)")
            .bind(&job_id)
            .bind(file_id)
            .bind(object_path)
            .bind(&now)
            .bind(&now)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法建立文件清理任务".to_owned())?;
        audit::write_event(
            &mut transaction,
            file_id,
            "file_delete_requested",
            "success",
            &serde_json::json!({"has_object":true,"deletion_job_id":job_id}),
        )
        .await?;
        transaction
            .commit()
            .await
            .map_err(|_| "无法提交文件删除事务".to_owned())?;
        Ok(())
    }

    pub async fn process_one_deletion_job(&self) -> Result<DeletionProcessResult, String> {
        // 引用、软删除和物理删除共用一把服务内锁，防止检查后又新增引用。
        let _upload_guard = self.upload_lock.lock().await;
        let now = now_string();
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| "无法开始领取文件清理任务".to_owned())?;
        let row = sqlx::query(
            "SELECT deletion_job_id, file_id, object_path, attempt_count FROM deletion_jobs WHERE status = 'pending' AND available_at <= ? ORDER BY created_at LIMIT 1",
        )
        .bind(&now)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| "无法查询待执行的文件清理任务".to_owned())?;
        let Some(row) = row else {
            transaction
                .commit()
                .await
                .map_err(|_| "无法提交空清理事务".to_owned())?;
            return Ok(DeletionProcessResult::NoWork);
        };
        let job_id: String = row
            .try_get("deletion_job_id")
            .map_err(|_| "清理任务数据损坏".to_owned())?;
        let file_id: String = row
            .try_get("file_id")
            .map_err(|_| "清理任务数据损坏".to_owned())?;
        let object_path: String = row
            .try_get("object_path")
            .map_err(|_| "清理任务数据损坏".to_owned())?;
        let attempt_count: i64 = row
            .try_get("attempt_count")
            .map_err(|_| "清理任务数据损坏".to_owned())?;
        // 认领必须以 pending 为条件；只有确实改到一条任务的执行者才能操作磁盘。
        let claimed = sqlx::query(
            "UPDATE deletion_jobs SET status = 'processing' WHERE deletion_job_id = ? AND status = 'pending'",
        )
        .bind(&job_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| "无法领取文件清理任务".to_owned())?;
        if claimed.rows_affected() != 1 {
            transaction
                .commit()
                .await
                .map_err(|_| "无法提交竞争清理事务".to_owned())?;
            return Ok(DeletionProcessResult::NoWork);
        }
        transaction
            .commit()
            .await
            .map_err(|_| "无法提交文件清理领取事务".to_owned())?;

        let path = match self.object_absolute_path(&object_path) {
            Ok(path) => path,
            Err(error) => {
                self.schedule_deletion_retry(&job_id, attempt_count, &error)
                    .await?;
                return Ok(DeletionProcessResult::RetryScheduled);
            }
        };
        // 对象已经不存在也视为删除成功，以便恢复“磁盘已删、数据库未提交”的中断。
        let delete_result = fs::remove_file(&path).await;
        if let Err(error) = delete_result
            && error.kind() != std::io::ErrorKind::NotFound
        {
            self.schedule_deletion_retry(&job_id, attempt_count, &format!("无法删除对象：{error}"))
                .await?;
            return Ok(DeletionProcessResult::RetryScheduled);
        }

        // 物理删除成功后再同时完成任务和文件状态；提交失败仍可由重启恢复接着处理。
        let completed_at = now_string();
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| "无法开始完成文件清理事务".to_owned())?;
        sqlx::query("UPDATE deletion_jobs SET status = 'completed', completed_at = ?, last_error = NULL WHERE deletion_job_id = ? AND status = 'processing'")
            .bind(&completed_at)
            .bind(&job_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法完成文件清理任务".to_owned())?;
        sqlx::query("UPDATE files SET file_state = 'deleted', object_state = 'missing', deleted_at = ?, updated_at = ? WHERE file_id = ? AND file_state = 'deleting'")
            .bind(&completed_at)
            .bind(&completed_at)
            .bind(&file_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法更新文件物理删除状态".to_owned())?;
        audit::write_event(
            &mut transaction,
            &file_id,
            "file_deleted",
            "success",
            &serde_json::json!({"deletion_job_id":job_id,"attempt_count":attempt_count}),
        )
        .await?;
        transaction
            .commit()
            .await
            .map_err(|_| "无法提交文件物理删除事务".to_owned())?;
        Ok(DeletionProcessResult::Completed)
    }

    /// 启动时修复数据库和磁盘之间可能留下的中间状态。未知对象只进入隔离表，绝不直接删除。
    pub async fn recover_incomplete_state(&self) -> Result<RecoveryReport, String> {
        let _upload_guard = self.upload_lock.lock().await;
        let mut report = RecoveryReport::default();
        let now = now_string();
        // 先关掉过期上传，再检查正式对象与删除队列，最后扫描无归属残留。
        let expired_sessions = sqlx::query(
            "SELECT upload_session_id, file_id, temp_path FROM upload_sessions WHERE status = 'open' AND expires_at <= ?",
        )
        .bind(&now)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| "无法扫描过期上传会话".to_owned())?;
        for row in expired_sessions {
            let session_id: String = row
                .try_get("upload_session_id")
                .map_err(|_| "上传会话记录损坏".to_owned())?;
            let file_id: String = row
                .try_get("file_id")
                .map_err(|_| "上传会话记录损坏".to_owned())?;
            let mut transaction = self
                .pool
                .begin()
                .await
                .map_err(|_| "无法开始过期上传恢复事务".to_owned())?;
            let expired = sqlx::query("UPDATE upload_sessions SET status = 'expired', failure_text = '启动恢复发现上传会话已过期', updated_at = ? WHERE upload_session_id = ? AND status = 'open'")
                .bind(&now)
                .bind(&session_id)
                .execute(&mut *transaction)
                .await
                .map_err(|_| "无法关闭过期上传会话".to_owned())?;
            if expired.rows_affected() == 0 {
                transaction
                    .commit()
                    .await
                    .map_err(|_| "无法结束过期上传恢复事务".to_owned())?;
                continue;
            }
            sqlx::query("UPDATE files SET file_state = 'failed', object_state = 'missing', updated_at = ? WHERE file_id = ? AND file_state = 'uploading'")
                .bind(&now)
                .bind(&file_id)
                .execute(&mut *transaction)
                .await
                .map_err(|_| "无法更新过期文件状态".to_owned())?;
            // 过期会话和文件状态同审计原子提交，失败时仍保持 open 供下一轮重新核对。
            audit::write_event(
                &mut transaction,
                &file_id,
                "file_upload_expired",
                "success",
                &serde_json::json!({"upload_session_id":session_id}),
            )
            .await?;
            transaction
                .commit()
                .await
                .map_err(|_| "无法提交过期上传恢复事务".to_owned())?;
            // 只隔离自己推导的临时路径，绝不按数据库中任意路径执行删除。
            if is_session_id(&session_id) {
                let temp = self.temp_path(&session_id);
                if fs::metadata(&temp).await.is_ok() {
                    self.record_quarantine(&temp, Some(&file_id), "expired_upload")
                        .await?;
                }
            }
            report.expired_upload_sessions += 1;
        }

        // 数据库说可用而磁盘无法读取时标记 missing，后续授权不能继续假定内容存在。
        let available_rows = sqlx::query(
            "SELECT file_id, object_path FROM files WHERE file_state = 'available' AND object_state = 'present' AND object_path IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| "无法扫描可用文件对象".to_owned())?;
        for row in available_rows {
            let file_id: String = row
                .try_get("file_id")
                .map_err(|_| "文件记录损坏".to_owned())?;
            let object_path: String = row
                .try_get("object_path")
                .map_err(|_| "文件记录损坏".to_owned())?;
            let absolute = self.object_absolute_path(&object_path)?;
            if fs::metadata(&absolute).await.is_err() {
                sqlx::query("UPDATE files SET object_state = 'missing', updated_at = ? WHERE file_id = ? AND file_state = 'available'")
                    .bind(&now)
                    .bind(&file_id)
                    .execute(&self.pool)
                    .await
                    .map_err(|_| "无法标记缺失文件对象".to_owned())?;
                report.missing_objects += 1;
            }
        }

        // 已经软删除却没有活动清理任务的记录要补队列，避免永远停留在 deleting。
        let deleting_rows = sqlx::query(
            "SELECT file_id, object_path FROM files WHERE file_state = 'deleting' AND object_path IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| "无法扫描中断的删除状态".to_owned())?;
        for row in deleting_rows {
            let file_id: String = row
                .try_get("file_id")
                .map_err(|_| "文件记录损坏".to_owned())?;
            let object_path: String = row
                .try_get("object_path")
                .map_err(|_| "文件记录损坏".to_owned())?;
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT deletion_job_id FROM deletion_jobs WHERE file_id = ? AND status IN ('pending', 'processing') LIMIT 1",
            )
            .bind(&file_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| "无法查询中断的删除任务".to_owned())?;
            if existing.is_none() {
                sqlx::query("INSERT INTO deletion_jobs (deletion_job_id, file_id, object_path, reason_code, status, available_at, attempt_count, created_at) VALUES (?, ?, ?, 'recovered_delete', 'pending', ?, 0, ?)")
                    .bind(id_with_prefix("delete"))
                    .bind(&file_id)
                    .bind(&object_path)
                    .bind(&now)
                    .bind(&now)
                    .execute(&self.pool)
                    .await
                    .map_err(|_| "无法重新建立删除任务".to_owned())?;
                report.queued_deletions += 1;
            }
        }

        self.scan_unknown_objects(&mut report).await?;
        Ok(report)
    }

    async fn scan_unknown_objects(&self, report: &mut RecoveryReport) -> Result<(), String> {
        // 逐层扫描对象目录；遇到未知内容只登记隔离记录，不能据此推断它可以被删除。
        let mut pending = vec![self.objects_root.clone()];
        while let Some(directory) = pending.pop() {
            let mut entries = fs::read_dir(&directory)
                .await
                .map_err(|_| "无法扫描文件对象目录".to_owned())?;
            while let Some(entry) = entries
                .next_entry()
                .await
                .map_err(|_| "读取文件对象目录失败".to_owned())?
            {
                let path = entry.path();
                let metadata = fs::symlink_metadata(&path)
                    .await
                    .map_err(|_| "读取文件对象元数据失败".to_owned())?;
                // 避免链接目录把恢复扫描引到 objects 之外。
                if metadata.file_type().is_symlink() {
                    continue;
                }
                if metadata.is_dir() {
                    pending.push(path);
                    continue;
                }
                let relative = path
                    .strip_prefix(&self.objects_root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                if relative.starts_with(".tmp/")
                    && path.extension().and_then(|value| value.to_str()) == Some("part")
                {
                    let session_id = path
                        .file_stem()
                        .and_then(|value| value.to_str())
                        .unwrap_or_default();
                    if !is_session_id(session_id) {
                        self.record_quarantine(&path, None, "invalid_upload_temp_name")
                            .await?;
                        report.quarantined_objects += 1;
                        continue;
                    }
                    let active: Option<String> = sqlx::query_scalar("SELECT upload_session_id FROM upload_sessions WHERE upload_session_id = ? AND status = 'open' AND expires_at > ?")
                        .bind(session_id).bind(now_string()).fetch_optional(&self.pool).await
                        .map_err(|_| "无法核对临时上传对象".to_owned())?;
                    if active.is_some() {
                        continue;
                    }
                    self.record_quarantine(&path, None, "orphan_upload_temp")
                        .await?;
                    report.quarantined_objects += 1;
                    continue;
                }
                if path.extension().and_then(|value| value.to_str()) != Some("bin") {
                    continue;
                }
                let Some(file_name) = path.file_stem().and_then(|value| value.to_str()) else {
                    continue;
                };
                let exists: Option<String> = sqlx::query_scalar(
                    "SELECT file_id FROM files WHERE file_id = ? AND object_path IS NOT NULL",
                )
                .bind(file_name)
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| "无法核对对象对应的文件记录".to_owned())?;
                if exists.is_some() {
                    continue;
                }
                let discovered_path = relative;
                let already_recorded: Option<String> = sqlx::query_scalar(
                    "SELECT quarantine_id FROM quarantine_objects WHERE discovered_path = ? AND status = 'pending' LIMIT 1",
                )
                .bind(&discovered_path)
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| "无法查询对象隔离记录".to_owned())?;
                if already_recorded.is_none() {
                    let now = now_string();
                    sqlx::query("INSERT INTO quarantine_objects (quarantine_id, discovered_path, file_id, reason_code, size_bytes, status, discovered_at) VALUES (?, ?, ?, 'object_without_metadata', ?, 'pending', ?)")
                        .bind(id_with_prefix("quarantine"))
                        .bind(&discovered_path)
                        .bind(file_name)
                        .bind(i64::try_from(metadata.len()).unwrap_or(i64::MAX))
                        .bind(now)
                        .execute(&self.pool)
                        .await
                        .map_err(|_| "无法写入对象隔离记录".to_owned())?;
                    report.quarantined_objects += 1;
                }
            }
        }
        Ok(())
    }

    async fn record_quarantine(
        &self,
        path: &Path,
        file_id: Option<&str>,
        reason: &str,
    ) -> Result<(), String> {
        // 隔离表记录相对路径和原因，便于人工追溯；这里只记账，不移动或删除内容。
        let relative = path
            .strip_prefix(&self.objects_root)
            .map_err(|_| "隔离对象路径越界".to_owned())?
            .to_string_lossy()
            .replace('\\', "/");
        sqlx::query("INSERT INTO quarantine_objects (quarantine_id, discovered_path, file_id, reason_code, status, discovered_at) SELECT ?, ?, ?, ?, 'pending', ? WHERE NOT EXISTS (SELECT 1 FROM quarantine_objects WHERE discovered_path = ? AND status = 'pending')")
            .bind(id_with_prefix("quarantine")).bind(&relative).bind(file_id).bind(reason)
            .bind(now_string()).bind(&relative).execute(&self.pool).await
            .map_err(|_| "无法记录隔离对象".to_owned())?;
        Ok(())
    }

    pub async fn maintenance_loop(self) {
        // 这是进程内维护循环，随文件服务退出而停止；每轮限制清理数量，避免长期占用。
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            interval.tick().await;
            if let Err(error) = self.recover_incomplete_state().await {
                tracing::error!(%error, "文件服务恢复扫描失败");
            }
            for _ in 0..16 {
                match self.process_one_deletion_job().await {
                    Ok(
                        DeletionProcessResult::Completed | DeletionProcessResult::RetryScheduled,
                    ) => {}
                    Ok(DeletionProcessResult::NoWork) => break,
                    Err(error) => {
                        tracing::error!(%error, "文件服务删除任务处理失败");
                        break;
                    }
                }
            }
        }
    }

    async fn schedule_deletion_retry(
        &self,
        job_id: &str,
        previous_attempts: i64,
        error_text: &str,
    ) -> Result<(), String> {
        // 删除失败保留错误和次数，并指数退避后再试；不把暂时失败误报成已删除。
        let attempts = previous_attempts.saturating_add(1);
        let delay = 5_i64.saturating_mul(2_i64.saturating_pow(attempts.min(9) as u32));
        let now = now_string();
        let available_at = add_seconds(&now, delay);
        sqlx::query("UPDATE deletion_jobs SET status = 'pending', attempt_count = ?, last_error = ?, available_at = ? WHERE deletion_job_id = ? AND status = 'processing'")
            .bind(attempts)
            .bind(error_text)
            .bind(available_at)
            .bind(job_id)
            .execute(&self.pool)
            .await
            .map_err(|_| "无法安排文件清理重试".to_owned())?;
        Ok(())
    }

    pub async fn revoke_grant(&self, file_id: &str, grant_id: &str) -> Result<(), String> {
        // 撤销与删除、授权消费串行，重复请求不会恢复或重新写授权状态。
        let _upload_guard = self.upload_lock.lock().await;
        let now = now_string();
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| "无法开始撤销文件授权事务".to_owned())?;
        // 撤销条件同时包含文件与授权编号，不能拿另一份文件的编号跨文件撤销。
        let result = sqlx::query("UPDATE access_grants SET revoked_at = ? WHERE file_id = ? AND grant_id = ? AND revoked_at IS NULL")
            .bind(now)
            .bind(file_id)
            .bind(grant_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法撤销文件授权".to_owned())?;
        if result.rows_affected() == 0 {
            return Err("文件授权不存在或已经撤销".to_owned());
        }
        audit::write_event(
            &mut transaction,
            file_id,
            "file_grant_revoked",
            "success",
            &serde_json::json!({"grant_id":grant_id}),
        )
        .await?;
        transaction
            .commit()
            .await
            .map_err(|_| "无法提交撤销文件授权事务".to_owned())?;
        Ok(())
    }

    pub async fn authorize(&self, token: &str, action: &str) -> Result<AuthorizedFile, String> {
        let (authorized, _) = self.authorize_inner(token, action, false).await?;
        Ok(authorized)
    }

    /// 给 HTTP 分享请求授权并在同一服务锁内打开对象，封住授权后、打开前的删除竞态。
    pub async fn authorize_and_open(
        &self,
        token: &str,
        action: &str,
    ) -> Result<OpenedAuthorizedFile, String> {
        let (authorized, opened) = self.authorize_inner(token, action, true).await?;
        let (file, size_bytes) = opened.ok_or_else(|| "文件对象没有打开".to_owned())?;
        Ok(OpenedAuthorizedFile {
            record: authorized.record,
            file,
            size_bytes,
        })
    }

    async fn authorize_inner(
        &self,
        token: &str,
        action: &str,
        open_content: bool,
    ) -> Result<(AuthorizedFile, Option<(fs::File, u64)>), String> {
        // 授权消费、对象打开与删除、引用共用锁；状态检查后不会在本实例内并发删除。
        let _upload_guard = self.upload_lock.lock().await;
        // 分享请求先用令牌摘要查授权，再检查动作、撤销、过期、次数及文件可用性。
        let digest = sha256_hex(token.as_bytes());
        let row = sqlx::query("SELECT grant_id, file_id, action, max_uses, used_count, expires_at, revoked_at FROM access_grants WHERE token_digest = ?")
            .bind(digest)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| "无法查询文件授权".to_owned())?
            .ok_or_else(|| "访问令牌无效".to_owned())?;
        let grant_action: String = row
            .try_get("action")
            .map_err(|_| "授权记录损坏".to_owned())?;
        if grant_action != action {
            return Err("访问令牌动作不匹配".to_owned());
        }
        let revoked_at: Option<String> = row
            .try_get("revoked_at")
            .map_err(|_| "授权记录损坏".to_owned())?;
        if revoked_at.is_some() {
            return Err("访问授权已撤销".to_owned());
        }
        let expires_at: String = row
            .try_get("expires_at")
            .map_err(|_| "授权记录损坏".to_owned())?;
        if expires_at <= now_string() {
            return Err("访问授权已过期".to_owned());
        }
        let max_uses: Option<i64> = row
            .try_get("max_uses")
            .map_err(|_| "授权记录损坏".to_owned())?;
        let used_count: i64 = row
            .try_get("used_count")
            .map_err(|_| "授权记录损坏".to_owned())?;
        if max_uses.is_some_and(|limit| used_count >= limit) {
            return Err("访问授权使用次数已耗尽".to_owned());
        }
        let grant_id: String = row
            .try_get("grant_id")
            .map_err(|_| "授权记录损坏".to_owned())?;
        let file_id: String = row
            .try_get("file_id")
            .map_err(|_| "授权记录损坏".to_owned())?;
        let record = self
            .get_file(&file_id)
            .await?
            .ok_or_else(|| "授权对应的文件不存在".to_owned())?;
        if record.file_state != "available" || record.object_state != "present" {
            return Err("文件当前不可访问".to_owned());
        }
        // HTTP 访问在扣减次数前打开对象并核对数据库长度；打不开的对象不消耗分享额度。
        let opened = if open_content {
            let relative_path = record
                .object_path
                .as_deref()
                .ok_or_else(|| "文件对象不存在".to_owned())?;
            let path = self.object_absolute_path(relative_path)?;
            let file = fs::File::open(&path)
                .await
                .map_err(|_| "文件对象不存在".to_owned())?;
            let size_bytes = file
                .metadata()
                .await
                .map_err(|_| "无法读取文件对象信息".to_owned())?
                .len();
            if size_bytes != record.size_bytes {
                return Err("文件对象长度与登记信息不一致".to_owned());
            }
            Some((file, size_bytes))
        } else {
            None
        };
        let now = now_string();
        // 消费次数使用带条件的原子更新；两个并发请求不能同时花掉最后一次授权。
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| "无法开始消费文件授权事务".to_owned())?;
        let update = sqlx::query("UPDATE access_grants SET used_count = used_count + 1, last_used_at = ? WHERE grant_id = ? AND revoked_at IS NULL AND expires_at > ? AND (max_uses IS NULL OR used_count < max_uses) AND EXISTS (SELECT 1 FROM files WHERE files.file_id = access_grants.file_id AND files.file_state = 'available' AND files.object_state = 'present')")
            .bind(&now)
            .bind(&grant_id)
            .bind(&now)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "无法记录授权使用次数".to_owned())?;
        if update.rows_affected() != 1 {
            return Err("访问授权已被其他请求用尽".to_owned());
        }
        // 审计表示授权通过且对象可访问，不表示客户端已完整接收所有字节。
        audit::write_event(
            &mut transaction,
            &file_id,
            "file_access_authorized",
            "success",
            &serde_json::json!({"grant_id":grant_id,"action":action}),
        )
        .await?;
        transaction
            .commit()
            .await
            .map_err(|_| "无法提交文件授权消费事务".to_owned())?;
        Ok((AuthorizedFile { record, grant_id }, opened))
    }

    pub fn object_absolute_path(&self, relative_path: &str) -> Result<PathBuf, String> {
        // 对象路径只允许相对位置，拒绝上级目录、盘符和根路径，防止越出 objects。
        let relative = Path::new(relative_path);
        if relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err("对象路径越界".to_owned());
        }
        Ok(self.objects_root.join(relative))
    }

    fn temp_path(&self, session_id: &str) -> PathBuf {
        self.objects_root
            .join(".tmp")
            .join(format!("{session_id}.part"))
    }

    fn object_path(&self, file_id: &str) -> PathBuf {
        // 分片取随机 ID 的前缀，不能取所有文件相同的 file_ 前缀。
        let suffix = file_id.strip_prefix("file_").unwrap_or(file_id);
        self.objects_root
            .join(&suffix[0..2])
            .join(&suffix[2..4])
            .join(format!("{file_id}.bin"))
    }
}

pub(crate) async fn apply_schema(pool: &SqlitePool) -> Result<(), String> {
    // 从内嵌建表脚本初始化结构，只接受表和索引声明；服务重启时不会重复创建。
    let script = FILES_SQL
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    for statement in script
        .split(';')
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let idempotent_statement = make_create_statement_idempotent(statement)?;
        sqlx::query(&idempotent_statement)
            .execute(pool)
            .await
            .map_err(|_| "文件服务 SQLite 建表失败".to_owned())?;
    }
    Ok(())
}

fn make_create_statement_idempotent(statement: &str) -> Result<String, String> {
    let upper = statement.to_ascii_uppercase();
    if upper.starts_with("CREATE TABLE IF NOT EXISTS ")
        || upper.starts_with("CREATE UNIQUE INDEX IF NOT EXISTS ")
        || upper.starts_with("CREATE INDEX IF NOT EXISTS ")
    {
        return Ok(statement.to_owned());
    }
    if upper.starts_with("CREATE TABLE ") {
        return Ok(statement.replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1));
    }
    if upper.starts_with("CREATE UNIQUE INDEX ") {
        return Ok(statement.replacen(
            "CREATE UNIQUE INDEX ",
            "CREATE UNIQUE INDEX IF NOT EXISTS ",
            1,
        ));
    }
    if upper.starts_with("CREATE INDEX ") {
        return Ok(statement.replacen("CREATE INDEX ", "CREATE INDEX IF NOT EXISTS ", 1));
    }
    Err("文件服务 SQL 只允许声明表和索引".to_owned())
}

fn safe_display_name(name: &str) -> String {
    // 原文件名只用作展示，去掉路径和控制字符；实际对象名称始终由服务生成。
    let normalized_name = name.replace('\\', "/");
    let value = Path::new(&normalized_name)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file.bin");
    value
        .chars()
        .filter(|character| {
            !character.is_control() && *character != '"' && *character != '\r' && *character != '\n'
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn is_generated_file_id(file_id: &str) -> bool {
    file_id.strip_prefix("file_").is_some_and(|suffix| {
        suffix.len() == 32 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

fn is_session_id(value: &str) -> bool {
    value.strip_prefix("upload_").is_some_and(|suffix| {
        suffix.len() == 32 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// 归属和任务一起参与编号，避免不同用户误用相同幂等键得到同一个文件编号。
fn idempotent_file_id(
    owner_id: Option<&str>,
    task_id: Option<&str>,
    idempotency_key: &str,
) -> Result<String, String> {
    let valid_key = (16..=128).contains(&idempotency_key.len())
        && idempotency_key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'));
    if !valid_key {
        return Err("Idempotency-Key 格式无效".to_owned());
    }
    let identity = serde_json::to_vec(&("file-upload-v1", owner_id, task_id, idempotency_key))
        .map_err(|_| "无法生成幂等文件编号".to_owned())?;
    let digest = Sha256::digest(identity);
    Ok(format!("file_{}", digest_to_hex(&digest[..16])))
}

pub(crate) fn sha256_hex(value: &[u8]) -> String {
    let digest = Sha256::digest(value);
    digest_to_hex(&digest)
}

fn digest_to_hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 读取已落盘内容的摘要，不把大文件前缀装入内存。
async fn digest_file_prefix(path: &Path, length: u64) -> Result<String, String> {
    let mut file = fs::File::open(path)
        .await
        .map_err(|_| "无法读取已接收的上传前缀".to_owned())?;
    let mut hasher = Sha256::new();
    let mut remaining = length;
    let mut buffer = [0_u8; 64 * 1024];
    while remaining > 0 {
        let capacity = buffer.len().min(remaining as usize);
        let read = file
            .read(&mut buffer[..capacity])
            .await
            .map_err(|_| "无法计算已接收上传前缀摘要".to_owned())?;
        if read == 0 {
            return Err("已接收上传前缀短于记录偏移".to_owned());
        }
        hasher.update(&buffer[..read]);
        remaining -= read as u64;
    }
    Ok(digest_to_hex(&hasher.finalize()))
}

fn constant_time_equal(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .as_bytes()
            .iter()
            .zip(right.as_bytes())
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

fn now_string() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("{timestamp:020}")
}

fn id_with_prefix(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

fn add_seconds(now: &str, seconds: i64) -> String {
    let timestamp = now
        .parse::<u64>()
        .unwrap_or_default()
        .saturating_add(seconds.max(0) as u64);
    format!("{timestamp:020}")
}

#[cfg(test)]
mod tests {
    use std::{format, path::PathBuf};

    use tokio::fs;
    use uuid::Uuid;

    use super::{
        DeletionProcessResult, FileStore, constant_time_equal, safe_display_name, sha256_hex,
    };

    #[test]
    fn strips_path_and_header_breaking_characters_from_display_name() {
        assert_eq!(safe_display_name("..\\秘密\\报告.pdf\r\n"), "报告.pdf");
    }

    #[test]
    fn hashes_are_stable_and_compare_without_early_exit() {
        let digest = sha256_hex(b"abc");
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(constant_time_equal(&digest, &digest));
        assert!(!constant_time_equal(&digest, "00"));
    }

    #[tokio::test]
    async fn stores_content_on_disk_and_enforces_scoped_share_tokens() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("store-{}", Uuid::new_v4().simple()));
        let database = root.join("data/files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .expect("临时文件服务数据库应能初始化");
        let content = b"business document";
        let expected_sha = format!("sha256:{}", sha256_hex(content));
        let (file_id, session_id) = store
            .create_upload(
                Some("user_test"),
                Some("task_test"),
                "..\\private\\报告.txt",
                Some("text/plain"),
                Some(content.len() as u64),
                Some(&expected_sha),
            )
            .await
            .expect("文件上传记录应能创建");

        store
            .append_upload(&session_id, content)
            .await
            .expect("内容应写入磁盘临时文件");
        let uploaded = store
            .complete_upload(&session_id)
            .await
            .expect("大小和摘要正确的文件应可完成");
        assert_eq!(uploaded.record.file_id, file_id);
        assert_eq!(uploaded.record.safe_display_name, "报告.txt");
        assert_eq!(uploaded.record.file_state, "available");
        assert_eq!(uploaded.sha256, expected_sha);

        let relative = uploaded
            .record
            .object_path
            .as_deref()
            .expect("完成后应记录对象路径");
        let absolute = store
            .object_absolute_path(relative)
            .expect("对象路径应位于 objects 内");
        assert_eq!(fs::read(&absolute).await.expect("对象文件应存在"), content);
        assert!(store.object_absolute_path("../../secret.txt").is_err());

        // 重开服务应安全重复执行建表语句，保留已上传文件。
        let reopened = FileStore::open(&database, &objects, 1024, None)
            .await
            .expect("重复启动不能因已存在索引而失败");
        assert_eq!(
            reopened.get_file(&file_id).await.unwrap(),
            Some(uploaded.record)
        );

        let grant = reopened
            .create_grant(&file_id, "read", Some("agent_test"), 3600, Some(1))
            .await
            .expect("应能签发一次性读取授权");
        assert_eq!(
            reopened
                .authorize(&grant.token, "read")
                .await
                .unwrap()
                .record
                .file_id,
            file_id
        );
        assert!(reopened.authorize(&grant.token, "read").await.is_err());

        let revoke = reopened
            .create_grant(&file_id, "download", None, 3600, None)
            .await
            .expect("应能签发下载授权");
        reopened
            .revoke_grant(&file_id, &revoke.grant_id)
            .await
            .expect("应能撤销下载授权");
        assert!(reopened.authorize(&revoke.token, "download").await.is_err());

        reopened
            .soft_delete(&file_id)
            .await
            .expect("没有活动引用的文件应进入删除队列");
        assert_eq!(
            reopened.process_one_deletion_job().await.unwrap(),
            DeletionProcessResult::Completed
        );
        let deleted = reopened
            .get_file(&file_id)
            .await
            .unwrap()
            .expect("删除后仍应保留文件元数据");
        assert_eq!(deleted.file_state, "deleted");
        assert_eq!(deleted.object_state, "missing");
        assert_eq!(
            reopened.process_one_deletion_job().await.unwrap(),
            DeletionProcessResult::NoWork
        );

        reopened.close().await;
        store.close().await;
        remove_test_directory(&root).await;
    }

    #[tokio::test]
    async fn idempotent_upload_recovers_same_session_and_checks_prefix_digest() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("idempotent-{}", Uuid::new_v4().simple()));
        let database = root.join("data/files.sqlite");
        let objects = root.join("objects");
        let key = Uuid::new_v4().to_string();
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .unwrap();
        let (file_id, session_id) = store
            .create_upload_with_idempotency(
                Some("user_test"),
                Some("task_test"),
                "retry.txt",
                Some("text/plain"),
                None,
                None,
                Some(&key),
            )
            .await
            .unwrap();
        store
            .append_upload_at(&session_id, 0, b"same-prefix")
            .await
            .unwrap();
        let progress = store
            .upload_progress_with_prefix_digest(&file_id)
            .await
            .unwrap();
        assert_eq!(progress.offset_bytes, 11);
        assert_eq!(
            progress.prefix_sha256.as_deref(),
            Some(sha256_hex(b"same-prefix").as_str())
        );
        store.close().await;

        // 模拟后端和文件服务进程重启：相同键恢复到原文件与上传会话。
        let reopened = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .unwrap();
        let replay = reopened
            .create_upload_with_idempotency(
                Some("user_test"),
                Some("task_test"),
                "retry.txt",
                Some("text/plain"),
                None,
                None,
                Some(&key),
            )
            .await
            .unwrap();
        assert_eq!(replay, (file_id.clone(), session_id.clone()));
        assert_eq!(
            reopened.append_upload_at(&session_id, 11, b"-suffix").await,
            Ok(18)
        );
        assert_eq!(
            reopened
                .create_upload_with_idempotency(
                    Some("user_test"),
                    Some("task_test"),
                    "different.txt",
                    Some("text/plain"),
                    None,
                    None,
                    Some(&key),
                )
                .await,
            Err("幂等键已用于不同文件或归属".to_owned())
        );
        reopened.close().await;
        remove_test_directory(&root).await;
    }

    #[tokio::test]
    async fn rejects_a_new_upload_when_storage_quota_is_full() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("quota-{}", Uuid::new_v4().simple()));
        let database = root.join("data/files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, Some(5))
            .await
            .expect("带配额的临时服务应能初始化");
        let expected_sha = format!("sha256:{}", sha256_hex(b"1234"));
        let (file_id, session_id) = store
            .create_upload(
                Some("user_test"),
                None,
                "first.txt",
                Some("text/plain"),
                Some(4),
                Some(&expected_sha),
            )
            .await
            .expect("配额内的首个上传应能创建");
        store
            .append_upload(&session_id, b"1234")
            .await
            .expect("配额内的内容应能写入");
        store
            .complete_upload(&session_id)
            .await
            .expect("配额内的文件应能完成");
        assert_eq!(
            store.get_file(&file_id).await.unwrap().unwrap().size_bytes,
            4
        );

        let result = store
            .create_upload(
                Some("user_test"),
                None,
                "second.txt",
                Some("text/plain"),
                Some(2),
                None,
            )
            .await;
        assert_eq!(result, Err("文件服务存储配额不足".to_owned()));

        store.close().await;
        remove_test_directory(&root).await;
    }

    #[tokio::test]
    async fn quota_counts_disk_bytes_when_progress_was_not_saved() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("quota-progress-{}", Uuid::new_v4().simple()));
        let store = FileStore::open_for_tests(
            &root.join("data/files.sqlite"),
            &root.join("objects"),
            1024,
            Some(5),
        )
        .await
        .unwrap();
        let (_, first) = store
            .create_upload(None, None, "first.txt", None, None, None)
            .await
            .unwrap();
        let (_, second) = store
            .create_upload(None, None, "second.txt", None, None, None)
            .await
            .unwrap();
        // 模拟磁盘写入成功、进度 SQL 尚未提交就断电：数据库里的进度仍为零。
        fs::write(store.temp_path(&first), b"1234").await.unwrap();
        assert_eq!(
            store.append_upload(&second, b"56").await,
            Err("文件服务存储配额不足".to_owned())
        );
        assert_eq!(
            fs::metadata(store.temp_path(&second)).await.unwrap().len(),
            0
        );
        // 重命名已完成但数据库事务未提交时，正式对象仍应计入配额。
        let first_file: String =
            sqlx::query_scalar("SELECT file_id FROM upload_sessions WHERE upload_session_id = ?")
                .bind(&first)
                .fetch_one(&store.pool)
                .await
                .unwrap();
        let object_path = store.object_path(&first_file);
        fs::create_dir_all(object_path.parent().unwrap())
            .await
            .unwrap();
        fs::rename(store.temp_path(&first), object_path)
            .await
            .unwrap();
        assert_eq!(store.storage_usage_bytes(None).await.unwrap(), 4);
        assert_eq!(
            store.append_upload(&second, b"56").await,
            Err("文件服务存储配额不足".to_owned())
        );
        store.close().await;
        remove_test_directory(&root).await;
    }

    #[tokio::test]
    async fn concurrent_unknown_size_uploads_share_one_quota_and_reopen_preserves_it() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("quota-concurrent-{}", Uuid::new_v4().simple()));
        let database = root.join("data/files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, Some(5))
            .await
            .unwrap();
        let (_, first) = store
            .create_upload(None, None, "a", None, None, None)
            .await
            .unwrap();
        let (_, second) = store
            .create_upload(None, None, "b", None, None, None)
            .await
            .unwrap();
        // 两个请求争抢剩余容量，只能有一个三字节分片写入。
        let (a, b) = tokio::join!(
            store.append_upload(&first, b"123"),
            store.append_upload(&second, b"456"),
        );
        assert_ne!(a.is_ok(), b.is_ok());
        let (winner, loser) = if a.is_ok() {
            (&first, &second)
        } else {
            (&second, &first)
        };
        store.append_upload(winner, b"78").await.unwrap();
        assert_eq!(store.storage_usage_bytes(None).await.unwrap(), 5);
        assert_eq!(
            store.append_upload(loser, b"9").await,
            Err("文件服务存储配额不足".to_owned())
        );
        assert_eq!(fs::metadata(store.temp_path(loser)).await.unwrap().len(), 0);
        store.complete_upload(winner).await.unwrap();
        // 从临时对象变为正式对象不能重复计费或释放容量。
        assert_eq!(store.storage_usage_bytes(None).await.unwrap(), 5);
        store.close().await;
        let reopened = FileStore::open_for_tests(&database, &objects, 1024, Some(5))
            .await
            .unwrap();
        assert_eq!(reopened.storage_usage_bytes(None).await.unwrap(), 5);
        assert_eq!(
            reopened.append_upload(loser, b"9").await,
            Err("文件服务存储配额不足".to_owned())
        );
        reopened.close().await;
        remove_test_directory(&root).await;
    }

    #[tokio::test]
    async fn completion_rechecks_limits_after_restart_with_a_lower_quota() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("quota-lowered-{}", Uuid::new_v4().simple()));
        let database = root.join("data/files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .unwrap();
        let (file_id, session) = store
            .create_upload(None, None, "a", None, None, None)
            .await
            .unwrap();
        store.append_upload(&session, b"1234").await.unwrap();
        store.close().await;
        let reopened = FileStore::open_for_tests(&database, &objects, 1024, Some(3))
            .await
            .unwrap();
        assert_eq!(
            reopened.complete_upload(&session).await,
            Err("文件服务存储配额不足".to_owned())
        );
        assert_eq!(
            reopened
                .get_file(&file_id)
                .await
                .unwrap()
                .unwrap()
                .file_state,
            "uploading"
        );
        assert!(fs::try_exists(reopened.temp_path(&session)).await.unwrap());
        reopened.close().await;
        // 总配额关闭时，单文件上限仍独立生效。
        let reopened = FileStore::open_for_tests(&database, &objects, 3, None)
            .await
            .unwrap();
        assert_eq!(
            reopened.complete_upload(&session).await,
            Err("上传内容超过允许大小".to_owned())
        );
        reopened.close().await;
        remove_test_directory(&root).await;
    }

    #[tokio::test]
    async fn repeating_completion_returns_the_original_file() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("complete-retry-{}", Uuid::new_v4().simple()));
        let store = FileStore::open_for_tests(
            &root.join("files.sqlite"),
            &root.join("objects"),
            1024,
            None,
        )
        .await
        .unwrap();
        let (file_id, session) = store
            .create_upload(None, None, "retry.txt", None, Some(3), None)
            .await
            .unwrap();
        store.append_upload(&session, b"abc").await.unwrap();
        let original = store.complete_file(&file_id).await.unwrap();
        // 首次成功的响应可能丢失，重复请求不能创建新文件或把成功改判为失败。
        assert_eq!(store.complete_file(&file_id).await, Ok(original));
        let object_path = store.object_path(&file_id);
        fs::write(&object_path, b"xyz").await.unwrap();
        assert_eq!(
            store.complete_file(&file_id).await,
            Err("已完成文件摘要与记录不一致".to_owned())
        );
        fs::write(&object_path, b"abc").await.unwrap();
        store.close().await;
        remove_test_directory(&root).await;
    }

    #[tokio::test]
    async fn offsets_reject_duplicate_writers_and_resume_after_reopening() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("offset-retry-{}", Uuid::new_v4().simple()));
        let database = root.join("files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .unwrap();
        let (file_id, session) = store
            .create_upload(None, None, "resume.txt", None, Some(6), None)
            .await
            .unwrap();
        // 两个调用拿到相同偏移时，只能一个成功，另一个不能重复追加。
        let (first, duplicate) = tokio::join!(
            store.append_upload_at(&session, 0, b"abc"),
            store.append_upload_at(&session, 0, b"abc"),
        );
        assert_ne!(first.is_ok(), duplicate.is_ok());
        assert_eq!(
            store.upload_progress(&file_id).await.unwrap().offset_bytes,
            3
        );
        assert!(store.append_upload_at(&session, 4, b"gap").await.is_err());
        store.close().await;
        let reopened = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .unwrap();
        assert_eq!(
            reopened
                .upload_progress(&file_id)
                .await
                .unwrap()
                .offset_bytes,
            3
        );
        assert!(
            reopened
                .append_upload_at(&session, 0, b"abc")
                .await
                .is_err()
        );
        assert_eq!(reopened.append_upload_at(&session, 3, b"def").await, Ok(6));
        let result = reopened.complete_file(&file_id).await.unwrap();
        assert_eq!(result.sha256, format!("sha256:{}", sha256_hex(b"abcdef")));
        assert_eq!(
            reopened.upload_progress(&file_id).await.unwrap().status,
            "completed"
        );
        // 已完成会话到期仍可以重读成功结果；对象缺失则拒绝。
        sqlx::query("UPDATE upload_sessions SET expires_at = '00000000000000000000' WHERE upload_session_id = ?")
            .bind(&session).execute(&reopened.pool).await.unwrap();
        assert_eq!(reopened.complete_file(&file_id).await, Ok(result));
        let object = reopened.object_path(&file_id);
        fs::rename(&object, object.with_extension("missing-test"))
            .await
            .unwrap();
        assert!(reopened.complete_file(&file_id).await.is_err());
        reopened.close().await;
        remove_test_directory(&root).await;
    }

    #[tokio::test]
    async fn completion_recovers_after_rename_and_rejects_wrong_digest() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("complete-moved-{}", Uuid::new_v4().simple()));
        let database = root.join("files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .unwrap();
        let digest = format!("sha256:{}", sha256_hex(b"abc"));
        let (file_id, session) = store
            .create_upload(None, None, "moved.txt", None, Some(3), Some(&digest))
            .await
            .unwrap();
        store.append_upload_at(&session, 0, b"abc").await.unwrap();
        let object = store.object_path(&file_id);
        fs::create_dir_all(object.parent().unwrap()).await.unwrap();
        fs::rename(store.temp_path(&session), &object)
            .await
            .unwrap();
        store.close().await;
        let reopened = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .unwrap();
        assert_eq!(
            reopened.upload_progress(&file_id).await.unwrap().status,
            "finalizing"
        );
        // 恢复路径仍必须重新验摘要，不能因为对象已重命名就跳过验证。
        fs::write(&object, b"bad").await.unwrap();
        assert!(reopened.complete_file(&file_id).await.is_err());
        assert_eq!(
            reopened
                .get_file(&file_id)
                .await
                .unwrap()
                .unwrap()
                .file_state,
            "uploading"
        );
        fs::write(&object, b"abc").await.unwrap();
        let result = reopened.complete_file(&file_id).await.unwrap();
        assert_eq!(result.sha256, digest);
        assert_eq!(reopened.complete_file(&file_id).await, Ok(result));
        reopened.close().await;
        remove_test_directory(&root).await;
    }

    async fn remove_test_directory(root: &PathBuf) {
        // Windows 释放 SQLite 文件句柄可能晚于 close() 返回，短暂重试只处理这个平台时序。
        let mut last_error = None;
        for _ in 0..20 {
            match fs::remove_dir_all(root).await {
                Ok(()) => return,
                Err(error) => {
                    last_error = Some(error);
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            }
        }
        panic!("测试结束后应移除本测试创建的数据: {:?}", last_error);
    }
}
