//! SQLite 结构、完整性和对象引用核对；备份清单中的摘要不能替代数据库业务校验。
use sqlx::{
    Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::{
    collections::{HashMap, HashSet},
    format,
    path::Path,
};

use super::{
    BackupManifest, BackupReport,
    files::{self, FileEntry},
};

async fn schema_digest(pool: &SqlitePool) -> Result<String, String> {
    // 按固定顺序读取结构并归一化空白；摘要覆盖实际表和索引，不只依赖版本字符串。
    let rows = sqlx::query("SELECT type, name, tbl_name, sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY type, name")
        .fetch_all(pool).await.map_err(|_| "无法读取数据库结构")?;
    let mut schema = Vec::new();
    for row in rows {
        let sql: String = row.try_get("sql").map_err(|_| "数据库结构损坏")?;
        schema.push((
            row.try_get::<String, _>("type")
                .map_err(|_| "数据库结构损坏")?,
            row.try_get::<String, _>("name")
                .map_err(|_| "数据库结构损坏")?,
            row.try_get::<String, _>("tbl_name")
                .map_err(|_| "数据库结构损坏")?,
            sql.split_whitespace().collect::<Vec<_>>().join(" "),
        ));
    }
    Ok(files::digest(
        &serde_json::to_vec(&schema).map_err(|_| "无法编码数据库结构")?,
    ))
}

pub(super) async fn expected_schema_digest() -> Result<String, String> {
    // 这里的临时内存库只用来推导预期结构，不保存用户文件，也不会替代正式持久化数据库。
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .map_err(|_| "无法创建结构校验数据库")?;
    let result = async {
        crate::storage::apply_schema(&pool).await?;
        schema_digest(&pool).await
    }
    .await;
    pool.close().await;
    result
}

pub(super) async fn validate_snapshot(
    path: &Path,
    manifest: &BackupManifest,
) -> Result<BackupReport, String> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .read_only(true)
                .immutable(true)
                .create_if_missing(false),
        )
        .await
        .map_err(|_| "无法只读打开备份数据库")?;
    let result = async {
        // 同时检查数据库自身完整性、支持的结构和对象关联，三者缺一都拒绝恢复。
        let check: Vec<String> = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_all(&pool)
            .await
            .map_err(|_| "无法检查 SQLite 完整性")?;
        if check != ["ok"] {
            return Err("SQLite 完整性检查未通过".to_owned());
        }
        let actual = schema_digest(&pool).await?;
        if actual != manifest.schema_contract_sha256 || actual != expected_schema_digest().await? {
            return Err("备份数据库结构与当前受支持版本不一致".to_owned());
        }
        validate_objects(&pool, manifest).await
    }
    .await;
    pool.close().await;
    result
}

fn id_suffix<'a>(text: &'a str, prefix: &str) -> Result<&'a str, String> {
    text.strip_prefix(prefix)
        .filter(|suffix| {
            suffix.len() == 32
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or_else(|| "数据库包含无效的文件/上传编号".to_owned())
}

fn object_name(file_id: &str) -> Result<String, String> {
    // 文件编号必须保持服务生成格式，随后才能安全地切片生成对象相对路径。
    let suffix = id_suffix(file_id, "file_")?;
    Ok(format!("{}/{}/{file_id}.bin", &suffix[..2], &suffix[2..4]))
}

fn file_entry<'a>(
    entries: &'a HashMap<&str, &FileEntry>,
    relative: &str,
) -> Result<&'a FileEntry, String> {
    files::validate_relative(relative)?;
    entries
        .get(format!("objects/{relative}").as_str())
        .copied()
        .ok_or_else(|| format!("数据库引用的对象不在备份中：{relative}"))
}

fn verify_content(entry: &FileEntry, size: i64, sha256: Option<String>) -> Result<(), String> {
    // 数据库大小和摘要必须与实际备份内容一致，仅有一份合法清单还不足以证明可用。
    if u64::try_from(size).ok() != Some(entry.size_bytes)
        || sha256
            .as_deref()
            .map(|s| s.strip_prefix("sha256:").unwrap_or(s))
            != Some(entry.sha256.as_str())
    {
        return Err(format!("对象内容与数据库大小/摘要不一致：{}", entry.path));
    }
    Ok(())
}

