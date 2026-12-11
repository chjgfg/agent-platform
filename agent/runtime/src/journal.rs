use std::{matches, path::Path, sync::Arc};

use platform_agent_sdk::{AgentError, AgentResult, CheckpointWriter, SignedReceipt, TaskInput};
use sqlx::{
    Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};

/// 运行账本与结果发件箱共用 SQLite。业务执行开始前先写 running，结果写完后才能提交。
#[derive(Clone)]
pub struct RunJournal {
    pool: SqlitePool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartDecision {
    Execute,
    AlreadyDelivered,
    Uncertain,
}

/// 区分没有进度、可恢复进度及旧/不匹配进度；待核对不能静默退回从头执行。
#[derive(Debug, PartialEq)]
pub enum CheckpointDecision {
    StartFresh,
    Resume(serde_json::Value),
    ReviewRequired { execution_id: String },
}

pub struct PendingReceipt {
    pub task: TaskInput,
    pub result: AgentResult,
    pub receipt: SignedReceipt,
}

impl RunJournal {
    pub async fn open(path: &Path) -> Result<Self, AgentError> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            tokio::fs::create_dir_all(parent).await?;
        }
        // 运行账本打开指定磁盘文件；重启后相同路径继续保留执行与检查点，不依赖进程内存。
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .map_err(|_| journal_error())?;
        sqlx::query("CREATE TABLE IF NOT EXISTS runtime_runs (execution_id TEXT PRIMARY KEY, task_text TEXT NOT NULL, status TEXT NOT NULL, result_text TEXT, receipt_text TEXT)")
            .execute(&pool).await.map_err(|_| journal_error())?;
        // 检查点单独按任务版本、步骤和输入摘要索引，后续代次只能读取完全匹配的进度。
        sqlx::query("CREATE TABLE IF NOT EXISTS runtime_checkpoints (execution_id TEXT PRIMARY KEY, platform_domain TEXT NOT NULL, task_id TEXT NOT NULL, task_version_id TEXT NOT NULL, step_id TEXT NOT NULL, input_sha256 TEXT NOT NULL, attempt INTEGER NOT NULL, checkpoint_text TEXT NOT NULL)")
            .execute(&pool).await.map_err(|_| journal_error())?;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_runtime_checkpoints_scope ON runtime_checkpoints (platform_domain, task_id, task_version_id, step_id, input_sha256, attempt)")
            .execute(&pool).await.map_err(|_| journal_error())?;
        // 兼容已有账本：新列为空的历史检查点保留原样，不从已脱敏 task_text 猜测业务摘要。
        let has_business_digest: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info('runtime_checkpoints') WHERE name = 'business_input_sha256'")
            .fetch_one(&pool).await.map_err(|_| journal_error())?;
        if has_business_digest == 0 {
            sqlx::query("ALTER TABLE runtime_checkpoints ADD COLUMN business_input_sha256 TEXT")
                .execute(&pool)
                .await
                .map_err(|_| journal_error())?;
        }
        Ok(Self { pool })
    }

    /// 给当前执行建立受限的检查点写入器，不把数据库连接暴露给业务 Agent。
    pub fn checkpoint_writer(&self, task: &TaskInput) -> Arc<dyn CheckpointWriter> {
        Arc::new(JournalCheckpointWriter {
            journal: self.clone(),
            task: task.clone(),
        })
    }

    /// 只从更早代次、相同平台/任务版本/步骤中找最近检查点，再严格核对业务摘要。
    pub async fn checkpoint_for_retry(
        &self,
        task: &TaskInput,
    ) -> Result<CheckpointDecision, AgentError> {
        task.validate_input()?;
        let attempt = i64::from(task.attempt);
        let saved: Option<(String, Option<String>, String)> = sqlx::query_as(
            "SELECT execution_id, business_input_sha256, checkpoint_text FROM runtime_checkpoints WHERE platform_domain = ? AND task_id = ? AND task_version_id = ? AND step_id = ? AND attempt < ? ORDER BY attempt DESC LIMIT 1",
        )
        .bind(&task.platform_domain)
        .bind(&task.task_id)
        .bind(&task.task_version_id)
        .bind(&task.step_id)
        .bind(attempt)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| journal_error())?;
        let Some((execution_id, business_digest, text)) = saved else {
            return Ok(CheckpointDecision::StartFresh);
        };
        // 只找到旧记录还不够；必须核对业务摘要，历史缺摘要或输入不同都要求人工检查。
        let expected = task.manifest().checkpoint_sha256()?;
        if business_digest.as_deref() != Some(expected.as_str()) {
            return Ok(CheckpointDecision::ReviewRequired { execution_id });
        }
        Ok(CheckpointDecision::Resume(serde_json::from_str(&text)?))
    }

    pub async fn begin(&self, task: &TaskInput) -> Result<StartDecision, AgentError> {
        // 回执重传只需要任务标识，持久化时去掉模型令牌和文件授权链接。
        let mut saved_task = task.clone();
        saved_task.model_access = None;
        saved_task.input_files.clear();
        // 以 execution_id 唯一插入作为业务开始门；只有首次插入成功才能执行业务。
        let saved = sqlx::query("INSERT OR IGNORE INTO runtime_runs (execution_id, task_text, status) VALUES (?, ?, 'running')")
            .bind(&task.execution_id).bind(serde_json::to_string(&saved_task)?)
            .execute(&self.pool).await.map_err(|_| journal_error())?;
        if saved.rows_affected() == 1 {
            return Ok(StartDecision::Execute);
        }
        let existing =
            sqlx::query("SELECT status, task_text FROM runtime_runs WHERE execution_id = ?")
                .bind(&task.execution_id)
                .fetch_one(&self.pool)
                .await
                .map_err(|_| journal_error())?;
        let status: String = existing.try_get("status").map_err(|_| journal_error())?;
        let text: String = existing.try_get("task_text").map_err(|_| journal_error())?;
        let recorded: TaskInput = serde_json::from_str(&text)?;
        // 相同执行 ID 却携带不同作用域时拒绝，不能覆盖原账本或沿用它的成功状态。
        if recorded.receipt_scope() != task.receipt_scope() {
            return Err(AgentError::ExecutionUncertain(task.execution_id.clone()));
        }
        if status == "delivered" {
            Ok(StartDecision::AlreadyDelivered)
        } else {
            Ok(StartDecision::Uncertain)
        }
    }

    pub async fn stage(
        &self,
        task: &TaskInput,
        result: &AgentResult,
        receipt: &SignedReceipt,
    ) -> Result<(), AgentError> {
        receipt.verify(task, result)?;
        let text: String = sqlx::query_scalar(
            "SELECT task_text FROM runtime_runs WHERE execution_id = ? AND status = 'running'",
        )
        .bind(&task.execution_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| journal_error())?;
        let recorded: TaskInput = serde_json::from_str(&text)?;
        if recorded.receipt_scope() != task.receipt_scope() {
            return Err(AgentError::ExecutionUncertain(task.execution_id.clone()));
        }
        // 结果与签名一起从 running 变成 pending；原子写入成功后网络发件箱才有内容。
        let changed = sqlx::query("UPDATE runtime_runs SET status = 'pending', result_text = ?, receipt_text = ? WHERE execution_id = ? AND status = 'running'")
            .bind(serde_json::to_string(result)?).bind(serde_json::to_string(receipt)?)
            .bind(&task.execution_id).execute(&self.pool).await.map_err(|_| journal_error())?;
        if changed.rows_affected() != 1 {
            return Err(journal_error());
        }
        Ok(())
    }

    pub async fn pending(&self) -> Result<Option<PendingReceipt>, AgentError> {
        let row = sqlx::query("SELECT task_text, result_text, receipt_text FROM runtime_runs WHERE status = 'pending' ORDER BY execution_id LIMIT 1")
            .fetch_optional(&self.pool).await.map_err(|_| journal_error())?;
        let Some(row) = row else {
            return Ok(None);
        };
        let task: String = row.try_get("task_text").map_err(|_| journal_error())?;
        let result: String = row.try_get("result_text").map_err(|_| journal_error())?;
        let receipt: String = row.try_get("receipt_text").map_err(|_| journal_error())?;
        Ok(Some(PendingReceipt {
            task: serde_json::from_str(&task)?,
            result: serde_json::from_str(&result)?,
            receipt: serde_json::from_str(&receipt)?,
        }))
    }

    pub async fn delivered(&self, execution_id: &str) -> Result<(), AgentError> {
        // 只有平台确认收下原回执才标 delivered，不能在请求发出时提前记成功。
        let changed = sqlx::query("UPDATE runtime_runs SET status = 'delivered' WHERE execution_id = ? AND status = 'pending'")
            .bind(execution_id).execute(&self.pool).await.map_err(|_| journal_error())?;
        if changed.rows_affected() != 1 {
            return Err(journal_error());
        }
        Ok(())
    }

    /// 平台拒绝或请求停止后，将本地执行留在待核对状态，避免重启后再次投递或重做。
    pub async fn mark_uncertain(&self, execution_id: &str) -> Result<(), AgentError> {
        let changed = sqlx::query(
            "UPDATE runtime_runs SET status = 'uncertain' WHERE execution_id = ? AND status IN ('running','pending')",
        )
        .bind(execution_id)
        .execute(&self.pool)
        .await
        .map_err(|_| journal_error())?;
        if changed.rows_affected() == 1 {
            return Ok(());
        }
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM runtime_runs WHERE execution_id = ?")
                .bind(execution_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| journal_error())?;
        // 重复标记 uncertain 可重放；其他不存在或已交付状态不能被悄悄改写。
        if status.as_deref() == Some("uncertain") {
            Ok(())
        } else {
            Err(journal_error())
        }
    }

    pub async fn uncertain_run(&self) -> Result<Option<String>, AgentError> {
        sqlx::query_scalar("SELECT execution_id FROM runtime_runs WHERE status IN ('running','uncertain') ORDER BY execution_id LIMIT 1")
            .fetch_optional(&self.pool).await.map_err(|_| journal_error())
    }
}

