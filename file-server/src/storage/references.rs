use super::*;

#[derive(Debug, serde::Deserialize)]
pub struct ReferenceRequest {
    pub source_type: String,
    pub source_id: String,
    pub reference_type: String,
}

#[derive(Debug, serde::Deserialize)]
pub struct ReconcileReferencesRequest {
    pub source_type: String,
    pub source_id: String,
    pub reason: String,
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
            // 对已经处于 active 的幂等重放不重复写事件；released 重新启用才是新状态变化。
            let status: String =
                sqlx::query_scalar("SELECT status FROM file_references WHERE reference_id = ?")
                    .bind(&reference_id)
                    .fetch_one(&mut *transaction)
                    .await
                    .map_err(|_| failed())?;
            if status != "active" {
                sqlx::query("UPDATE file_references SET status = 'active', released_at = NULL WHERE reference_id = ?")
                    .bind(&reference_id).execute(&mut *transaction).await.map_err(|_| failed())?;
                super::audit::write_event(
                    &mut transaction,
                    file_id,
                    "file_reference_retained",
                    "success",
                    &serde_json::json!({"reference_id":reference_id,"source_type":request.source_type,"source_id":request.source_id,"reference_type":request.reference_type}),
                )
                .await?;
            }
        } else {
            sqlx::query("INSERT INTO file_references (reference_id, file_id, source_type, source_id, reference_type, status, created_at) VALUES (?, ?, ?, ?, ?, 'active', ?)")
                .bind(&reference_id).bind(file_id).bind(&request.source_type).bind(&request.source_id)
                .bind(&request.reference_type).bind(now_string()).execute(&mut *transaction).await.map_err(|_| failed())?;
            super::audit::write_event(
                &mut transaction,
                file_id,
                "file_reference_retained",
                "success",
                &serde_json::json!({"reference_id":reference_id,"source_type":request.source_type,"source_id":request.source_id,"reference_type":request.reference_type}),
            )
            .await?;
        }
        transaction.commit().await.map_err(|_| failed())?;
        Ok(reference_id)
    }

    /// 按来源对象批量释放残留引用；重复对账只返回零，不重复写审计。
    pub async fn reconcile_source_references(
        &self,
        request: &ReconcileReferencesRequest,
    ) -> Result<u64, String> {
        if !["task", "execution", "audit"].contains(&request.source_type.as_str())
            || request.source_id.trim().is_empty()
            || request.source_id.len() > 128
            || request.reason.trim().is_empty()
            || request.reason.len() > 64
            || !request
                .reason
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err("引用对账来源或原因无效".to_owned());
        }
        let _guard = self.upload_lock.lock().await;
        let mut transaction = self.pool.begin().await.map_err(|_| failed())?;
        let rows = sqlx::query(
            "SELECT reference_id, file_id, reference_type FROM file_references WHERE source_type = ? AND source_id = ? AND status = 'active' ORDER BY reference_id",
        )
        .bind(&request.source_type)
        .bind(&request.source_id)
        .fetch_all(&mut *transaction)
        .await
        .map_err(|_| failed())?;
        let mut released = 0_u64;
        for row in rows {
            let reference_id: String = row.try_get("reference_id").map_err(|_| failed())?;
            let file_id: String = row.try_get("file_id").map_err(|_| failed())?;
            let reference_type: String = row.try_get("reference_type").map_err(|_| failed())?;
            let changed = sqlx::query(
                "UPDATE file_references SET status = 'released', released_at = ? WHERE reference_id = ? AND status = 'active'",
            )
            .bind(now_string())
            .bind(&reference_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| failed())?;
            if changed.rows_affected() == 1 {
                // 对账事件记录来源和原因，便于确认为什么释放而不是把它当成普通用户删除。
                super::audit::write_event(
                    &mut transaction,
                    &file_id,
                    "file_reference_reconciled",
                    "success",
                    &serde_json::json!({
                        "reference_id":reference_id,
                        "source_type":request.source_type,
                        "source_id":request.source_id,
                        "reference_type":reference_type,
                        "reason":request.reason
                    }),
                )
                .await?;
                released += 1;
            }
        }
        transaction.commit().await.map_err(|_| failed())?;
        Ok(released)
    }

    /// 释放引用不删除文件。删除仍需单独请求，并再次检查其他引用和保留期。
    pub async fn release_reference(&self, file_id: &str, reference_id: &str) -> Result<(), String> {
        let _guard = self.upload_lock.lock().await;
        let mut transaction = self.pool.begin().await.map_err(|_| failed())?;
        let source = sqlx::query("SELECT source_type, source_id, reference_type, status FROM file_references WHERE reference_id = ? AND file_id = ?")
            .bind(reference_id)
            .bind(file_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| failed())?
            .ok_or_else(|| "文件引用不存在".to_owned())?;
        let status: String = source.try_get("status").map_err(|_| failed())?;
        if status == "active" {
            sqlx::query("UPDATE file_references SET status = 'released', released_at = ? WHERE reference_id = ? AND file_id = ? AND status = 'active'")
                .bind(now_string()).bind(reference_id).bind(file_id).execute(&mut *transaction).await.map_err(|_| failed())?;
            // 释放记录和审计必须原子提交；审计失败会让引用继续保护文件。
            super::audit::write_event(
                &mut transaction,
                file_id,
                "file_reference_released",
                "success",
                &serde_json::json!({
                    "reference_id":reference_id,
                    "source_type":source.try_get::<String,_>("source_type").map_err(|_| failed())?,
                    "source_id":source.try_get::<String,_>("source_id").map_err(|_| failed())?,
                    "reference_type":source.try_get::<String,_>("reference_type").map_err(|_| failed())?
                }),
            )
            .await?;
        }
        // 重复释放成功返回但不刷新时间，也不重复记一条状态变化审计。
        transaction.commit().await.map_err(|_| failed())?;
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

#[cfg(test)]
mod tests {
    use std::{format, path::PathBuf};

    use tokio::fs;
    use uuid::Uuid;

    use super::{FileStore, ReferenceRequest};

    #[tokio::test]
    async fn reference_changes_are_audited_atomically_and_retries_do_not_duplicate_events() {
        let root = PathBuf::from("target/file-server-tests")
            .join(format!("reference-audit-{}", Uuid::new_v4().simple()));
        let database = root.join("files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .unwrap();
        let (file_id, session) = store
            .create_upload(Some("user_test"), None, "evidence.txt", None, Some(3), None)
            .await
            .unwrap();
        store.append_upload(&session, b"abc").await.unwrap();
        store.complete_upload(&session).await.unwrap();
        let request = ReferenceRequest {
            source_type: "execution".to_owned(),
            source_id: "execution_test".to_owned(),
            reference_type: "delivery".to_owned(),
        };

        let reference_id = store.retain_reference(&file_id, &request).await.unwrap();
        // 幂等保留同一条 active 引用不应制造新的状态变化或审计噪声。
        assert_eq!(
            store.retain_reference(&file_id, &request).await.unwrap(),
            reference_id
        );
        let retained_events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM file_audit_events WHERE file_id = ? AND action_code = 'file_reference_retained'")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(retained_events, 1);

        sqlx::raw_sql("CREATE TRIGGER reject_reference_audit BEFORE INSERT ON file_audit_events BEGIN SELECT RAISE(ABORT, 'audit fixture failure'); END")
            .execute(&store.pool)
            .await
            .unwrap();
        assert!(
            store
                .release_reference(&file_id, &reference_id)
                .await
                .is_err()
        );
        let status: String =
            sqlx::query_scalar("SELECT status FROM file_references WHERE reference_id = ?")
                .bind(&reference_id)
                .fetch_one(&store.pool)
                .await
                .unwrap();
        assert_eq!(status, "active", "审计写入失败时引用仍必须保护文件");
        sqlx::raw_sql("DROP TRIGGER reject_reference_audit")
            .execute(&store.pool)
            .await
            .unwrap();

        store
            .release_reference(&file_id, &reference_id)
            .await
            .unwrap();
        store
            .release_reference(&file_id, &reference_id)
            .await
            .unwrap();
        let released_events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM file_audit_events WHERE file_id = ? AND action_code = 'file_reference_released'")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(released_events, 1, "重复释放不重复审计");
        let details: String = sqlx::query_scalar("SELECT details_text FROM file_audit_events WHERE action_code = 'file_reference_released' AND file_id = ?")
            .bind(&file_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert!(details.contains(&reference_id));
        assert!(!details.contains("token"));

        let (second_file_id, second_session) = store
            .create_upload(Some("user_test"), None, "second.txt", None, Some(3), None)
            .await
            .unwrap();
        store.append_upload(&second_session, b"xyz").await.unwrap();
        store.complete_upload(&second_session).await.unwrap();
        let second_reference = store
            .retain_reference(
                &second_file_id,
                &ReferenceRequest {
                    source_type: "task".to_owned(),
                    source_id: "old-version".to_owned(),
                    reference_type: "agreement_input".to_owned(),
                },
            )
            .await
            .unwrap();
        let third_reference = store
            .retain_reference(
                &second_file_id,
                &ReferenceRequest {
                    source_type: "task".to_owned(),
                    source_id: "old-version".to_owned(),
                    reference_type: "review_input".to_owned(),
                },
            )
            .await
            .unwrap();
        // 第二条审计故意失败，用来证明第一条引用和审计也会随整批事务一起回滚。
        sqlx::raw_sql("CREATE TRIGGER reject_second_reconcile_audit BEFORE INSERT ON file_audit_events WHEN NEW.action_code = 'file_reference_reconciled' AND (SELECT COUNT(*) FROM file_audit_events WHERE file_id = NEW.file_id AND action_code = NEW.action_code) >= 1 BEGIN SELECT RAISE(ABORT, 'second audit fixture failure'); END")
            .execute(&store.pool)
            .await
            .unwrap();
        assert!(
            store
                .reconcile_source_references(&super::ReconcileReferencesRequest {
                    source_type: "task".to_owned(),
                    source_id: "old-version".to_owned(),
                    reason: "version_superseded".to_owned(),
                })
                .await
                .is_err()
        );
        for reference_id in [&second_reference, &third_reference] {
            let status: String =
                sqlx::query_scalar("SELECT status FROM file_references WHERE reference_id = ?")
                    .bind(reference_id)
                    .fetch_one(&store.pool)
                    .await
                    .unwrap();
            assert_eq!(status, "active", "批量审计失败后所有引用都必须回滚");
        }
        assert_eq!(
            event_count(&store, &second_file_id, "file_reference_reconciled").await,
            0,
            "整批回滚后不能留下部分对账审计"
        );
        sqlx::raw_sql("DROP TRIGGER reject_second_reconcile_audit")
            .execute(&store.pool)
            .await
            .unwrap();

        let released = store
            .reconcile_source_references(&super::ReconcileReferencesRequest {
                source_type: "task".to_owned(),
                source_id: "old-version".to_owned(),
                reason: "version_superseded".to_owned(),
            })
            .await
            .unwrap();
        assert_eq!(released, 2);
        assert_eq!(
            store
                .reconcile_source_references(&super::ReconcileReferencesRequest {
                    source_type: "task".to_owned(),
                    source_id: "old-version".to_owned(),
                    reason: "version_superseded".to_owned(),
                })
                .await
                .unwrap(),
            0,
            "重复对账不得重复释放或审计"
        );
        let reconciled_status: String =
            sqlx::query_scalar("SELECT status FROM file_references WHERE reference_id = ?")
                .bind(&second_reference)
                .fetch_one(&store.pool)
                .await
                .unwrap();
        assert_eq!(reconciled_status, "released");
        assert_eq!(
            event_count(&store, &second_file_id, "file_reference_reconciled").await,
            2
        );

        store.close().await;
        fs::remove_dir_all(&root).await.unwrap();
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
}