async fn validate_objects(
    pool: &SqlitePool,
    manifest: &BackupManifest,
) -> Result<BackupReport, String> {
    let entries: HashMap<&str, &FileEntry> = manifest
        .files
        .iter()
        .map(|f| (f.path.as_str(), f))
        .collect();
    let mut known = HashSet::new();
    let mut report = BackupReport {
        file_count: manifest.files.len(),
        ..Default::default()
    };
    for entry in &manifest.files {
        if entry.path.starts_with("objects/") {
            report.object_bytes = report
                .object_bytes
                .checked_add(entry.size_bytes)
                .ok_or("备份对象总大小溢出")?;
        }
    }
    let rows = sqlx::query(
        "SELECT file_id, file_state, object_state, object_path, size_bytes, sha256 FROM files",
    )
    .fetch_all(pool)
    .await
    .map_err(|_| "无法核对文件元数据")?;
    for row in rows {
        let file_id: String = row.try_get("file_id").map_err(|_| "文件记录损坏")?;
        let expected = object_name(&file_id)?;
        let path: Option<String> = row.try_get("object_path").map_err(|_| "文件路径损坏")?;
        if let Some(path) = &path {
            if path != &expected {
                return Err("文件对象路径与随机编号不匹配".to_owned());
            }
            known.insert(format!("objects/{path}"));
        }
        let state: String = row.try_get("file_state").map_err(|_| "文件状态损坏")?;
        let object_state: String = row.try_get("object_state").map_err(|_| "对象状态损坏")?;
        if state == "available" && object_state == "present" {
            let entry = file_entry(&entries, path.as_deref().ok_or("可用文件缺少对象路径")?)?;
            verify_content(
                entry,
                row.try_get("size_bytes").map_err(|_| "文件大小损坏")?,
                row.try_get("sha256").map_err(|_| "文件摘要损坏")?,
            )?;
            report.available_files += 1;
        } else if state == "available" {
            report.known_missing_files += 1;
        }
    }
    // 版本是交付证据的一部分；即使当前文件能下载，也不能遗漏仍为可用文件的历史版本。
    let versions = sqlx::query("SELECT v.object_path, v.size_bytes, v.sha256 FROM file_versions v JOIN files f ON f.file_id = v.file_id WHERE v.object_state = 'present' AND f.file_state = 'available' AND f.object_state = 'present'")
        .fetch_all(pool).await.map_err(|_| "无法核对文件版本")?;
    for row in versions {
        let path: String = row.try_get("object_path").map_err(|_| "文件版本路径损坏")?;
        verify_content(
            file_entry(&entries, &path)?,
            row.try_get("size_bytes").map_err(|_| "版本大小损坏")?,
            row.try_get("sha256").map_err(|_| "版本摘要损坏")?,
        )?;
        known.insert(format!("objects/{path}"));
    }
    // 开放会话可能已重命名但未提交，允许找到临时或正式对象，再核对已接收长度。
    let sessions = sqlx::query("SELECT upload_session_id, file_id, expected_size_bytes, received_size_bytes FROM upload_sessions WHERE status = 'open'")
        .fetch_all(pool).await.map_err(|_| "无法核对未完成上传")?;
    for row in sessions {
        let id: String = row
            .try_get("upload_session_id")
            .map_err(|_| "上传记录损坏")?;
        id_suffix(&id, "upload_")?;
        let file_id: String = row.try_get("file_id").map_err(|_| "上传记录损坏")?;
        let temp = format!("objects/.tmp/{id}.part");
        let object = format!("objects/{}", object_name(&file_id)?);
        let entry = entries
            .get(temp.as_str())
            .or_else(|| entries.get(object.as_str()))
            .ok_or("未完成上传缺少临时或正式对象")?;
        let received: i64 = row
            .try_get("received_size_bytes")
            .map_err(|_| "上传进度损坏")?;
        let expected: Option<i64> = row
            .try_get("expected_size_bytes")
            .map_err(|_| "预期大小损坏")?;
        if received < 0
            || received as u64 > entry.size_bytes
            || expected.is_some_and(|n| n < 0 || entry.size_bytes > n as u64)
        {
            return Err("上传进度与对象大小矛盾".to_owned());
        }
        known.insert(temp);
        known.insert(object);
        report.open_uploads += 1;
    }
    // 本项目不建外键，这里显式检查失效引用，防止恢复后留下找不到主记录的业务数据。
    let dangling: i64 = sqlx::query_scalar("SELECT (SELECT COUNT(*) FROM file_versions v LEFT JOIN files f ON f.file_id = v.file_id WHERE f.file_id IS NULL) + (SELECT COUNT(*) FROM upload_sessions u LEFT JOIN files f ON f.file_id = u.file_id WHERE f.file_id IS NULL) + (SELECT COUNT(*) FROM file_references r LEFT JOIN files f ON f.file_id = r.file_id WHERE f.file_id IS NULL)")
        .fetch_one(pool).await.map_err(|_| "无法核对数据库关联")?;
    if dangling != 0 {
        return Err("备份数据库存在失效业务关联".to_owned());
    }
    report.orphan_objects = manifest
        .files
        .iter()
        .filter(|f| f.path.starts_with("objects/") && !known.contains(&f.path))
        .map(|f| f.path.clone())
        .collect();
    Ok(report)
}

/// 历史版本曾写入绝对 temp_path；恢复时根据已验证的会话编号改成相对路径。
pub(super) async fn normalize_upload_paths(path: &Path) -> Result<(), String> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(false),
        )
        .await
        .map_err(|_| "无法打开恢复后的数据库")?;
    let result = async {
        let ids: Vec<String> = sqlx::query_scalar("SELECT upload_session_id FROM upload_sessions")
            .fetch_all(&pool)
            .await
            .map_err(|_| "无法读取上传会话")?;
        // 历史绝对路径只在恢复目标内改写；根据已校验会话编号生成路径，不沿用旧机器盘符。
        let mut tx = pool.begin().await.map_err(|_| "无法开始恢复路径事务")?;
        for id in ids {
            id_suffix(&id, "upload_")?;
            sqlx::query("UPDATE upload_sessions SET temp_path = ? WHERE upload_session_id = ?")
                .bind(format!(".tmp/{id}.part"))
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(|_| "无法恢复上传路径")?;
        }
        tx.commit()
            .await
            .map_err(|_| "无法提交上传路径恢复".to_owned())
    }
    .await;
    pool.close().await;
    result
}
