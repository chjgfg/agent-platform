//! 离线备份/校验/恢复：只向新目录写入，不覆盖运行数据，也不导出环境变量或管理令牌。
use std::{
    format,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tokio::fs;

use crate::{config::Config, instance::InstanceGuard, storage::FileStore};

mod database;
mod files;
#[cfg(test)]
mod tests;

use files::{
    FileEntry, collect_files, copy_file, hash_file, new_directory, read_manifest, write_json,
};

const FORMAT_VERSION: u32 = 1;
const SCHEMA_SQL: &str = include_str!("../文件服务 SQLite 建表.sql");

/// 只列出允许运维带走的非秘密配置；禁止直接序列化包含令牌的 Config。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupSettings {
    pub max_upload_bytes: u64,
    pub max_storage_bytes: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupManifest {
    pub format_version: u32,
    pub service_version: String,
    pub created_at_unix: u64,
    pub schema_sql_sha256: String,
    pub schema_contract_sha256: String,
    pub settings: BackupSettings,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Serialize, Default)]
pub struct BackupReport {
    pub file_count: usize,
    pub object_bytes: u64,
    pub available_files: u64,
    pub open_uploads: u64,
    pub known_missing_files: u64,
    /// 不删除这些对象；恢复扫描会把孤立正式对象登记到隔离表。
    pub orphan_objects: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RestoreReport {
    pub destination: PathBuf,
    pub inventory: BackupReport,
    pub recovery: crate::storage::RecoveryReport,
}

/// 数据源必须已经停服。SQLite 快照读取 WAL 中已提交的数据，不是只复制主文件。
pub async fn create(config: &Config, destination: &Path) -> Result<BackupReport, String> {
    files::require_plain_file(&config.database_path).await?;
    files::require_directory(&config.objects_root).await?;
    let database = fs::canonicalize(&config.database_path)
        .await
        .map_err(|_| "无法定位源数据库")?;
    let objects = fs::canonicalize(&config.objects_root)
        .await
        .map_err(|_| "无法定位对象目录")?;
    // 先规范化源和目标再检查包含关系，防止备份把自身递归复制进去或覆盖源数据。
    let target = files::resolve_new_directory(destination).await?;
    if target.starts_with(&objects) || objects.starts_with(&target) || database.starts_with(&target)
    {
        return Err("备份目录必须与源数据库和对象目录分离".to_owned());
    }
    // 拿到与在线服务相同的独占锁后才创建目标，运行中的服务会使备份直接失败。
    let _guard = InstanceGuard::acquire(&database, &objects)?;
    let target = new_directory(&target).await?;
    fs::create_dir(target.join("data"))
        .await
        .map_err(|_| "无法创建备份数据库目录")?;
    fs::create_dir(target.join("objects"))
        .await
        .map_err(|_| "无法创建备份对象目录")?;
    let snapshot = target.join("data/files.sqlite");
    let source = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(&database)
                .read_only(true)
                .create_if_missing(false),
        )
        .await
        .map_err(|_| "无法只读打开源数据库")?;
    // 由数据库生成一致性快照，包含已提交的日志数据；不能只复制可能落后的主文件。
    let snapshot_result = sqlx::query("VACUUM INTO ?")
        .bind(snapshot.to_str().ok_or("备份路径必须是有效 Unicode")?)
        .execute(&source)
        .await;
    source.close().await;
    snapshot_result.map_err(|_| "SQLite 一致性快照失败；未生成完成清单")?;
    // 快照完成后显式同步文件；失败时不发布 manifest.json。
    fs::OpenOptions::new()
        .write(true)
        .open(&snapshot)
        .await
        .map_err(|_| "无法打开快照")?
        .sync_all()
        .await
        .map_err(|_| "无法持久化快照")?;
    // 对象按文件复制并计算摘要，数据库快照与对象清单一起构成可校验的备份。
    let mut entries = Vec::new();
    entries.push(hash_file(&target, "data/files.sqlite").await?);
    for name in collect_files(&objects, true).await? {
        let entry = copy_file(
            &objects.join(&name),
            &target.join("objects").join(&name),
            &format!("objects/{name}"),
        )
        .await?;
        entries.push(entry);
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let schema_contract_sha256 = database::expected_schema_digest().await?;
    let manifest = BackupManifest {
        format_version: FORMAT_VERSION,
        service_version: env!("CARGO_PKG_VERSION").to_owned(),
        created_at_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "系统时钟无效")?
            .as_secs(),
        schema_sql_sha256: files::digest(SCHEMA_SQL.as_bytes()),
        schema_contract_sha256,
        settings: BackupSettings {
            max_upload_bytes: config.max_upload_bytes,
            max_storage_bytes: config.max_storage_bytes,
        },
        files: entries,
    };
    validate_manifest(&manifest)?;
    let report = database::validate_snapshot(&snapshot, &manifest).await?;
    // 最后写清单作为备份完成标记；中途失败的目录可以保留检查，但不能被恢复入口接受。
    write_json(&target.join("manifest.json"), &manifest).await?;
    Ok(report)
}

