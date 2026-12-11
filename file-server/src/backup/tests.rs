//! 使用隔离 SQLite 和对象目录跑真实备份/恢复往返，不访问用户已有服务数据。
use sha2::{Digest, Sha256};
use std::{format, path::PathBuf};
use tokio::fs;

use super::{create, restore, verify};
use crate::{config::Config, instance::InstanceGuard, storage::FileStore};

fn test_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../target/backup-tests")
        .join(uuid::Uuid::new_v4().to_string())
}

fn config(root: &std::path::Path) -> Config {
    Config {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        database_path: root.join("data/files.sqlite"),
        objects_root: root.join("objects"),
        web_root: root.join("web/dist"),
        max_upload_bytes: 1024 * 1024,
        max_storage_bytes: Some(2 * 1024 * 1024),
        // 故意使用测试哨兵，备份只允许序列化白名单运维设置。
        admin_token: Some("TEST_ONLY_SECRET_NEVER_EXPORT".to_owned()),
    }
}

#[tokio::test]
async fn backup_verify_restore_round_trip_keeps_files_grants_and_partial_uploads() {
    let base = test_root();
    fs::create_dir_all(&base).await.unwrap();
    let source = base.join("source");
    let cfg = config(&source);
    let store = FileStore::open(
        &cfg.database_path,
        &cfg.objects_root,
        cfg.max_upload_bytes,
        cfg.max_storage_bytes,
    )
    .await
    .unwrap();
    // 同时准备完整文件和未完成上传；恢复后既要能读取原文件，也要从原偏移继续写。
    let content = b"A database record and its file object must travel together.";
    let (file_id, session_id) = store
        .create_upload(
            Some("user_backup_test"),
            Some("task_backup_test"),
            "业务资料.txt",
            Some("text/plain"),
            Some(content.len() as u64),
            None,
        )
        .await
        .unwrap();
    store
        .append_upload_at(&session_id, 0, content)
        .await
        .unwrap();
    // 完成扫描函数体较大，盒装其 Future，避免把整个文件服务调用链压在 Windows 测试栈上。
    let uploaded = Box::pin(store.complete_file(&file_id)).await.unwrap();
    let grant = store
        .create_grant(&file_id, "read", Some("agent_backup_test"), 3600, Some(3))
        .await
        .unwrap();
    let (partial_file_id, partial_session) = store
        .create_upload(
            Some("user_backup_test"),
            Some("task_backup_test"),
            "仍在上传.txt",
            Some("text/plain"),
            Some(9),
            None,
        )
        .await
        .unwrap();
    store
        .append_upload_at(&partial_session, 0, b"saved")
        .await
        .unwrap();
    store.close().await;

    let backup_dir = base.join("backup-one");
    let report = create(&cfg, &backup_dir).await.unwrap();
    assert_eq!(report.available_files, 1);
    assert_eq!(report.open_uploads, 1);
    assert_eq!(report.object_bytes, (content.len() + 5) as u64);
    assert_eq!(verify(&backup_dir).await.unwrap().available_files, 1);
    // 备份清单只能携带白名单设置，测试哨兵不能随 Config 被导出。
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(backup_dir.join("manifest.json")).await.unwrap()).unwrap();
    let serialized = serde_json::to_string(&manifest).unwrap();
    assert!(!serialized.contains("TEST_ONLY_SECRET_NEVER_EXPORT"));
    assert!(backup_dir.join("data/files.sqlite").exists());
    assert!(backup_dir.join("objects/.tmp").exists());
    assert!(!backup_dir.join("data/files.sqlite-wal").exists());

    // 停服备份后源目录仍由本进程的配置指向；模拟一台新机器恢复到另一个空目录。
    let restored_dir = base.join("restored");
    let restored = restore(&backup_dir, &restored_dir).await.unwrap();
    assert_eq!(restored.inventory.available_files, 1);
    assert_eq!(restored.recovery.quarantined_objects, 0);
    let restored_settings: super::BackupSettings = serde_json::from_slice(
        &fs::read(restored_dir.join("restore-settings.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    let restored_store = FileStore::open(
        &restored_dir.join("data/files.sqlite"),
        &restored_dir.join("objects"),
        restored_settings.max_upload_bytes,
        restored_settings.max_storage_bytes,
    )
    .await
    .unwrap();
    let restored_file = restored_store.get_file(&file_id).await.unwrap().unwrap();
    assert_eq!(
        restored_file.sha256.as_deref(),
        Some(uploaded.sha256.as_str())
    );
    let object_path = restored_store
        .object_absolute_path(restored_file.object_path.as_deref().unwrap())
        .unwrap();
    assert_eq!(fs::read(object_path).await.unwrap(), content);
    let authorized = restored_store
        .authorize(&grant.token, "read")
        .await
        .unwrap();
    assert_eq!(authorized.record.file_id, file_id);
    assert_eq!(
        restored_store
            .upload_progress(&partial_file_id)
            .await
            .unwrap()
            .offset_bytes,
        5
    );
    // 在新机器恢复的相对路径必须可继续追加并完成。
    restored_store
        .append_upload_at(&partial_session, 5, b"data")
        .await
        .unwrap();
    assert_eq!(
        restored_store
            .complete_file(&partial_file_id)
            .await
            .unwrap()
            .record
            .size_bytes,
        9
    );
    restored_store.close().await;

    // 备份对意外孤儿不删除：清单报告它，恢复服务在隔离表记录它。
    let mut extra = fs::File::create(
        backup_dir.join("objects/.tmp/upload_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.part"),
    )
    .await
    .unwrap();
    use tokio::io::AsyncWriteExt;
    extra.write_all(b"leftover").await.unwrap();
    extra.sync_all().await.unwrap();
    let manifest_path = backup_dir.join("manifest.json");
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).await.unwrap()).unwrap();
    let digest = format!("{:x}", Sha256::digest(b"leftover"));
    document["files"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "path": "objects/.tmp/upload_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.part",
            "size_bytes": 8, "sha256": digest
        }));
    let mut manifest_file = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&manifest_path)
        .await
        .unwrap();
    manifest_file
        .write_all(&serde_json::to_vec_pretty(&document).unwrap())
        .await
        .unwrap();
    manifest_file.sync_all().await.unwrap();
    assert!(
        verify(&backup_dir)
            .await
            .unwrap()
            .orphan_objects
            .iter()
            .any(|path| path.contains("aaaaaaaa"))
    );
    let second_restore = restore(&backup_dir, &base.join("restored-with-orphan"))
        .await
        .unwrap();
    assert_eq!(second_restore.recovery.quarantined_objects, 1);
}

