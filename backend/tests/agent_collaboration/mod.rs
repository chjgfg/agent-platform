//! 隔离协作联调：真实调度、运行时、HTTP 回执和文件交接；资金投影明确使用测试夹具。
use std::{
    format, matches,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
    vec,
};

use ed25519_dalek::SigningKey;
use platform_agent_runtime::AgentRuntime;
use platform_agent_sdk::{
    AgentClient, AgentContext, AgentError, AgentHandler, AgentResult, ResultStatus, SignedReceipt,
    TaskInput, UsageSummary, async_trait,
};
use platform_backend::scheduler::{self, DispatchOutcome};
use reqwest::StatusCode;
use serde_json::{Value, json};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

use super::support::{Harness, json_response};
mod accepted_response_loss;
mod agent_health;
mod agent_registration;
mod cancellation;
mod checkpoint;
mod live_delivery;
mod live_model;
mod model_calls;
mod model_catalog;
mod model_credentials;
mod model_history;
mod model_limits;
mod model_reconciliation;
mod model_recovery;
mod organizations;
mod parallel;
mod plan_budget;
mod planning;
mod planning_live;
mod receipt_proxy;
mod response_loss_proxy;
use receipt_proxy::ReceiptProxy;

struct TestAgent {
    id: String,
    version: String,
    token: String,
    key: SigningKey,
    client: AgentClient,
}

impl TestAgent {
    /// Agent 身份、能力和令牌通过生产 API 创建，签名私钥只留在本次测试内存。
    async fn register(test: &Harness, capability: &str) -> Self {
        Self::register_with_tools(test, capability, Vec::new()).await
    }

    /// 工具写入正式版本并由生产领取入口冻结，能力测试不得临时伪造执行授权。
    async fn register_with_tools(test: &Harness, capability: &str, tools: Vec<Value>) -> Self {
        let mut seed = [0_u8; 32];
        getrandom::fill(&mut seed).unwrap();
        let key = SigningKey::from_bytes(&seed);
        let public_key: String = key
            .verifying_key()
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let created = json_response(test.http.post(format!("{}/api/v1/agents", test.base))
            .bearer_auth(&test.admin_token)
            .header("Idempotency-Key", format!("agent-register-{public_key}"))
            .json(&json!({"name":format!("协作联调 {capability}"), "endpoint":"http://127.0.0.1:9999",
                "public_key":public_key,"version_label":"1.0",
                "capabilities":[{"capability_key":capability}],"tools":tools}))
            .send().await.unwrap()).await;
        let id = created["agent_id"].as_str().unwrap().to_owned();
        let version = created["current_version_id"].as_str().unwrap().to_owned();
        let issued = json_response(
            test.http
                .post(format!("{}/api/v1/agents/{id}/tokens", test.base))
                .bearer_auth(&test.admin_token)
                .send()
                .await
                .unwrap(),
        )
        .await;
        let token = issued["token"].as_str().unwrap().to_owned();
        let client = AgentClient::new(&test.base, &id, &token, "integration.agent-platform.local")
            .unwrap()
            .with_agent_version_id(&version)
            .unwrap();
        Self {
            id,
            version,
            token,
            key,
            client,
        }
    }
}

type Observations = Arc<Mutex<Vec<(TaskInput, AgentResult)>>>;

/// 用确定性的本地业务替代模型，专门检验协作协议，不把测试冒称为大模型验收。
struct ResearchHandler {
    observations: Observations,
}

#[async_trait]
impl AgentHandler for ResearchHandler {
    async fn handle(
        &self,
        task: TaskInput,
        context: AgentContext,
    ) -> Result<AgentResult, AgentError> {
        assert!(task.input_files.is_empty(), "研究步骤没有上游输入");
        let text = format!("研究数据 attempt={}", task.attempt);
        let artifact = context
            .files
            .upload_bytes(
                &task.execution_id,
                "research.txt",
                "text/plain",
                text.into_bytes(),
            )
            .await?;
        let result = AgentResult {
            status: ResultStatus::Submitted,
            summary: "研究已交付".to_owned(),
            artifacts: vec![artifact],
            usage: UsageSummary::default(),
        };
        self.observations
            .lock()
            .unwrap()
            .push((task, result.clone()));
        Ok(result)
    }
}