/// 绑定到单个 execution_id 的检查点写入器，只允许该执行更新自己的记录。
struct JournalCheckpointWriter {
    journal: RunJournal,
    task: TaskInput,
}

#[platform_agent_sdk::async_trait]
impl CheckpointWriter for JournalCheckpointWriter {
    async fn save(&self, checkpoint: serde_json::Value) -> Result<(), AgentError> {
        self.task.validate_input()?;
        let business_digest = self.task.manifest().checkpoint_sha256()?;
        let checkpoint_text = serde_json::to_string(&checkpoint)?;
        if checkpoint_text.len() > MAX_CHECKPOINT_BYTES {
            return Err(AgentError::Invalid("检查点超过 1 MiB 上限".to_owned()));
        }
        // 递归拒绝常见敏感字段名；这是防误存检查，不保证识别任意文本中隐藏的秘密。
        if contains_secret_field(&checkpoint) {
            return Err(AgentError::Invalid(
                "检查点不能包含凭证、令牌或私钥字段".to_owned(),
            ));
        }

        // 先锁定本地账本事务，确保只有当前运行中的同一执行能保存检查点。
        let mut transaction = self
            .journal
            .pool
            .begin()
            .await
            .map_err(|_| journal_error())?;
        let run = sqlx::query("SELECT status, task_text FROM runtime_runs WHERE execution_id = ?")
            .bind(&self.task.execution_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| journal_error())?
            .ok_or_else(journal_error)?;
        let status: String = run.try_get("status").map_err(|_| journal_error())?;
        let task_text: String = run.try_get("task_text").map_err(|_| journal_error())?;
        let recorded_task: TaskInput = serde_json::from_str(&task_text)?;
        if status != "running" || recorded_task.receipt_scope() != self.task.receipt_scope() {
            return Err(AgentError::ExecutionUncertain(
                self.task.execution_id.clone(),
            ));
        }

        let attempt = i64::from(self.task.attempt);
        // 更新检查点必须仍属同一作用域和代次；身份不符时不能用同一主键覆盖旧进度。
        let changed = sqlx::query(
            "INSERT INTO runtime_checkpoints (execution_id, platform_domain, task_id, task_version_id, step_id, input_sha256, attempt, checkpoint_text, business_input_sha256) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(execution_id) DO UPDATE SET checkpoint_text = excluded.checkpoint_text, business_input_sha256 = excluded.business_input_sha256 WHERE runtime_checkpoints.platform_domain = excluded.platform_domain AND runtime_checkpoints.task_id = excluded.task_id AND runtime_checkpoints.task_version_id = excluded.task_version_id AND runtime_checkpoints.step_id = excluded.step_id AND runtime_checkpoints.input_sha256 = excluded.input_sha256 AND runtime_checkpoints.attempt = excluded.attempt AND (runtime_checkpoints.business_input_sha256 IS NULL OR runtime_checkpoints.business_input_sha256 = excluded.business_input_sha256)",
        )
        .bind(&self.task.execution_id)
        .bind(&self.task.platform_domain)
        .bind(&self.task.task_id)
        .bind(&self.task.task_version_id)
        .bind(&self.task.step_id)
        .bind(&self.task.input_sha256)
        .bind(attempt)
        .bind(checkpoint_text)
        .bind(business_digest)
        .execute(&mut *transaction)
        .await
        .map_err(|_| journal_error())?;
        if changed.rows_affected() != 1 {
            return Err(AgentError::ExecutionUncertain(
                self.task.execution_id.clone(),
            ));
        }
        transaction.commit().await.map_err(|_| journal_error())?;
        Ok(())
    }
}

