//! 独立事务反例：不同任务和 Agent 共用额度，旧快照也必须看到最新登记。
use super::*;
use std::{env, format, println, sync::Arc, time::Duration};
use tokio::sync::Barrier;

async fn fixture() -> (Database, String) {
    // 只连接本机并创建唯一证据库，绝不迁移或清空开发库。
    let raw = env::var("PLATFORM_TEST_MYSQL_URL").expect("显式本机测试连接");
    let mut url = reqwest::Url::parse(&raw).unwrap();
    assert_eq!(url.scheme(), "mysql");
    assert!(["localhost", "127.0.0.1", "[::1]"].contains(&url.host_str().unwrap_or_default()));
    let name = format!("agent_platform_limits_{}", uuid::Uuid::new_v4().simple());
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
    sqlx::query("INSERT INTO model_channels (channel_id,name,provider_name,base_url,protocol_type,status,privacy_level,allow_private_data,health_status,created_at,updated_at,version_no) VALUES ('fixture','fixture','fixture','https://127.0.0.1/v1','openai_chat','active','test',1,'unknown',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,'1')")
        .execute(pool(&database).unwrap()).await.unwrap();
    (database, name)
}
async fn insert(tx: &mut Transaction<'_, MySql>, name: &str) {
    // 没有网络请求：用不同身份、任务的账本意图检查同一生产限流事务门。
    sqlx::query("INSERT INTO model_calls (call_id,selection_id,task_id,agent_id,channel_id,model_name,request_id,status,usage_status,created_at) VALUES (?, 'fixture', ?, ?, 'fixture','fixture',?,'pending','unknown',CURRENT_TIMESTAMP)")
        .bind(name).bind(name).bind(name).bind(name).execute(&mut **tx).await.unwrap();
}
async fn configure(database: &Database, concurrency: i32, rate: i32, key: &str) {
    // 测试也先读版本再保存，不能跳过生产代码的旧表单保护。
    let revision = get(database, "fixture").await.unwrap().revision;
    save(
        database,
        "fixture",
        "admin",
        key,
        SaveLimitsRequest {
            max_in_flight: concurrency,
            requests_per_minute: rate,
            expected_revision: revision,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "显式本机 PLATFORM_TEST_MYSQL_URL；只验限流事务，不调用模型或链"]
async fn channel_gate_serializes_competitors_and_ignores_old_snapshot() {
    let (database, name) = fixture().await;
    configure(&database, 1, 10, "one-slot").await;
    let barrier = Arc::new(Barrier::new(2));
    // 两个事务先同时拿到渠道共享锁，再竞争唯一限流行，模拟不同 Agent 同时调用。
    let attempt = |label: &'static str| {
        let database = database.clone();
        let barrier = barrier.clone();
        async move {
            let mut tx = pool(&database).unwrap().begin().await.unwrap();
            lock_channel(&mut tx, "fixture").await.unwrap();
            barrier.wait().await;
            match require_capacity(&mut tx, "fixture").await {
                Ok(()) => {
                    // 检查通过与登记意图必须同事务；只检查不写入不能证明并发额度生效。
                    insert(&mut tx, label).await;
                    tx.commit().await.unwrap();
                }
                Err(error) => {
                    assert_eq!(error.code, "rate_limited");
                    tx.rollback().await.unwrap();
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(attempt("agent-task-a"), attempt("agent-task-b"));
    })
    .await
    .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_calls")
        .fetch_one(pool(&database).unwrap())
        .await
        .unwrap();
    assert_eq!(count, 1, "不同任务/Agent 的并发登记只能成功一次");
    // 先结束第一笔调用，再检查另一个事务的旧快照会不会漏掉新的 pending。
    sqlx::query("UPDATE model_calls SET status='completed', finished_at=CURRENT_TIMESTAMP")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    // 在另一个事务提交前故意建立 RR 快照；门必须读取新事实而非该快照。
    let mut stale = pool(&database).unwrap().begin().await.unwrap();
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_calls")
        .fetch_one(&mut *stale)
        .await
        .unwrap();
    assert_eq!(before, 1);
    let mut fresh = pool(&database).unwrap().begin().await.unwrap();
    lock_channel(&mut fresh, "fixture").await.unwrap();
    require_capacity(&mut fresh, "fixture").await.unwrap();
    insert(&mut fresh, "fresh-pending").await;
    fresh.commit().await.unwrap();
    let snapshot: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_calls")
        .fetch_one(&mut *stale)
        .await
        .unwrap();
    assert_eq!(snapshot, 1, "对照必须确认连接确实持有旧快照");
    lock_channel(&mut stale, "fixture").await.unwrap();
    assert_eq!(
        require_capacity(&mut stale, "fixture")
            .await
            .unwrap_err()
            .code,
        "rate_limited"
    );
    stale.rollback().await.unwrap();
    println!(
        "Limits gate: competing tasks/agents=1 accepted; RR snapshot=1 while committed=2; latest pending rejected; database={name}"
    );
}

#[tokio::test]
#[ignore = "显式本机 PLATFORM_TEST_MYSQL_URL；只验窗口与状态，不调用模型或链"]
async fn channel_gate_counts_window_and_rolls_back_configuration_failure() {
    let (database, name) = fixture().await;
    configure(&database, 1, 1, "one-per-minute").await;
    let mut tx = pool(&database).unwrap().begin().await.unwrap();
    lock_channel(&mut tx, "fixture").await.unwrap();
    require_capacity(&mut tx, "fixture").await.unwrap();
    insert(&mut tx, "first").await;
    tx.commit().await.unwrap();
    sqlx::query("UPDATE model_calls SET status='failed',finished_at=CURRENT_TIMESTAMP")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    let mut tx = pool(&database).unwrap().begin().await.unwrap();
    lock_channel(&mut tx, "fixture").await.unwrap();
    assert_eq!(
        require_capacity(&mut tx, "fixture").await.unwrap_err().code,
        "rate_limited",
        "发送前失败也占窗口"
    );
    tx.rollback().await.unwrap();
    sqlx::query("UPDATE model_calls SET created_at=DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 61 SECOND),status='unknown'").execute(pool(&database).unwrap()).await.unwrap();
    let mut tx = pool(&database).unwrap().begin().await.unwrap();
    lock_channel(&mut tx, "fixture").await.unwrap();
    require_capacity(&mut tx, "fixture").await.unwrap();
    tx.rollback().await.unwrap();
    sqlx::query("UPDATE model_calls SET status='pending',finished_at=NULL")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    let mut tx = pool(&database).unwrap().begin().await.unwrap();
    lock_channel(&mut tx, "fixture").await.unwrap();
    assert_eq!(
        require_capacity(&mut tx, "fixture").await.unwrap_err().code,
        "rate_limited",
        "过期 pending 未恢复前仍占并发"
    );
    tx.rollback().await.unwrap();
    // 用生产恢复入口结束过期意图：只腾并发，未知费用仍占任务预算。
    sqlx::query("INSERT INTO tasks (task_id,creator_user_id,title,status,current_version_id,budget_total,created_at,updated_at,version_no) VALUES ('first','fixture','恢复限流','Draft','fixture-version',10,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,'1')").execute(pool(&database).unwrap()).await.unwrap();
    sqlx::query("INSERT INTO budget_reservations (reservation_id,task_id,task_version_id,amount,currency_code,status,reason_code,created_at) VALUES ('first','first','fixture-version',2,'platform_units','reserved','model_call',CURRENT_TIMESTAMP)").execute(pool(&database).unwrap()).await.unwrap();
    sqlx::query(
        "UPDATE model_calls SET created_at=DATE_SUB(CURRENT_TIMESTAMP,INTERVAL 301 SECOND)",
    )
    .execute(pool(&database).unwrap())
    .await
    .unwrap();
    let recovery = crate::models::recover_expired_calls(&database)
        .await
        .unwrap();
    assert_eq!((recovery.recovered, recovery.requires_review), (1, 0));
    let reservation: (String, String) = sqlx::query_as(
        "SELECT status,CAST(amount AS CHAR) FROM budget_reservations WHERE reservation_id='first'",
    )
    .fetch_one(pool(&database).unwrap())
    .await
    .unwrap();
    assert_eq!(reservation.0, "unknown");
    assert_eq!(
        crate::amount::read_database_amount(&reservation.1).unwrap(),
        "2"
    );
    let mut tx = pool(&database).unwrap().begin().await.unwrap();
    lock_channel(&mut tx, "fixture").await.unwrap();
    require_capacity(&mut tx, "fixture").await.unwrap();
    tx.rollback().await.unwrap();
    let before = get(&database, "fixture").await.unwrap();
    // 实际审计写入故障必须撤回此前配置更新，不能只验证输入校验分支。
    sqlx::raw_sql("CREATE TRIGGER limits_audit_failure BEFORE INSERT ON audit_events FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='explicit limits fixture'").execute(pool(&database).unwrap()).await.unwrap();
    assert!(
        save(
            &database,
            "fixture",
            "admin",
            "fail-audit",
            SaveLimitsRequest {
                max_in_flight: 2,
                requests_per_minute: 2,
                expected_revision: before.revision.clone()
            }
        )
        .await
        .is_err()
    );
    assert_eq!(get(&database, "fixture").await.unwrap(), before);
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM idempotency_keys WHERE idempotency_key='fail-audit'",
    )
    .fetch_one(pool(&database).unwrap())
    .await
    .unwrap();
    assert_eq!(count, 0);
    // 撤销自己注入的故障后，另在幂等登记阶段注入失败，配置和先写的审计也必须撤回。
    sqlx::raw_sql("DROP TRIGGER limits_audit_failure")
        .execute(pool(&database).unwrap())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE TRIGGER limits_key_failure BEFORE INSERT ON idempotency_keys FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='explicit key fixture'").execute(pool(&database).unwrap()).await.unwrap();
    assert!(
        save(
            &database,
            "fixture",
            "admin",
            "fail-key",
            SaveLimitsRequest {
                max_in_flight: 2,
                requests_per_minute: 2,
                expected_revision: before.revision.clone()
            }
        )
        .await
        .is_err()
    );
    assert_eq!(get(&database, "fixture").await.unwrap(), before);
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action_code='channel_limits_saved'",
    )
    .fetch_one(pool(&database).unwrap())
    .await
    .unwrap();
    assert_eq!(audit, 1, "仅首次配置成功，两个失败事务不得留下审计");
    println!(
        "Limits window: failed counted, expired unknown freed, pending blocked then production recovery freed slot with unknown budget; audit+key failure atomic; database={name}"
    );
}

#[test]
fn limits_reject_zero_negative_and_excessive_values() {
    // 正常默认值作为对照；越界值必须拒绝，不能通过放大额度让竞争测试变绿。
    assert!(validate(4, 60).is_ok());
    for (concurrency, rate) in [(0, 60), (-1, 60), (129, 60), (4, 0), (4, 100001)] {
        assert!(validate(concurrency, rate).is_err());
    }
}