/// 校验整个备份目录的文件集合、每个文件摘要、SQLite 结构和业务关联。
pub async fn verify(root: &Path) -> Result<BackupReport, String> {
    let manifest = verified_manifest(root).await?;
    database::validate_snapshot(&root.join("data/files.sqlite"), &manifest).await
}

async fn verified_manifest(root: &Path) -> Result<BackupManifest, String> {
    files::require_directory(root).await?;
    let manifest = read_manifest(root).await?;
    validate_manifest(&manifest)?;
    if manifest.schema_sql_sha256 != files::digest(SCHEMA_SQL.as_bytes()) {
        return Err("备份引用了不匹配的建表脚本版本".to_owned());
    }
    let mut expected: Vec<String> = manifest
        .files
        .iter()
        .map(|entry| entry.path.clone())
        .collect();
    expected.push("manifest.json".to_owned());
    expected.sort();
    // 实际文件集合必须与清单完全一致；漏文件或多出的文件都不能被静默接受。
    if collect_files(root, false).await? != expected {
        return Err("备份文件集合与清单不一致，含缺失或额外文件".to_owned());
    }
    for entry in &manifest.files {
        if hash_file(root, &entry.path).await? != *entry {
            return Err(format!("备份文件大小或摘要不匹配：{}", entry.path));
        }
    }
    Ok(manifest)
}

/// 先完整验包，再创建全新数据目录；失败目录保留 incomplete，不能启动服务。
pub async fn restore(root: &Path, destination: &Path) -> Result<RestoreReport, String> {
    // 在创建恢复目标前验完源包，损坏备份不会产出看似可启动的新数据目录。
    let manifest = verified_manifest(root).await?;
    let inventory = database::validate_snapshot(&root.join("data/files.sqlite"), &manifest).await?;
    let target = files::resolve_new_directory(destination).await?;
    let source = fs::canonicalize(root)
        .await
        .map_err(|_| "无法定位备份目录")?;
    if target.starts_with(&source) || source.starts_with(&target) {
        return Err("恢复目标必须与备份目录分离".to_owned());
    }
    let target = new_directory(&target).await?;
    fs::create_dir(target.join("data"))
        .await
        .map_err(|_| "无法创建恢复数据目录")?;
    // 恢复先写未完成标记；后续任何一步失败，正常启动入口都会拒绝这个目录。
    write_json(
        &target.join("data/restore.incomplete"),
        &serde_json::json!({"format_version": FORMAT_VERSION}),
    )
    .await?;
    fs::create_dir(target.join("objects"))
        .await
        .map_err(|_| "无法创建恢复对象目录")?;
    for entry in &manifest.files {
        // 复制时再次计算摘要，防止校验结束后源包被改动却继续恢复。
        let copied = copy_file(
            &root.join(&entry.path),
            &target.join(&entry.path),
            &entry.path,
        )
        .await?;
        if copied != *entry {
            return Err("恢复复制期间备份发生变化，目录保持未完成".to_owned());
        }
    }
    write_json(&target.join("restore-source-manifest.json"), &manifest).await?;
    write_json(&target.join("restore-settings.json"), &manifest.settings).await?;
    let store = FileStore::open(
        &target.join("data/files.sqlite"),
        &target.join("objects"),
        manifest.settings.max_upload_bytes,
        manifest.settings.max_storage_bytes,
    )
    .await?;
    // 路径规范化和启动恢复也要成功，才能生成报告并发布 ready 标记。
    let recovered = async {
        database::normalize_upload_paths(&target.join("data/files.sqlite")).await?;
        store.recover_deletion_claims().await?;
        store.recover_incomplete_state().await
    }
    .await;
    store.close().await;
    let recovery = recovered?;
    let report = RestoreReport {
        destination: target.clone(),
        inventory,
        recovery,
    };
    write_json(&target.join("restore-report.json"), &report).await?;
    fs::rename(
        target.join("data/restore.incomplete"),
        target.join("data/restore.ready"),
    )
    .await
    .map_err(|_| "无法发布恢复完成标记")?;
    Ok(report)
}

fn validate_manifest(manifest: &BackupManifest) -> Result<(), String> {
    if manifest.format_version != FORMAT_VERSION
        || manifest.settings.max_upload_bytes == 0
        || manifest.settings.max_storage_bytes == Some(0)
        || manifest.files.len() > files::MAX_FILES
        || !files::valid_digest(&manifest.schema_contract_sha256)
        || !files::valid_digest(&manifest.schema_sql_sha256)
    {
        return Err("不支持的备份格式、摘要或配置".to_owned());
    }
    let mut names = std::collections::HashSet::new();
    let mut databases = 0;
    for entry in &manifest.files {
        files::validate_relative(&entry.path)?;
        if !files::valid_digest(&entry.sha256) || !names.insert(entry.path.to_lowercase()) {
            return Err("备份清单含错误摘要或重复路径".to_owned());
        }
        if entry.path == "data/files.sqlite" {
            databases += 1;
        } else if !entry.path.starts_with("objects/") || entry.path == "objects/.service.lock" {
            return Err("备份清单含不允许的文件路径".to_owned());
        }
    }
    if databases != 1 {
        return Err("备份必须恰好包含一个数据库快照".to_owned());
    }
    Ok(())
}