const MAX_CHECKPOINT_BYTES: usize = 1024 * 1024;

/// 常见的秘密字段名直接拒绝，避免 Agent 不慎把凭证存进本地运行账本。
fn contains_secret_field(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(fields) => fields.iter().any(|(name, value)| {
            let normalized = name.to_ascii_lowercase().replace('-', "_");
            matches!(
                normalized.as_str(),
                "api_key"
                    | "apikey"
                    | "access_token"
                    | "refresh_token"
                    | "authorization"
                    | "private_key"
                    | "secret"
                    | "secret_key"
                    | "password"
                    | "credential"
                    | "credentials"
            ) || contains_secret_field(value)
        }),
        serde_json::Value::Array(values) => values.iter().any(contains_secret_field),
        _ => false,
    }
}

fn journal_error() -> AgentError {
    AgentError::Journal("无法读写持久化执行账本".to_owned())
}

#[cfg(test)]
mod tests {
    use std::{
        format, matches,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use serde_json::json;

    use super::{CheckpointDecision, RunJournal, StartDecision};
    use platform_agent_sdk::TaskInput;

    static NEXT_TEST_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    fn task(execution_id: &str, attempt: u32, goal: &str) -> TaskInput {
        let mut task = TaskInput {
            platform_domain: "platform-test".to_owned(),
            input_sha256: String::new(),
            task_id: "task-test".to_owned(),
            task_version_id: "version-test".to_owned(),
            step_id: "step-test".to_owned(),
            execution_id: execution_id.to_owned(),
            attempt,
            goal: goal.to_owned(),
            input_files: Vec::new(),
            output_requirements: json!({"type": "object"}),
            feedback: None,
            model_access: None,
            tool_permissions: Vec::new(),
        };
        task.input_sha256 = task.calculate_input_sha256().unwrap();
        task
    }

    fn unique_test_directory() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("系统时间应晚于 Unix epoch")
            .as_nanos();
        let sequence = NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        PathBuf::from("target/runtime-checkpoint-tests")
            .join(format!("case-{}-{nonce}-{sequence}", std::process::id()))
    }

