//! 授权、访问和删除审计的事务边界测试。
use std::{format, path::PathBuf};

use tokio::fs;
use uuid::Uuid;

use super::{DeletionProcessResult, FileStore};

#[tokio::test]
async fn grant_access_and_delete_audits_commit_with_their_business_changes() {
    let root = PathBuf::from("target/file-server-tests")
        .join(format!("access-audit-{}", Uuid::new_v4().simple()));
    let database = root.join("files.sqlite");
    let objects = root.join("objects");
    let store = FileStore::open_for_tests(&database, &objects, 1024, None)
        .await
        .unwrap();
    let (file_id, session_id) = store
        .create_upload(Some("owner_test"), None, "private.txt", None, Some(3), None)
        .await
        .unwrap();
    store.append_upload(&session_id, b"abc").await.unwrap();
    store.complete_upload(&session_id).await.unwrap();

    // 审计表拒写时，授权和业务数据一起回滚，不能返回一个无法追踪的有效令牌。
    let before_grants: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM access_grants WHERE file_id = ?")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
    reject_audit_action(&store, "file_grant_created").await;
    assert!(
        store
            .create_grant(&file_id, "read", None, 60, Some(2))
            .await
            .is_err()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM access_grants WHERE file_id = ?")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap(),
        before_grants
    );
    drop_audit_rejection(&store, "file_grant_created").await;

    let grant = store
        .create_grant(&file_id, "read", Some("viewer_test"), 60, Some(2))
        .await
        .unwrap();
    reject_audit_action(&store, "file_grant_revoked").await;
    assert!(store.revoke_grant(&file_id, &grant.grant_id).await.is_err());
    let revoked_at: Option<String> = sqlx::query_scalar(
        "SELECT revoked_at FROM access_grants WHERE grant_id = ? AND file_id = ?",
    )
    .bind(&grant.grant_id)
    .bind(&file_id)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert!(revoked_at.is_none(), "撤销审计失败时不能实际撤销授权");
    drop_audit_rejection(&store, "file_grant_revoked").await;

    reject_audit_action(&store, "file_access_authorized").await;
    assert!(store.authorize(&grant.token, "read").await.is_err());
    assert_eq!(grant_use_count(&store, &grant.grant_id).await, 0);
    drop_audit_rejection(&store, "file_access_authorized").await;

    let object_path = store
        .object_absolute_path(
            store
                .get_file(&file_id)
                .await
                .unwrap()
                .unwrap()
                .object_path
                .as_deref()
                .unwrap(),
        )
        .unwrap();
    fs::write(&object_path, b"xy").await.unwrap();
    assert!(
        store
            .authorize_and_open(&grant.token, "read")
            .await
            .is_err()
    );
    assert_eq!(grant_use_count(&store, &grant.grant_id).await, 0);
    fs::write(&object_path, b"abc").await.unwrap();

    let opened = store
        .authorize_and_open(&grant.token, "read")
        .await
        .unwrap();
    assert_eq!(opened.size_bytes, 3);
    assert_eq!(grant_use_count(&store, &grant.grant_id).await, 1);
    let access_details: String = sqlx::query_scalar(
        "SELECT details_text FROM file_audit_events WHERE file_id = ? AND action_code = 'file_access_authorized'",
    )
    .bind(&file_id)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    let token_digest = super::sha256_hex(grant.token.as_bytes());
    assert!(!access_details.contains(&grant.token));
    assert!(!access_details.contains(&token_digest));
    drop(opened);

    reject_audit_action(&store, "file_delete_requested").await;
    assert!(store.soft_delete(&file_id).await.is_err());
    let file_state: String = sqlx::query_scalar("SELECT file_state FROM files WHERE file_id = ?")
        .bind(&file_id)
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(file_state, "available", "删除审计失败时文件仍保持可用");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM deletion_jobs WHERE file_id = ?")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap(),
        0
    );
    drop_audit_rejection(&store, "file_delete_requested").await;

    store.soft_delete(&file_id).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM file_audit_events WHERE file_id = ? AND action_code = 'file_delete_requested'")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap(),
        1
    );

    // 磁盘删除领先数据库事务时，失败审计保持可恢复的 processing 状态；重启恢复再完成并审计。
    reject_audit_action(&store, "file_deleted").await;
    assert!(store.process_one_deletion_job().await.is_err());
    assert!(!object_path.exists());
    let state_after_failed_audit: String =
        sqlx::query_scalar("SELECT file_state FROM files WHERE file_id = ?")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(state_after_failed_audit, "deleting");
    drop_audit_rejection(&store, "file_deleted").await;
    store.recover_deletion_claims().await.unwrap();
    assert_eq!(
        store.process_one_deletion_job().await.unwrap(),
        DeletionProcessResult::Completed
    );
    let final_state: String = sqlx::query_scalar("SELECT file_state FROM files WHERE file_id = ?")
        .bind(&file_id)
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(final_state, "deleted");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM file_audit_events WHERE file_id = ? AND action_code = 'file_deleted'")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap(),
        1
    );

    store.close().await;
    fs::remove_dir_all(&root).await.unwrap();
}

async fn reject_audit_action(store: &FileStore, action: &str) {
    let trigger_name = format!("reject_file_audit_{action}");
    let statement = format!(
        "CREATE TRIGGER {trigger_name} BEFORE INSERT ON file_audit_events WHEN NEW.action_code = '{action}' BEGIN SELECT RAISE(ABORT, 'audit fixture failure'); END"
    );
    sqlx::raw_sql(&statement)
        .execute(&store.pool)
        .await
        .unwrap();
}

async fn drop_audit_rejection(store: &FileStore, action: &str) {
    let trigger_name = format!("reject_file_audit_{action}");
    let statement = format!("DROP TRIGGER {trigger_name}");
    sqlx::raw_sql(&statement)
        .execute(&store.pool)
        .await
        .unwrap();
}

async fn grant_use_count(store: &FileStore, grant_id: &str) -> i64 {
    sqlx::query_scalar("SELECT used_count FROM access_grants WHERE grant_id = ?")
        .bind(grant_id)
        .fetch_one(&store.pool)
        .await
        .unwrap()
}
