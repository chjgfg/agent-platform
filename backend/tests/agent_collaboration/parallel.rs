//! 三 Agent 分支协作：两个上游同时 Running，只在全部依赖交付后派发汇总步骤。
use std::{collections::BTreeSet, format, path::PathBuf, sync::Arc, time::Duration, vec};

use platform_agent_runtime::AgentRuntime;
use platform_agent_sdk::{
    AgentContext, AgentError, AgentHandler, AgentResult, ResultStatus, SignedReceipt, TaskInput,
    UsageSummary, async_trait,
};
use platform_backend::scheduler::{self, DispatchOutcome};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};

use super::{
    Harness, RunningAgent, TestAgent, allow_next_check, dispatch, json_response, wait_delivered,
};

/// 两个 Agent 各有独立闸门。测试收到两个“已开始”后才放行，证明确实有重叠执行。
struct BranchHandler {
    label: String,
    started: mpsc::UnboundedSender<TaskInput>,
    release: Arc<Semaphore>,
}

#[async_trait]
impl AgentHandler for BranchHandler {
    async fn handle(
        &self,
        task: TaskInput,
        context: AgentContext,
    ) -> Result<AgentResult, AgentError> {
        assert!(task.input_files.is_empty(), "两个根步骤均不依赖其他文件");
        self.started.send(task.clone()).expect("测试应接收开始通知");
        // 消耗一次许可；返工的新执行必须重新得到测试放行，不能沿用上一轮许可。
        self.release
            .acquire()
            .await
            .expect("本测试闸门保持打开")
            .forget();
        let text = format!("{}：第 {} 轮", self.label, task.attempt);
        let artifact = context
            .files
            .upload_bytes(
                &task.execution_id,
                "branch.txt",
                "text/plain",
                text.into_bytes(),
            )
            .await?;
        Ok(AgentResult {
            status: ResultStatus::Submitted,
            summary: self.label.clone(),
            artifacts: vec![artifact],
            usage: UsageSummary::default(),
        })
    }
}

struct Branch {
    agent: TestAgent,
    label: String,
    started: mpsc::UnboundedReceiver<TaskInput>,
    release: Arc<Semaphore>,
    journal: PathBuf,
    runtime: RunningAgent,
}

impl Branch {
    /// 每个动态 Agent 使用独立身份和账本，生产运行时不因角色名增加特殊分支。
    async fn start(test: &Harness, capability: &str, label: &str) -> Self {
        let agent = TestAgent::register(test, capability).await;
        let (sender, started) = mpsc::unbounded_channel();
        let release = Arc::new(Semaphore::new(0));
        let journal = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/platform-file-e2e")
            .join(&test.database_name)
            .join(format!("{}-runtime.sqlite", capability));
        let runtime = AgentRuntime::open(
            agent.client.clone(),
            BranchHandler {
                label: label.to_owned(),
                started: sender,
                release: release.clone(),
            },
            agent.key.clone(),
            &journal,
        )
        .await
        .unwrap()
        .with_poll_interval(Duration::from_millis(50));
        Self {
            agent,
            label: label.to_owned(),
            started,
            release,
            journal,
            runtime: RunningAgent(tokio::spawn(runtime.run())),
        }
    }