/// 测试提前失败时也终止自己的运行循环，避免残留 Agent 继续访问下一项测试。
struct RunningAgent(tokio::task::JoinHandle<Result<(), AgentError>>);
impl Drop for RunningAgent {
    fn drop(&mut self) {
        self.0.abort();
    }
}
impl RunningAgent {
    async fn start(agent: &TestAgent, observations: Observations, journal: &Path) -> Self {
        Self::start_with_client(agent, agent.client.clone(), observations, journal).await
    }

    /// 测试可注入故障代理，但签名身份、Handler 和持久化账本仍走生产实现。
    async fn start_with_client(
        agent: &TestAgent,
        client: AgentClient,
        observations: Observations,
        journal: &Path,
    ) -> Self {
        let runtime = AgentRuntime::open(
            client,
            ResearchHandler { observations },
            agent.key.clone(),
            journal,
        )
        .await
        .unwrap()
        .with_poll_interval(Duration::from_millis(50));
        Self(tokio::spawn(runtime.run()))
    }

    async fn stop(self) {
        self.0.abort();
        // abort 后等任务确实结束，随后才能用同一账本启动新实例。
        while !self.0.is_finished() {
            tokio::task::yield_now().await;
        }
    }
}

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；保留隔离库与运行账本，不连接链或模型"]
async fn agent_collaboration_dispatch_receipt_revision_and_restart() {
    // 使用确定性 Handler 验证派发、依赖、返工和重启；模型能力不在此测试中冒充通过。
    let test = Harness::new().await;
    let mut backend = test.start_backend().await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let task = json_response(
        test.http
            .post(format!("{}/api/v1/tasks", test.base))
            .bearer_auth(token)
            .header("Idempotency-Key", "collaboration-task")
            .json(
                &json!({"title":"双 Agent 协作验收","goal":"研究后生成报告", "budget_total":"100",
            "input_file_ids":[],"output_requirements":{"format":"text"}}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    let task_id = task["task_id"].as_str().unwrap();
    let version = task["task_version_id"].as_str().unwrap();
    let research = TestAgent::register(&test, "research.dynamic").await;
    let report = TestAgent::register(&test, "report.dynamic").await;
    let response = test.http.post(format!("{}/api/v1/tasks/{task_id}/steps", test.base))
        .bearer_auth(token).json(&json!({"task_version_id":version,"steps":[
            {"step_key":"research","title":"研究","description":"生成研究数据","capability_key":"research.dynamic","budget_limit":"10","depends_on":[]},
            {"step_key":"report","title":"报告","description":"根据研究结果写报告","capability_key":"report.dynamic","budget_limit":"10","depends_on":["research"]}
        ]})).send().await.unwrap();
    assert!(
        response.status().is_success(),
        "计划保存失败：{}",
        response.text().await.unwrap()
    );
    let steps = json_response(
        test.http
            .get(format!("{}/api/v1/tasks/{task_id}/steps", test.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let research_step = steps[0]["step_id"].as_str().unwrap();
    let report_step = steps[1]["step_id"].as_str().unwrap();
    assert_eq!(steps[1]["depends_on"], json!([research_step]));

    // 先摘掉资金证据作对照：仅把任务置为 Funded 仍不能派发。
    sqlx::query("UPDATE tasks SET status = 'Funded' WHERE task_id = ?")
        .bind(task_id)
        .execute(&test.pool)
        .await
        .unwrap();
    assert!(matches!(
        scheduler::dispatch_one(&test.database()).await.unwrap(),
        DispatchOutcome::NoReadyStep
    ));
    seed_projection(&test, version).await;
    for (index, (step, agent)) in [(research_step, &research), (report_step, &report)]
        .iter()
        .enumerate()
    {
        sqlx::query("INSERT INTO chain_step_bindings (step_id, task_version_id, milestone_index, agent_id, agent_version_id, beneficiary) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(step).bind(version).bind(index as i32).bind(&agent.id).bind(&agent.version)
            .bind(bs58::encode(agent.key.verifying_key().to_bytes()).into_string()).execute(&test.pool).await.unwrap();
    }
    // 过期证据也不能开始执行，不能把读取到一条投影就当作可调度。
    sqlx::query("UPDATE chain_projections SET verified_at = DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 61 SECOND)")
        .execute(&test.pool).await.unwrap();
    assert!(matches!(
        scheduler::dispatch_one(&test.database()).await.unwrap(),
        DispatchOutcome::NoReadyStep
    ));

    let first_execution = dispatch(&test, task_id).await;
    allow_next_check(&test, task_id).await;
    assert!(
        matches!(
            scheduler::dispatch_one(&test.database()).await.unwrap(),
            DispatchOutcome::NoReadyStep
        ),
        "研究尚未交付时，依赖步骤不能派发"
    );
    assert!(report.client.poll_task().await.unwrap().is_none());

    let observations: Observations = Arc::new(Mutex::new(Vec::new()));
    let journal = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("target/platform-file-e2e")
        .join(&test.database_name)
        .join("research-runtime.sqlite");
    let proxy = ReceiptProxy::start(&test, &research).await;
    let mut runtime = RunningAgent::start_with_client(
        &research,
        proxy.client.clone(),
        observations.clone(),
        &journal,
    )
    .await;
    wait_journal_status(&runtime, &journal, &first_execution, "pending").await;
    for _ in 0..100 {
        if proxy.rejected_request_seen() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        proxy.rejected_request_seen(),
        "必须先证明回执请求已被故障代理拒绝"
    );
    assert_eq!(
        artifact_count(&test).await,
        0,
        "尚未接受回执不能写入业务产物"
    );
    runtime.stop().await;
    proxy.unblock();
    runtime = RunningAgent::start_with_client(
        &research,
        proxy.client.clone(),
        observations.clone(),
        &journal,
    )
    .await;
    wait_delivered(&runtime, &journal, &first_execution).await;
    proxy.assert_replayed_same_receipt();
    assert_eq!(
        observations.lock().unwrap().len(),
        1,
        "恢复 pending 回执不得重做 Handler"
    );
    let (first_input, first_result) = observations.lock().unwrap()[0].clone();
    assert_eq!(first_input.attempt, 1);
    assert_eq!(first_input.step_id, research_step);
    assert!(first_input.feedback.is_none());
    let first_receipt = SignedReceipt::sign(&first_input, &first_result, &research.key).unwrap();
    research
        .client
        .submit_result(&first_input, &first_result, &first_receipt)
        .await
        .unwrap();
    assert_eq!(artifact_count(&test).await, 1, "回执重放不能增加产物");

    // 交付后停止并重开运行时；旧执行不进 Handler，下一轮只处理平台新发的代次。
    runtime.stop().await;
    runtime = RunningAgent::start(&research, observations.clone(), &journal).await;
    for attempt in 1..=2 {
        if attempt == 2 {
            let execution = dispatch(&test, task_id).await;
            wait_delivered(&runtime, &journal, &execution).await;
            let recorded = observations.lock().unwrap();
            assert_eq!(recorded.len(), 2, "重启不得重做旧执行");
            assert_eq!(recorded[1].0.attempt, 2);
            assert_eq!(recorded[1].0.feedback.as_deref(), Some("请补充第二版结论"));
            assert_ne!(recorded[1].0.execution_id, first_input.execution_id);
        }
        let execution = dispatch(&test, task_id).await;
        let input = report
            .client
            .poll_task()
            .await
            .unwrap()
            .expect("报告 Agent 应收到就绪依赖");
        assert_eq!(input.execution_id, execution);
        assert_eq!(input.step_id, report_step);
        assert_eq!(input.attempt, attempt);
        assert_eq!(input.input_files.len(), 1, "只下发本轮有效上游文件");
        let upstream = report
            .client
            .file_client()
            .read_text(&input.input_files[0])
            .await
            .unwrap();
        assert_eq!(upstream, format!("研究数据 attempt={attempt}"));
        assert!(
            report.client.poll_task().await.unwrap().is_none(),
            "同一执行只能领取一次"
        );
        let artifact = report
            .client
            .file_client()
            .upload_bytes(
                &input.execution_id,
                "report.txt",
                "text/plain",
                format!("报告引用：{upstream}").into_bytes(),
            )
            .await
            .unwrap();
        let result = AgentResult {
            status: ResultStatus::Submitted,
            summary: "报告交付".to_owned(),
            artifacts: vec![artifact],
            usage: UsageSummary::default(),
        };
        let receipt = SignedReceipt::sign(&input, &result, &report.key).unwrap();

        if attempt == 1 {
            // 领取和文件上传之后重启后端，冻结输入和回执权限必须仍可从数据库读取。
            drop(backend);
            backend = test.start_backend().await;
            check_forged_receipts(&test, &report, &input, &result, &receipt).await;
        }
        report
            .client
            .submit_result(&input, &result, &receipt)
            .await
            .unwrap();
        report
            .client
            .submit_result(&input, &result, &receipt)
            .await
            .unwrap();
        let current = json_response(
            test.http
                .get(format!("{}/api/v1/tasks/{task_id}/artifacts", test.base))
                .bearer_auth(token)
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(current.as_array().unwrap().len(), 2);
        let ids: Vec<Value> = current
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["artifact_id"].clone())
            .collect();
        let request = json!({"task_version_id":version,"expected_review_count":attempt-1,
            "decision":if attempt == 1 {"revision"} else {"approve"}, "artifact_ids":ids,
            "feedback":if attempt == 1 {"请补充第二版结论"} else {"验收通过"}});
        let key = format!("collaboration-review-{attempt}");
        if attempt == 2 {
            let mut stale = request.clone();
            stale["expected_review_count"] = json!(0);
            assert_eq!(
                test.http
                    .post(format!("{}/api/v1/tasks/{task_id}/review", test.base))
                    .bearer_auth(token)
                    .header("Idempotency-Key", "stale-review")
                    .json(&stale)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
        }
        for _ in 0..2 {
            let reviewed = test
                .http
                .post(format!("{}/api/v1/tasks/{task_id}/review", test.base))
                .bearer_auth(token)
                .header("Idempotency-Key", &key)
                .json(&request)
                .send()
                .await
                .unwrap();
            assert_eq!(
                reviewed.status(),
                StatusCode::NO_CONTENT,
                "验收失败：{}",
                reviewed.text().await.unwrap()
            );
        }
        if attempt == 1 {
            let mut changed = first_result.clone();
            changed.summary = "旧执行试图覆盖返工".to_owned();
            let late = SignedReceipt::sign(&first_input, &changed, &research.key).unwrap();
            assert!(matches!(
                research
                    .client
                    .submit_result(&first_input, &changed, &late)
                    .await,
                Err(AgentError::Http {
                    status: StatusCode::CONFLICT,
                    ..
                })
            ));
            research
                .client
                .submit_result(&first_input, &first_result, &first_receipt)
                .await
                .unwrap();
            assert_eq!(
                artifact_count(&test).await,
                2,
                "旧回执重放只确认历史，不恢复已失效产物"
            );
        }
    }
    runtime.stop().await;
    assert_eq!(observations.lock().unwrap().len(), 2);
    let status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE task_id = ?")
        .bind(task_id)
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(status, "Completed");
    assert_eq!(artifact_count(&test).await, 4);
    let superseded: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM artifacts WHERE status = 'superseded'")
            .fetch_one(&test.pool)
            .await
            .unwrap();
    assert_eq!(superseded, 2);
    let reviews: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reviews")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(reviews, 2, "验收重放不增加轮次");
    println!(
        "Two dynamic Agents; dependency dispatch; signed receipts; backend/runtime restarted; revision attempt=2; Completed; fixture funding only; database={}",
        test.database_name
    );
    drop(backend);
}

/// 只在隔离库写资金夹具；测试不启动 worker，不访问 RPC，也不代表链上核验成功。
async fn seed_projection(test: &Harness, version: &str) {
    // 资金投影是测试前置夹具，不能将这个插入动作作为链上托管验收证据。
    let evidence = json!({"source":"integration_fixture_only", "state":{"milestones":[{"status":"Pending"},{"status":"Pending"}]}});
    sqlx::query("INSERT INTO chain_projections (task_version_id, chain_slot, chain_status, execution_allowed, execution_deadline, evidence_text, verified_at) VALUES (?, 1, 'FixtureOnly', 1, UNIX_TIMESTAMP(CURRENT_TIMESTAMP) + 3600, ?, CURRENT_TIMESTAMP)")
        .bind(version).bind(evidence.to_string()).execute(&test.pool).await.unwrap();
}

/// 仅加速测试的轮转等待并刷新夹具时效，不修改生产派发规则。
async fn allow_next_check(test: &Harness, task: &str) {
    sqlx::query(
        "UPDATE task_dispatch_state SET next_check_at = CURRENT_TIMESTAMP WHERE task_id = ?",
    )
    .bind(task)
    .execute(&test.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE chain_projections SET verified_at = CURRENT_TIMESTAMP")
        .execute(&test.pool)
        .await
        .unwrap();
}

async fn dispatch(test: &Harness, task: &str) -> String {
    allow_next_check(test, task).await;
    match scheduler::dispatch_one(&test.database()).await.unwrap() {
        DispatchOutcome::Dispatched { execution_id } => execution_id,
        DispatchOutcome::NoReadyStep => panic!("应有依赖已满足的步骤"),
        DispatchOutcome::NoCapableAgent => panic!("已登记的冻结版本应具有对应能力和并发额度"),
    }
}

async fn artifact_count(test: &Harness) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM artifacts")
        .fetch_one(&test.pool)
        .await
        .unwrap()
}

/// 等待本地发件箱确认投递成功，同时检查持久化任务中没有平台令牌和文件授权 URL。
async fn wait_delivered(runtime: &RunningAgent, journal: &Path, execution: &str) {
    wait_journal_status(runtime, journal, execution, "delivered").await;
}

/// pending 必须先持久化，重启后使用原签名投递；等待过程不会人为改账本状态。
async fn wait_journal_status(
    runtime: &RunningAgent,
    journal: &Path,
    execution: &str,
    expected: &str,
) {
    for _ in 0..300 {
        assert!(!runtime.0.is_finished(), "运行时不能提前退出");
        if journal.exists() {
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(
                    SqliteConnectOptions::new()
                        .filename(journal)
                        .read_only(true),
                )
                .await
                .unwrap();
            let saved: Option<(String, String)> =
                sqlx::query_as("SELECT status, task_text FROM runtime_runs WHERE execution_id = ?")
                    .bind(execution)
                    .fetch_optional(&pool)
                    .await
                    .unwrap();
            pool.close().await;
            if let Some((status, text)) = saved
                && status == expected
            {
                let task: TaskInput = serde_json::from_str(&text).unwrap();
                assert!(task.model_access.is_none());
                assert!(task.input_files.is_empty());
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("执行 {execution} 未在期限内进入 {expected} 状态");
}

/// 原始 HTTP 刻意绕过 SDK 本地验签，证明平台自己也拒绝篡改内容、错误私钥及错误作用域。
async fn check_forged_receipts(
    test: &Harness,
    agent: &TestAgent,
    task: &TaskInput,
    result: &AgentResult,
    receipt: &SignedReceipt,
) {
    let envelope = json!({"request_id":"forged-receipt","task":task.receipt_scope(),"result":result,"receipt":receipt});
    let mut changed_result = envelope.clone();
    changed_result["result"]["summary"] = json!("篡改摘要");
    let mut changed_scope = envelope.clone();
    changed_scope["task"]["platform_domain"] = json!("other.platform.local");
    let mut wrong_signer = envelope.clone();
    wrong_signer["receipt"] = serde_json::to_value(
        SignedReceipt::sign(task, result, &SigningKey::from_bytes(&[7; 32])).unwrap(),
    )
    .unwrap();
    // 保留正确公钥和摘要，只替换签名，确保真正走到后端 Ed25519 校验。
    let mut bad_signature = envelope;
    bad_signature["receipt"]["signature"] = wrong_signer["receipt"]["signature"].clone();
    for forged in [changed_result, changed_scope, wrong_signer, bad_signature] {
        let response = test
            .http
            .post(format!(
                "{}/api/v1/executions/{}/result",
                test.base, task.execution_id
            ))
            .bearer_auth(&agent.token)
            .header("X-Agent-Version-Id", &agent.version)
            .json(&forged)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::CONFLICT,
            "伪造回执必须由后端业务校验拒绝"
        );
        assert_eq!(artifact_count(test).await, 1, "被拒绝回执不能创建产物记录");
    }
}