    #[tokio::test]
    async fn old_checkpoint_is_preserved_but_requires_review_after_migration() {
        let directory = unique_test_directory();
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("runtime.sqlite");
        // 先创建真实旧结构；新程序必须保留正文，不猜测无法从脱敏输入还原的业务摘要。
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::query("CREATE TABLE runtime_checkpoints (execution_id TEXT PRIMARY KEY, platform_domain TEXT NOT NULL, task_id TEXT NOT NULL, task_version_id TEXT NOT NULL, step_id TEXT NOT NULL, input_sha256 TEXT NOT NULL, attempt INTEGER NOT NULL, checkpoint_text TEXT NOT NULL)")
            .execute(&pool).await.unwrap();
        let first = task("old-execution", 1, "same-input");
        sqlx::query("INSERT INTO runtime_checkpoints VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&first.execution_id)
            .bind(&first.platform_domain)
            .bind(&first.task_id)
            .bind(&first.task_version_id)
            .bind(&first.step_id)
            .bind(&first.input_sha256)
            .bind(1)
            .bind(r#"{"done":[1]}"#)
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
        for _ in 0..2 {
            let journal = RunJournal::open(&path).await.unwrap();
            let retry = task("new-execution", 2, "same-input");
            assert_eq!(
                journal.checkpoint_for_retry(&retry).await.unwrap(),
                CheckpointDecision::ReviewRequired {
                    execution_id: first.execution_id.clone()
                }
            );
            let saved: (String, Option<String>) = sqlx::query_as("SELECT checkpoint_text, business_input_sha256 FROM runtime_checkpoints WHERE execution_id = ?")
                .bind(&first.execution_id).fetch_one(&journal.pool).await.unwrap();
            assert_eq!(saved, (r#"{"done":[1]}"#.to_owned(), None));
            journal.pool.close().await;
        }
        println!("legacy checkpoint evidence={}", directory.display());
    }

    #[tokio::test]
    async fn checkpoint_with_real_input_digest_survives_new_execution_identity() {
        let directory = unique_test_directory();
        let journal = RunJournal::open(&directory.join("runtime.sqlite"))
            .await
            .unwrap();
        let mut first = task("real-execution-1", 1, "");
        first.input_sha256 = first.calculate_input_sha256().unwrap();
        first.validate_input().unwrap();
        journal.begin(&first).await.unwrap();
        journal
            .checkpoint_writer(&first)
            .save(json!({"next_item": 3}))
            .await
            .unwrap();
        journal.mark_uncertain(&first.execution_id).await.unwrap();
        // 新 execution_id 和 attempt 必须生成新的签名输入摘要；不能手填相同摘要让测试通过。
        let mut retry = first.clone();
        retry.execution_id = "real-execution-2".to_owned();
        retry.attempt = 2;
        retry.input_sha256 = retry.calculate_input_sha256().unwrap();
        retry.validate_input().unwrap();
        assert_ne!(first.input_sha256, retry.input_sha256);
        journal.begin(&retry).await.unwrap();
        assert_eq!(
            journal.checkpoint_for_retry(&retry).await.unwrap(),
            CheckpointDecision::Resume(json!({"next_item": 3}))
        );
        journal.pool.close().await;
        // 留存对照测试账本，不清除失败证据。
        println!("checkpoint evidence={}", directory.display());
    }

    #[tokio::test]
    async fn reuses_checkpoint_only_for_a_newer_matching_execution() {
        let directory = unique_test_directory();
        std::fs::create_dir_all(&directory).expect("应创建本测试专用目录");
        let database = directory.join("runtime.sqlite");
        let journal = RunJournal::open(&database)
            .await
            .expect("运行账本应能创建检查点表");

        let first = task("execution-1", 1, "same-input");
        assert!(matches!(
            journal.begin(&first).await.expect("首次执行应写入账本"),
            StartDecision::Execute
        ));
        journal
            .checkpoint_writer(&first)
            .save(json!({"next_step": 3, "completed_ids": ["a", "b"]}))
            .await
            .expect("执行中应能保存不含秘密的进度");

        let retry = task("execution-2", 2, "same-input");
        assert!(matches!(
            journal.begin(&retry).await.expect("新代次应写入独立账本"),
            StartDecision::Execute
        ));
        assert_eq!(
            journal
                .checkpoint_for_retry(&retry)
                .await
                .expect("应按执行范围读取检查点"),
            CheckpointDecision::Resume(json!({"next_step": 3, "completed_ids": ["a", "b"]}))
        );

        let same_attempt = task("execution-3", 1, "same-input");
        assert_eq!(
            journal
                .checkpoint_for_retry(&same_attempt)
                .await
                .expect("同代次不能取旧检查点"),
            CheckpointDecision::StartFresh
        );
        let changed_input = task("execution-4", 2, "changed-input");
        assert_eq!(
            journal
                .checkpoint_for_retry(&changed_input)
                .await
                .expect("输入摘要不同不能复用检查点"),
            CheckpointDecision::ReviewRequired {
                execution_id: first.execution_id.clone()
            }
        );
        let mut changed_platform = task("execution-5", 2, "same-input");
        changed_platform.platform_domain = "other-platform".to_owned();
        changed_platform.input_sha256 = changed_platform.calculate_input_sha256().unwrap();
        assert_eq!(
            journal
                .checkpoint_for_retry(&changed_platform)
                .await
                .expect("平台标识不同不能复用检查点"),
            CheckpointDecision::StartFresh
        );
        let mut changed_version = task("execution-6", 2, "same-input");
        changed_version.task_version_id = "other-version".to_owned();
        changed_version.input_sha256 = changed_version.calculate_input_sha256().unwrap();
        assert_eq!(
            journal
                .checkpoint_for_retry(&changed_version)
                .await
                .expect("任务版本不同不能复用检查点"),
            CheckpointDecision::StartFresh
        );
        let mut changed_step = task("execution-7", 2, "same-input");
        changed_step.step_id = "other-step".to_owned();
        changed_step.input_sha256 = changed_step.calculate_input_sha256().unwrap();
        assert_eq!(
            journal
                .checkpoint_for_retry(&changed_step)
                .await
                .expect("任务步骤不同不能复用检查点"),
            CheckpointDecision::StartFresh
        );

        journal.pool.close().await;
        drop(journal);
        std::fs::remove_dir_all(&directory).expect("应清理本测试创建的唯一目录");
    }

    #[tokio::test]
    async fn rejects_secret_fields_and_oversized_checkpoints() {
        let directory = unique_test_directory();
        std::fs::create_dir_all(&directory).expect("应创建本测试专用目录");
        let database = directory.join("runtime.sqlite");
        let journal = RunJournal::open(&database)
            .await
            .expect("运行账本应能初始化");
        let current = task("execution-secret", 1, "input");
        journal.begin(&current).await.expect("应登记执行");
        let writer = journal.checkpoint_writer(&current);

        assert!(
            writer
                .save(json!({"access_token": "never-store"}))
                .await
                .is_err()
        );
        let oversized = "x".repeat(1024 * 1024 + 1);
        assert!(writer.save(json!({"progress": oversized})).await.is_err());

        let saved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runtime_checkpoints")
            .fetch_one(&journal.pool)
            .await
            .expect("应能核对检查点记录数");
        assert_eq!(saved, 0, "拒绝的检查点不得写入磁盘");
        drop(writer);
        journal.pool.close().await;
        drop(journal);
        std::fs::remove_dir_all(&directory).expect("应清理本测试创建的唯一目录");
    }

    #[tokio::test]
    async fn cancellation_keeps_the_execution_from_being_restarted_or_delivered() {
        let directory = unique_test_directory();
        std::fs::create_dir_all(&directory).expect("应创建本测试专用目录");
        let journal = RunJournal::open(&directory.join("runtime.sqlite"))
            .await
            .expect("运行账本应能初始化");
        let current = task("execution-cancelled", 1, "input");
        journal.begin(&current).await.expect("应登记执行");

        journal
            .mark_uncertain(&current.execution_id)
            .await
            .expect("停止执行后应保存待核对状态");
        assert!(journal.pending().await.expect("应读取发件箱").is_none());
        assert_eq!(
            journal.begin(&current).await.expect("同一执行不能重新开始"),
            StartDecision::Uncertain
        );
        assert_eq!(
            journal.uncertain_run().await.expect("应能查询待核对执行"),
            Some(current.execution_id)
        );

        journal.pool.close().await;
        drop(journal);
        std::fs::remove_dir_all(&directory).expect("应清理本测试创建的唯一目录");
    }
}
