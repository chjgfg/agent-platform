use super::*;
use fixtures::{budget_snapshot, print_evidence};

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；预算夹具保留，不连接模型或链"]
async fn plan_budget_counts_existing_costs_and_preserves_identical_replay() {
    // 不同费用状态分别占额度；同摘要重放只确认原计划，不能把已保存报价再预留一次。
    let test = Harness::new().await;
    let _backend = test.start_backend().await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    for status in ["reserved", "spent", "unknown"] {
        let task = create_task(&test, token, status, "10").await;
        reserve_fixture(&test, &task, status, "3").await;
        let before = budget_snapshot(&test, &task).await;
        assert_eq!(
            save_plan(&test, token, &task, "8").await.status(),
            StatusCode::CONFLICT,
            "已有 {status}=3 时，步骤报价 8 不能占用总预算 10"
        );
        assert_eq!(budget_snapshot(&test, &task).await, before);
        let steps: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_steps WHERE task_id = ?")
            .bind(task["task_id"].as_str().unwrap())
            .fetch_one(&test.pool)
            .await
            .unwrap();
        assert_eq!(steps, 0, "超预算必须在写步骤前拒绝");
        assert_eq!(
            save_plan(&test, token, &task, "7").await.status(),
            StatusCode::NO_CONTENT
        );
        let saved = budget_snapshot(&test, &task).await;
        // 已占满预算后重放同一摘要仍成功，不能把已有步骤报价再算一遍。
        assert_eq!(
            save_plan(&test, token, &task, "7").await.status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(budget_snapshot(&test, &task).await, saved);
        assert_eq!(
            save_plan(&test, token, &task, "6").await.status(),
            StatusCode::CONFLICT
        );
        assert_eq!(budget_snapshot(&test, &task).await, saved);
    }
    let task = create_task(&test, token, "released", "10").await;
    reserve_fixture(&test, &task, "released", "10").await;
    assert_eq!(
        save_plan(&test, token, &task, "10").await.status(),
        StatusCode::NO_CONTENT,
        "已释放费用不能继续占用预算"
    );
    print_evidence(&test).await;
}