    /// 超时是失败，不能把“已分配”记录当作 Handler 已实际开始。
    async fn wait_started(&mut self, attempt: u32) -> TaskInput {
        let input = tokio::time::timeout(Duration::from_secs(10), self.started.recv())
            .await
            .expect("Agent 应在期限内开始本轮执行")
            .expect("运行时不能提前关闭");
        assert_eq!(input.attempt, attempt);
        assert!(!self.runtime.0.is_finished());
        input
    }
}

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；并行协作使用隔离资金夹具，不连接链或模型"]
async fn agent_parallel_branches_join_and_revision() {
    // 两个上游使用独立闸门确认重叠执行，少一份产物时汇总步骤必须继续等待。
    let test = Harness::new().await;
    let backend = test.start_backend().await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let task = json_response(test.http.post(format!("{}/api/v1/tasks", test.base))
        .bearer_auth(token).header("Idempotency-Key", "parallel-task")
        .json(&json!({"title":"并行分支协作","goal":"资料和数据并行，再汇总报告", "budget_total":"30",
            "input_file_ids":[],"output_requirements":{"format":"text"}})).send().await.unwrap()).await;
    let task_id = task["task_id"].as_str().unwrap();
    let version = task["task_version_id"].as_str().unwrap();
    let mut plan = json!({"task_version_id":version,"steps":[
        {"step_key":"source","title":"资料","description":"整理资料","capability_key":"parallel.source","budget_limit":"10","depends_on":[]},
        {"step_key":"data","title":"数据","description":"处理数据","capability_key":"parallel.data","budget_limit":"10","depends_on":[]},
        {"step_key":"join","title":"汇总","description":"合并本轮资料和数据","capability_key":"parallel.join","budget_limit":"11","depends_on":["source","data"]}
    ]});
    // 反例先行：并行图的累计报价也不能超出总预算，失败后不能留下部分步骤或预留。
    let refused = test
        .http
        .post(format!("{}/api/v1/tasks/{task_id}/steps", test.base))
        .bearer_auth(token)
        .json(&plan)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let partial: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM task_steps) + (SELECT COUNT(*) FROM budget_reservations)",
    )
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(partial, 0, "超预算计划必须整笔不落库");
    plan["steps"][2]["budget_limit"] = json!("10");
    assert!(
        test.http
            .post(format!("{}/api/v1/tasks/{task_id}/steps", test.base))
            .bearer_auth(token)
            .json(&plan)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let reserved: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM budget_reservations WHERE amount = 10 AND status = 'reserved'",
    )
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(reserved, 3);

    let mut source = Branch::start(&test, "parallel.source", "资料").await;
    let mut data = Branch::start(&test, "parallel.data", "数据").await;
    let join = TestAgent::register(&test, "parallel.join").await;
    let steps = json_response(
        test.http
            .get(format!("{}/api/v1/tasks/{task_id}/steps", test.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    seed_parallel_funding(&test, version, &steps, [&source.agent, &data.agent, &join]).await;
    sqlx::query("UPDATE tasks SET status = 'Funded' WHERE task_id = ?")
        .bind(task_id)
        .execute(&test.pool)
        .await
        .unwrap();
    let mut previous_files = BTreeSet::new();
    for attempt in 1..=2 {
        dispatch(&test, task_id).await;
        dispatch(&test, task_id).await;
        let source_input = source.wait_started(attempt).await;
        let data_input = data.wait_started(attempt).await;
        assert_ne!(source_input.execution_id, data_input.execution_id);
        let running: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM execution_runs WHERE status = 'Running'")
                .fetch_one(&test.pool)
                .await
                .unwrap();
        assert_eq!(
            running, 2,
            "两个 Handler 均已开始且尚未放行，必须同时 Running"
        );
        if attempt == 2 {
            for input in [&source_input, &data_input] {
                assert_eq!(
                    input.feedback.as_deref(),
                    Some("请更新两份上游资料后重新汇总")
                );
            }
        }
        assert_join_waiting(&test, task_id, &join).await;
        // 只放行一边：即使已有一份产物，下游仍不能少拿一份输入提前开工。
        source.release.add_permits(1);
        wait_delivered(&source.runtime, &source.journal, &source_input.execution_id).await;
        assert_join_waiting(&test, task_id, &join).await;
        data.release.add_permits(1);
        wait_delivered(&data.runtime, &data.journal, &data_input.execution_id).await;

        let execution = dispatch(&test, task_id).await;
        let input = join
            .client
            .poll_task()
            .await
            .unwrap()
            .expect("全部上游交付后应能领取汇总");
        assert_eq!(input.execution_id, execution);
        assert_eq!(input.attempt, attempt);
        assert_eq!(input.input_files.len(), 2);
        let current_files: BTreeSet<String> = input
            .input_files
            .iter()
            .map(|file| file.file_id.clone())
            .collect();
        assert!(
            current_files.is_disjoint(&previous_files),
            "返工不允许混入上一轮已失效文件"
        );
        previous_files.extend(current_files);
        let mut contents = BTreeSet::new();
        for file in &input.input_files {
            contents.insert(join.client.file_client().read_text(file).await.unwrap());
        }
        let expected = BTreeSet::from([
            format!("{}：第 {attempt} 轮", source.label),
            format!("{}：第 {attempt} 轮", data.label),
        ]);
        assert_eq!(contents, expected, "下游须实际下载并校验两份不同上游产物");
        let artifact = join
            .client
            .file_client()
            .upload_bytes(
                &input.execution_id,
                "joined.txt",
                "text/plain",
                contents
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into_bytes(),
            )
            .await
            .unwrap();
        let result = AgentResult {
            status: ResultStatus::Submitted,
            summary: "两分支汇总完成".to_owned(),
            artifacts: vec![artifact],
            usage: UsageSummary::default(),
        };
        let receipt = SignedReceipt::sign(&input, &result, &join.key).unwrap();
        join.client
            .submit_result(&input, &result, &receipt)
            .await
            .unwrap();
        let artifacts = json_response(
            test.http
                .get(format!("{}/api/v1/tasks/{task_id}/artifacts", test.base))
                .bearer_auth(token)
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(artifacts.as_array().unwrap().len(), 3);
        let ids: Vec<Value> = artifacts
            .as_array()
            .unwrap()
            .iter()
            .map(|artifact| artifact["artifact_id"].clone())
            .collect();
        let response = test.http.post(format!("{}/api/v1/tasks/{task_id}/review", test.base))
            .bearer_auth(token).header("Idempotency-Key", format!("parallel-review-{attempt}"))
            .json(&json!({"task_version_id":version,"expected_review_count":attempt-1,"artifact_ids":ids,
                "decision":if attempt==1 {"revision"} else {"approve"},
                "feedback":"请更新两份上游资料后重新汇总"})).send().await.unwrap();
        assert_eq!(
            response.status(),
            StatusCode::NO_CONTENT,
            "验收失败：{}",
            response.text().await.unwrap()
        );
    }
    source.runtime.stop().await;
    data.runtime.stop().await;
    let status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE task_id = ?")
        .bind(task_id)
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(status, "Completed");
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT COUNT(*), CAST(SUM(status = 'submitted') AS SIGNED), CAST(SUM(status = 'superseded') AS SIGNED) FROM artifacts")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(counts, (6, 3, 3));
    let snapshot_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution_input_snapshots")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(snapshot_count, 6);
    let database_hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let expected_hex: String = test
        .database_name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(database_hex, expected_hex);
    println!(
        "Parallel branches overlap at Running=2 in both rounds; partial dependencies blocked; join read both current files; budget rollback; Completed; artifacts=6 active=3 superseded=3; database={}",
        test.database_name
    );
    drop(backend);
}

/// 资金仅为显式隔离夹具；每个根步骤和汇总步骤各冻结到对应 Agent 的能力与版本。
async fn seed_parallel_funding(
    test: &Harness,
    version: &str,
    steps: &Value,
    agents: [&TestAgent; 3],
) {
    let evidence = json!({"source":"integration_fixture_only", "state":{"milestones":[
        {"status":"Pending"},{"status":"Pending"},{"status":"Pending"}
    ]}});
    sqlx::query("INSERT INTO chain_projections (task_version_id, chain_slot, chain_status, execution_allowed, execution_deadline, evidence_text, verified_at) VALUES (?, 1, 'FixtureOnly', 1, UNIX_TIMESTAMP(CURRENT_TIMESTAMP) + 3600, ?, CURRENT_TIMESTAMP)")
        .bind(version).bind(evidence.to_string()).execute(&test.pool).await.unwrap();
    for (index, agent) in agents.into_iter().enumerate() {
        sqlx::query("INSERT INTO chain_step_bindings (step_id, task_version_id, milestone_index, agent_id, agent_version_id, beneficiary) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(steps[index]["step_id"].as_str().unwrap()).bind(version).bind(index as i32)
            .bind(&agent.id).bind(&agent.version).bind(bs58::encode(agent.key.verifying_key().to_bytes()).into_string())
            .execute(&test.pool).await.unwrap();
    }
}

/// 反例在零份和一份上游结果时都执行，摘掉任一依赖就不能满足汇总开始条件。
async fn assert_join_waiting(test: &Harness, task: &str, join: &TestAgent) {
    allow_next_check(test, task).await;
    assert!(std::matches!(
        scheduler::dispatch_one(&test.database()).await.unwrap(),
        DispatchOutcome::NoReadyStep
    ));
    assert!(join.client.poll_task().await.unwrap().is_none());
}
