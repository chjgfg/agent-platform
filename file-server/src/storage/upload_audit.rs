//! 上传生命周期审计和恢复事务测试。
use std::{format, path::PathBuf};

use tokio::fs;
use uuid::Uuid;

use super::FileStore;

#[tokio::test]
async fn upload_start_completion_expiry_and_cancel_have_atomic_audits() {
    let root = PathBuf::from("target/file-server-tests")
        .join(format!("upload-audit-{}", Uuid::new_v4().simple()));
    let database = root.join("files.sqlite");
    let objects = root.join("objects");
    let store = FileStore::open_for_tests(&database, &objects, 1024, None)
        .await
        .unwrap();

    // 创建审计失败时文件和上传会话不能只提交一部分；临时对象残留会由扫描隔离。
    let digest = format!("sha256:{}", super::sha256_hex(b"abc"));
    reject_audit_action(&store, "file_upload_started").await;
    assert!(
        store
            .create_upload(
                Some("owner_start_failure"),
                Some("task_start_failure"),
                "private.txt",
                Some("text/plain"),
                Some(3),
                Some(&digest),
            )
            .await
            .is_err()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM files WHERE owner_id = 'owner_start_failure'",
        )
        .fetch_one(&store.pool)
        .await
        .unwrap(),
        0
    );
    drop_audit_rejection(&store, "file_upload_started").await;

    let (file_id, session_id) = store
        .create_upload(
            Some("owner_upload"),
            Some("task_upload"),
            "private.txt",
            Some("text/plain"),
            Some(3),
            Some(&digest),
        )
        .await
        .unwrap();
    let start_details: String = sqlx::query_scalar(
        "SELECT details_text FROM file_audit_events WHERE file_id = ? AND action_code = 'file_upload_started'",
    )
    .bind(&file_id)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert!(start_details.contains(&session_id));
    assert!(!start_details.contains(&digest), "审计详情不能保存文件摘要");
    store.append_upload(&session_id, b"abc").await.unwrap();

    // 内容已原子移动时若审计失败，数据库保持 uploading；重试应核验现有对象并只记一次完成事件。
    reject_audit_action(&store, "file_upload_completed").await;
    assert!(store.complete_upload(&session_id).await.is_err());
    let uploading_state: String =
        sqlx::query_scalar("SELECT file_state FROM files WHERE file_id = ?")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(uploading_state, "uploading");
    drop_audit_rejection(&store, "file_upload_completed").await;
    store.complete_upload(&session_id).await.unwrap();
    store.complete_upload(&session_id).await.unwrap();
    assert_eq!(
        event_count(&store, &file_id, "file_upload_completed").await,
        1,
        "重复完成返回原结果，不重复增加生命周期事件"
    );

    let (expired_file_id, expired_session_id) = store
        .create_upload(Some("owner_expired"), None, "expired.bin", None, None, None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE upload_sessions SET expires_at = '00000000000000000001' WHERE upload_session_id = ?",
    )
    .bind(&expired_session_id)
    .execute(&store.pool)
    .await
    .unwrap();
    reject_audit_action(&store, "file_upload_expired").await;
    assert!(store.recover_incomplete_state().await.is_err());
    let status_after_audit_failure: String =
        sqlx::query_scalar("SELECT status FROM upload_sessions WHERE upload_session_id = ?")
            .bind(&expired_session_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(
        status_after_audit_failure, "open",
        "过期审计失败时保留会话待恢复"
    );
    drop_audit_rejection(&store, "file_upload_expired").await;
    let first_recovery = store.recover_incomplete_state().await.unwrap();
    assert_eq!(first_recovery.expired_upload_sessions, 1);
    let second_recovery = store.recover_incomplete_state().await.unwrap();
    assert_eq!(second_recovery.expired_upload_sessions, 0);
    assert_eq!(
        event_count(&store, &expired_file_id, "file_upload_expired").await,
        1
    );

    let (cancelled_file_id, cancelled_session_id) = store
        .create_upload(
            Some("owner_cancelled"),
            None,
            "cancelled.bin",
            None,
            None,
            None,
        )
        .await
        .unwrap();
    store.soft_delete(&cancelled_file_id).await.unwrap();
    let cancelled_status: String =
        sqlx::query_scalar("SELECT status FROM upload_sessions WHERE upload_session_id = ?")
            .bind(&cancelled_session_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(cancelled_status, "cancelled");
    assert_eq!(
        event_count(&store, &cancelled_file_id, "file_upload_cancelled").await,
        1
    );

    store.close().await;
    fs::remove_dir_all(&root).await.unwrap();
}

async fn reject_audit_action(store: &FileStore, action: &str) {
    let trigger_name = format!("reject_upload_audit_{action}");
    let statement = format!(
        "CREATE TRIGGER {trigger_name} BEFORE INSERT ON file_audit_events WHEN NEW.action_code = '{action}' BEGIN SELECT RAISE(ABORT, 'audit fixture failure'); END"
    );
    sqlx::raw_sql(&statement)
        .execute(&store.pool)
        .await
        .unwrap();
}

async fn drop_audit_rejection(store: &FileStore, action: &str) {
    let trigger_name = format!("reject_upload_audit_{action}");
    let statement = format!("DROP TRIGGER {trigger_name}");
    sqlx::raw_sql(&statement)
        .execute(&store.pool)
        .await
        .unwrap();
}

async fn event_count(store: &FileStore, file_id: &str, action: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM file_audit_events WHERE file_id = ? AND action_code = ?",
    )
    .bind(file_id)
    .bind(action)
    .fetch_one(&store.pool)
    .await
    .unwrap()
}
