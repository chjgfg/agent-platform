//! 并发与大整数边界在同一生产预算门上验证，不使用浮点近似。
use super::*;
use fixtures::{budget_snapshot, print_evidence};

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；预算夹具保留，不连接模型或链"]
async fn plan_budget_concurrent_saves_and_large_amounts_stay_exact() {
    // 在同一任务上并发保存，再使用超过浮点安全范围的相邻整数验证精确预算门。
    let test = Harness::new().await;
    let mut backend = test.start_backend().await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let task = create_task(&test, token, "concurrent", "10").await;
    reserve_fixture(&test, &task, "unknown", "3").await;
    let (a, b) = tokio::join!(
        save_plan(&test, token, &task, "7"),
        save_plan(&test, token, &task, "7")
    );
    assert_eq!(
        (a.status(), b.status()),
        (StatusCode::NO_CONTENT, StatusCode::NO_CONTENT)
    );
    let snapshot = budget_snapshot(&test, &task).await;
    assert_eq!(snapshot.len(), 2, "同摘要并发只能创建一份步骤预留");
    drop(backend);
    backend = test.start_backend().await;
    assert_eq!(
        save_plan(&test, token, &task, "7").await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(budget_snapshot(&test, &task).await, snapshot);
    let different = create_task(&test, token, "different-plans", "10").await;
    reserve_fixture(&test, &different, "reserved", "3").await;
    let (a, b) = tokio::join!(
        save_plan(&test, token, &different, "7"),
        save_plan(&test, token, &different, "6")
    );
    let statuses = [a.status(), b.status()];
    assert!(statuses.contains(&StatusCode::NO_CONTENT));
    assert!(statuses.contains(&StatusCode::CONFLICT));
    assert_eq!(
        budget_snapshot(&test, &different).await.len(),
        2,
        "不同计划竞争只能提交一份报价"
    );
    // 超过 JavaScript 安全整数的相邻金额仍须精确区分，不把 +1 四舍五入。
    let large = create_task(&test, token, "large", "9007199254740993").await;
    reserve_fixture(&test, &large, "spent", "9007199254740992").await;
    assert_eq!(
        save_plan(&test, token, &large, "2").await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        save_plan(&test, token, &large, "1").await.status(),
        StatusCode::NO_CONTENT
    );
    // 多笔真实费用之和可以超过单行 DECIMAL 的业务整数上限，依然按超预算拒绝。
    let exceeded = create_task(&test, token, "already-exceeded", "99999999999999999999").await;
    reserve_fixture(&test, &exceeded, "spent", "99999999999999999999").await;
    reserve_fixture(&test, &exceeded, "unknown", "1").await;
    assert_eq!(
        save_plan(&test, token, &exceeded, "0").await.status(),
        StatusCode::CONFLICT
    );
    // 账本损坏也不能制造可用额度；拒绝时保留原记录供核查。
    for (key, amount) in [("fraction", "0.5"), ("negative", "-1"), ("currency", "1")] {
        let invalid = create_task(&test, token, key, "10").await;
        reserve_fixture(&test, &invalid, "reserved", amount).await;
        if key == "currency" {
            sqlx::query("UPDATE budget_reservations SET currency_code = 'fixture_other_unit' WHERE task_id = ?")
                .bind(invalid["task_id"].as_str().unwrap()).execute(&test.pool).await.unwrap();
        }
        let before = budget_snapshot(&test, &invalid).await;
        assert_eq!(
            save_plan(&test, token, &invalid, "1").await.status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(budget_snapshot(&test, &invalid).await, before);
    }
    drop(backend);
    print_evidence(&test).await;
}
