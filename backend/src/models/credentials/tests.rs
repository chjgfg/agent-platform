//! 隔离 MySQL 验收凭证读入与撤销的先后顺序，不发送模型或链上请求。
use super::lock_active_for_intent;
use crate::{database::Database, service::pool};
use std::{env, format, time::Duration};

#[test]
fn credential_version_must_match_the_version_selected_before_authorization() {
    // 轮换发生在凭证读取与发送授权之间时，旧版本请求必须停止在费用登记之前。
    assert!(super::require_same_version("version-2", "version-2").is_ok());
    let error = super::require_same_version("version-1", "version-2").unwrap_err();
    assert_eq!(error.code, "conflict");
}

async fn fixture() -> (Database, String) {
    // 每次创建唯一证据库，只迁移新库，不触碰开发库或删除历史证据。
    let raw = env::var("PLATFORM_TEST_MYSQL_URL").expect("显式本机测试连接");
    let mut url = reqwest::Url::parse(&raw).unwrap();
    assert_eq!(url.scheme(), "mysql");
    assert!(["localhost", "127.0.0.1", "[::1]"].contains(&url.host_str().unwrap_or_default()));
    let name = format!(
        "agent_platform_credentials_{}",
        uuid::Uuid::new_v4().simple()
    );
    let admin = sqlx::MySqlPool::connect(&raw).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    url.set_path(&name);
    let database = Database::from_url(url.as_str()).unwrap();
    database.migrate_platform_schema().await.unwrap();
    database.migrate_platform_schema().await.unwrap();
    sqlx::query("INSERT INTO model_channels (channel_id,name,provider_name,base_url,protocol_type,status,privacy_level,allow_private_data,health_status,created_at,updated_at,version_no) VALUES ('fixture-channel','fixture','fixture','https://127.0.0.1/v1','openai_chat','active','test',1,'unknown',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,'1')")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    sqlx::query("INSERT INTO model_credentials (credential_id,channel_id,secret_ref,key_version,status,valid_from,created_at) VALUES ('fixture-key','fixture-channel','env:UNUSED_FIXTURE','v1','active',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    (database, name)
}

#[tokio::test]
#[ignore = "显式本机 PLATFORM_TEST_MYSQL_URL；凭证撤销事务专项，不调用模型或链"]
async fn credential_intent_and_revocation_use_one_serialization_point() {
    let (database, name) = fixture().await;
    // 模拟调用在事务外先读到旧凭证；管理员随后先提交撤销。
    let stale_credential: String = sqlx::query_scalar("SELECT credential_id FROM model_credentials WHERE channel_id='fixture-channel' AND status='active'")
        .fetch_one(pool(&database).unwrap())
        .await
        .unwrap();
    crate::administration::revoke_credential(&database, &stale_credential, "fixture-admin")
        .await
        .unwrap();
    let mut denied = pool(&database).unwrap().begin().await.unwrap();
    let error = lock_active_for_intent(&mut denied, "fixture-channel", &stale_credential)
        .await
        .unwrap_err();
    assert_eq!(error.code, "conflict", "撤销先提交时不能登记费用或调用");
    denied.rollback().await.unwrap();

    // 新版本授权先拿共享锁；并发撤销必须等该意图事务提交后才能完成。
    sqlx::query("INSERT INTO model_credentials (credential_id,channel_id,secret_ref,key_version,status,valid_from,created_at) VALUES ('fixture-key-v2','fixture-channel','env:UNUSED_FIXTURE','v2','active',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    let mut probe = pool(&database).unwrap().begin().await.unwrap();
    super::authorize_probe(
        &mut probe,
        "fixture-channel",
        "fixture-key-v2",
        "fixture-admin",
    )
    .await
    .unwrap();
    probe.commit().await.unwrap();
    let probe_audits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action_code='model_channel_health_probe_authorized' AND resource_id='fixture-key-v2'")
        .fetch_one(pool(&database).unwrap())
        .await
        .unwrap();
    assert_eq!(probe_audits, 1, "探测发出前必须留下凭证授权记录");
    let mut authorized = pool(&database).unwrap().begin().await.unwrap();
    assert_eq!(
        lock_active_for_intent(&mut authorized, "fixture-channel", "fixture-key-v2")
            .await
            .unwrap(),
        "v2"
    );
    let revoke_database = database.clone();
    let (started, started_rx) = tokio::sync::oneshot::channel();
    let mut revocation = tokio::spawn(async move {
        let _ = started.send(());
        crate::administration::revoke_credential(
            &revoke_database,
            "fixture-key-v2",
            "fixture-admin",
        )
        .await
    });
    started_rx.await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut revocation)
            .await
            .is_err(),
        "已授权的调用事务持有共享锁时，撤销不能越过它提交"
    );
    authorized.commit().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), &mut revocation)
        .await
        .expect("调用意图提交后撤销应继续")
        .unwrap()
        .unwrap();

    // 重复 DELETE 保持成功，但只对两次真实状态变化各留一条审计。
    crate::administration::revoke_credential(&database, "fixture-key-v2", "fixture-admin")
        .await
        .unwrap();
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action_code='model_credential_revoked'",
    )
    .fetch_one(pool(&database).unwrap())
    .await
    .unwrap();
    assert_eq!(audit_count, 2);

    // 审计写入失败时撤销状态也必须回滚，避免出现无操作者记录的凭证变更。
    sqlx::query("INSERT INTO model_credentials (credential_id,channel_id,secret_ref,key_version,status,valid_from,created_at) VALUES ('fixture-key-v3','fixture-channel','env:UNUSED_FIXTURE','v3','active',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE TRIGGER credential_revoke_audit_failure BEFORE INSERT ON audit_events FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='credential fixture only'")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    assert!(
        crate::administration::revoke_credential(&database, "fixture-key-v3", "fixture-admin")
            .await
            .is_err()
    );
    let unchanged: String = sqlx::query_scalar(
        "SELECT status FROM model_credentials WHERE credential_id='fixture-key-v3'",
    )
    .fetch_one(pool(&database).unwrap())
    .await
    .unwrap();
    assert_eq!(unchanged, "active", "审计故障不能留下已撤销状态");
    sqlx::raw_sql("DROP TRIGGER credential_revoke_audit_failure")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    println!(
        "Credential gate: stale selection rejected after revoke; intent-first lock serialized revoke; repeated revoke audited once; database={name}"
    );
}
