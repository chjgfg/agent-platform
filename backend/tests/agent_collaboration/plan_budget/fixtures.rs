use super::*;

type BudgetRow = (String, String, String, String, Option<String>);

pub(super) async fn create_task(test: &Harness, token: &str, key: &str, budget: &str) -> Value {
    json_response(
        test.http
            .post(format!("{}/api/v1/tasks", test.base))
            .bearer_auth(token)
            .header("Idempotency-Key", key)
            .json(
                &json!({"title":"计划预算专项","goal":"核对计划与既有费用共用额度",
            "budget_total":budget,"input_file_ids":[],"output_requirements":{"format":"text"}}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await
}

/// 只插入隔离账本费用夹具；不伪造模型成功、链上付款或正式规划器已经存在。
pub(super) async fn reserve_fixture(test: &Harness, task: &Value, status: &str, amount: &str) {
    // 只准备明确的历史费用状态，后续请求仍走生产预算门，不能靠夹具宣称模型调用成功。
    sqlx::query("INSERT INTO budget_reservations (reservation_id, task_id, task_version_id, amount, currency_code, status, reason_code, created_at) VALUES (?, ?, ?, ?, 'platform_units', ?, 'model_call', CURRENT_TIMESTAMP)")
        .bind(format!("fixture_{}", uuid::Uuid::new_v4().simple()))
        .bind(task["task_id"].as_str().unwrap()).bind(task["task_version_id"].as_str().unwrap())
        .bind(amount).bind(status).execute(&test.pool).await.unwrap();
}

pub(super) async fn save_plan(test: &Harness, token: &str, task: &Value, amount: &str) -> Response {
    test.http
        .post(format!(
            "{}/api/v1/tasks/{}/steps",
            test.base,
            task["task_id"].as_str().unwrap()
        ))
        .bearer_auth(token)
        .json(&json!({"task_version_id":task["task_version_id"],
            "steps":[{"step_key":"work","title":"交付","description":"完成要求的文本",
                "capability_key":"text.dynamic","budget_limit":amount,"depends_on":[]}]}))
        .send()
        .await
        .unwrap()
}

pub(super) async fn version_request(
    test: &Harness,
    token: &str,
    task: &Value,
    key: &str,
    budget: &str,
) -> Response {
    test.http
        .post(format!(
            "{}/api/v1/tasks/{}/versions",
            test.base,
            task["task_id"].as_str().unwrap()
        ))
        .bearer_auth(token)
        .header("Idempotency-Key", key)
        .json(
            &json!({"expected_task_version_id":task["task_version_id"],"goal":"新约定",
            "budget_total":budget,"input_file_ids":[],"output_requirements":{"format":"text"}}),
        )
        .send()
        .await
        .unwrap()
}

/// 比较全部预算行及释放时间，拒绝请求不能暗中改动历史费用或计划。
pub(super) async fn budget_snapshot(test: &Harness, task: &Value) -> Vec<BudgetRow> {
    sqlx::query_as("SELECT reservation_id, CAST(amount AS CHAR), status, reason_code, CAST(released_at AS CHAR) FROM budget_reservations WHERE task_id = ? ORDER BY reservation_id")
        .bind(task["task_id"].as_str().unwrap()).fetch_all(&test.pool).await.unwrap()
}

/// 从服务端回读库名并逐字节核对，输出只含非敏感隔离证据标识。
pub(super) async fn print_evidence(test: &Harness) {
    let encoded: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let expected: String = test
        .database_name
        .bytes()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(encoded, expected);
    println!("计划预算隔离证据：{}", test.database_name);
}
