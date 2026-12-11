//! 备份目录和大文件读写：路径按可移植相对路径校验，内容始终分块处理。
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    format, matches,
    path::{Component, Path, PathBuf},
    vec,
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};

use super::BackupManifest;

pub(super) const MAX_FILES: usize = 100_000;
const MAX_MANIFEST_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

pub(super) fn valid_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// 同时拒绝 Windows 驱动器/反斜杠、父目录与空段，不能依赖当前操作系统怎样解释路径。
pub(super) fn validate_relative(text: &str) -> Result<(), String> {
    if text.is_empty()
        || text.contains(['\\', ':'])
        || text.chars().any(char::is_control)
        || text
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == ".." || s.ends_with(['.', ' ']))
        || Path::new(text)
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("备份路径必须是安全的相对路径".to_owned());
    }
    for segment in text.split('/') {
        let base = segment
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if matches!(
            base.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        ) {
            return Err("备份路径包含当前系统保留设备名".to_owned());
        }
    }
    Ok(())
}

fn is_link(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Windows junction 等 reparse point 同样不能被当成普通目录跟随。
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub(super) async fn require_plain_file(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .await
        .map_err(|_| "文件不存在或无法读取")?;
    if is_link(&metadata) || !metadata.is_file() {
        return Err("不允许链接或非普通文件".to_owned());
    }
    Ok(())
}

pub(super) async fn require_directory(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .await
        .map_err(|_| "目录不存在或无法读取")?;
    if is_link(&metadata) || !metadata.is_dir() {
        return Err("不允许链接或非普通目录".to_owned());
    }
    Ok(())
}

/// 要求输出父目录已存在，先规范化父目录，才能可靠判断是否落入源数据目录。
pub(super) async fn resolve_new_directory(path: &Path) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()
            .map_err(|_| "无法读取当前目录")?
            .join(path)
    };
    let name = absolute
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("输出目录名无效")?;
    validate_relative(name)?;
    let parent = fs::canonicalize(absolute.parent().ok_or("输出目录必须有父目录")?)
        .await
        .map_err(|_| "输出父目录必须已经存在")?;
    let target = parent.join(name);
    if fs::symlink_metadata(&target).await.is_ok() {
        return Err("输出目录已存在，拒绝覆盖".to_owned());
    }
    Ok(target)
}

pub(super) async fn new_directory(path: &Path) -> Result<PathBuf, String> {
    fs::create_dir(path)
        .await
        .map_err(|_| "无法创建全新的输出目录，拒绝覆盖现有内容")?;
    Ok(path.to_owned())
}

/// 逐级扫描，任何链接/特殊文件都拒绝；不跳过无法理解的数据。
pub(super) async fn collect_files(
    root: &Path,
    skip_service_lock: bool,
) -> Result<Vec<String>, String> {
    require_directory(root).await?;
    let mut pending = vec![root.to_owned()];
    let mut files = Vec::new();
    let mut names = HashSet::new();
    let mut visited = 0;
    while let Some(directory) = pending.pop() {
        let mut entries = fs::read_dir(&directory)
            .await
            .map_err(|_| "无法遍历备份目录")?;
        while let Some(entry) = entries.next_entry().await.map_err(|_| "无法读取目录项")? {
            visited += 1;
            if visited > MAX_FILES * 4 {
                return Err("备份目录项数量超过限制".to_owned());
            }
            let path = entry.path();
            let name = path
                .strip_prefix(root)
                .map_err(|_| "文件路径越界")?
                .to_str()
                .ok_or("文件路径必须是有效 Unicode")?
                .replace('\\', "/");
            validate_relative(&name)?;
            let metadata = fs::symlink_metadata(&path)
                .await
                .map_err(|_| "无法读取文件属性")?;
            if is_link(&metadata) {
                return Err("备份目录含链接或 reparse point".to_owned());
            }
            if skip_service_lock && name == ".service.lock" {
                continue;
            }
            if !names.insert(name.to_lowercase()) {
                return Err("备份目录含大小写冲突路径".to_owned());
            }
            if metadata.is_dir() {
                pending.push(path);
            } else if metadata.is_file() {
                files.push(name);
            } else {
                return Err("备份目录含非普通文件".to_owned());
            }
            if files.len() > MAX_FILES + 1 {
                return Err("备份文件数量超过限制".to_owned());
            }
        }
    }
    files.sort();
    Ok(files)
}

pub(super) async fn hash_file(root: &Path, relative: &str) -> Result<FileEntry, String> {
    validate_relative(relative)?;
    let path = root.join(relative);
    require_plain_file(&path).await?;
    let mut file = fs::File::open(path)
        .await
        .map_err(|_| "无法打开待校验文件")?;
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .await
            .map_err(|_| "读取校验文件失败")?;
        if count == 0 {
            break;
        }
        size = size.checked_add(count as u64).ok_or("文件长度溢出")?;
        hasher.update(&buffer[..count]);
    }
    Ok(FileEntry {
        path: relative.to_owned(),
        size_bytes: size,
        sha256: format!("{:x}", hasher.finalize()),
    })
}

/// create_new 防止覆盖；每次最多读取 64 KiB，复制结束后同步再返回摘要。
pub(super) async fn copy_file(
    source: &Path,
    destination: &Path,
    relative: &str,
) -> Result<FileEntry, String> {
    validate_relative(relative)?;
    require_plain_file(source).await?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .await
            .map_err(|_| "无法创建目标文件目录")?;
    }
    let mut input = fs::File::open(source).await.map_err(|_| "无法打开源文件")?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .await
        .map_err(|_| "目标文件已存在或无法创建")?;
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = input
            .read(&mut buffer)
            .await
            .map_err(|_| "读取源文件失败")?;
        if count == 0 {
            break;
        }
        output
            .write_all(&buffer[..count])
            .await
            .map_err(|_| "写入目标文件失败")?;
        size = size.checked_add(count as u64).ok_or("文件长度溢出")?;
        hasher.update(&buffer[..count]);
    }
    output.sync_all().await.map_err(|_| "无法持久化目标文件")?;
    Ok(FileEntry {
        path: relative.to_owned(),
        size_bytes: size,
        sha256: format!("{:x}", hasher.finalize()),
    })
}

pub(super) async fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|_| "无法编码备份 JSON")?;
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .await
        .map_err(|_| "JSON 文件已存在或无法创建")?;
    output
        .write_all(&bytes)
        .await
        .map_err(|_| "写入备份 JSON 失败")?;
    output
        .sync_all()
        .await
        .map_err(|_| "持久化备份 JSON 失败")?;
    Ok(())
}

pub(super) async fn read_manifest(root: &Path) -> Result<BackupManifest, String> {
    read_json(&root.join("manifest.json")).await
}

pub(super) async fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    require_plain_file(path).await?;
    let mut file = fs::File::open(path)
        .await
        .map_err(|_| "无法读取备份 JSON")?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| "读取备份 JSON 失败")?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("备份 JSON 超过 32 MiB 限制".to_owned());
    }
    serde_json::from_slice(&bytes).map_err(|_| "备份 JSON 格式无效或字段不受支持".to_owned())
}
