use super::*;
use fixtures::{budget_snapshot, print_evidence};

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；预算夹具保留，不连接模型或链"]
async fn plan_budget_new_version_cannot_erase_historical_costs() {
    // 换约定可以释放旧报价，但历史在途、未知和已花费额度仍须计入整个任务。
    let test = Harness::new().await;
    let _backend = test.start_backend().await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let task = create_task(&test, token, "version-budget", "20").await;
    for status in ["reserved", "spent", "unknown"] {
        reserve_fixture(&test, &task, status, "2").await;
    }
    assert_eq!(
        save_plan(&test, token, &task, "10").await.status(),
        StatusCode::NO_CONTENT
    );
    let before = budget_snapshot(&test, &task).await;
    assert_eq!(
        version_request(&test, token, &task, "shrink", "5")
            .await
            .status(),
        StatusCode::CONFLICT,
        "换版本不能把仍占用的费用 6 隐藏在新预算 5 之外"
    );
    assert_eq!(
        budget_snapshot(&test, &task).await,
        before,
        "拒绝时旧报价释放也必须回滚"
    );
    let versions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_versions WHERE task_id = ?")
        .bind(task["task_id"].as_str().unwrap())
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(versions, 1);
    // 只释放旧版本尚未使用的报价；未知、已花费及在途模型预留仍属于整个任务。
    assert_eq!(
        version_request(&test, token, &task, "replace", "8")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let after = budget_snapshot(&test, &task).await;
    for row in &after {
        if row.3 == "agent_quote" {
            assert_eq!(row.2, "released");
            assert!(row.4.is_some());
        } else {
            assert!(before.contains(row), "历史费用逐字段保留");
        }
    }
    assert_eq!(
        version_request(&test, token, &task, "replace", "8")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(budget_snapshot(&test, &task).await, after);
    let current = json_response(
        test.http
            .get(format!(
                "{}/api/v1/tasks/{}",
                test.base,
                task["task_id"].as_str().unwrap()
            ))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_ne!(current["task_version_id"], task["task_version_id"]);
    assert_eq!(
        save_plan(&test, token, &current, "3").await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        save_plan(&test, token, &current, "2").await.status(),
        StatusCode::NO_CONTENT
    );
    print_evidence(&test).await;
}