#[tokio::test]
async fn live_service_lock_blocks_backup_and_existing_destinations_are_never_overwritten() {
    let base = test_root();
    fs::create_dir_all(&base).await.unwrap();
    let source = base.join("source");
    let cfg = config(&source);
    let store = FileStore::open(
        &cfg.database_path,
        &cfg.objects_root,
        cfg.max_upload_bytes,
        cfg.max_storage_bytes,
    )
    .await
    .unwrap();
    store.close().await;
    // 运行锁存在时不能生成备份目录；已有目标中的原文件也必须保留原内容。
    let live = InstanceGuard::acquire(&cfg.database_path, &cfg.objects_root).unwrap();
    let blocked_target = base.join("must-not-exist");
    assert!(create(&cfg, &blocked_target).await.is_err());
    assert!(!blocked_target.exists());
    drop(live);
    let target = base.join("existing");
    fs::create_dir(&target).await.unwrap();
    fs::write(target.join("keep.txt"), b"do not overwrite")
        .await
        .unwrap();
    assert!(create(&cfg, &target).await.is_err());
    assert_eq!(
        fs::read(target.join("keep.txt")).await.unwrap(),
        b"do not overwrite"
    );
    assert!(restore(&base.join("not-a-backup"), &target).await.is_err());
}

#[tokio::test]
async fn altered_backup_bytes_are_rejected_before_restore_creates_a_destination() {
    let base = test_root();
    fs::create_dir_all(&base).await.unwrap();
    let source = base.join("source");
    let cfg = config(&source);
    let store = FileStore::open(
        &cfg.database_path,
        &cfg.objects_root,
        cfg.max_upload_bytes,
        cfg.max_storage_bytes,
    )
    .await
    .unwrap();
    let bytes = b"tamper check";
    let (file_id, session) = store
        .create_upload(
            None,
            None,
            "check.txt",
            None,
            Some(bytes.len() as u64),
            None,
        )
        .await
        .unwrap();
    store.append_upload_at(&session, 0, bytes).await.unwrap();
    store.complete_file(&file_id).await.unwrap();
    let metadata = store.get_file(&file_id).await.unwrap().unwrap();
    let object = store
        .object_absolute_path(metadata.object_path.as_deref().unwrap())
        .unwrap();
    store.close().await;
    let backup = base.join("backup");
    create(&cfg, &backup).await.unwrap();
    // 篡改备份对象后校验和恢复都必须拒绝，且拒绝发生在创建恢复目标之前。
    let mut corrupted = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(backup.join("objects").join(metadata.object_path.unwrap()))
        .await
        .unwrap();
    use tokio::io::AsyncWriteExt;
    corrupted.write_all(b"changed bytes").await.unwrap();
    corrupted.sync_all().await.unwrap();
    assert!(verify(&backup).await.is_err());
    let destination = base.join("must-not-restore");
    assert!(restore(&backup, &destination).await.is_err());
    assert!(!destination.exists());
    assert!(fs::metadata(object).await.is_ok());
}
