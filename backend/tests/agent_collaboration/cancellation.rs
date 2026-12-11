//! 用户取消经过真实 API、数据库和运行时；保留 Unknown，不自动重做可能已有副作用的业务。
use std::{
    format, matches,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use platform_agent_runtime::AgentRuntime;
use platform_agent_sdk::{
    AgentContext, AgentError, AgentHandler, AgentResult, ResultStatus, SignedReceipt, TaskInput,
    UsageSummary, async_trait,
};
use platform_backend::scheduler::{self, DispatchOutcome};
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{
    Harness, RunningAgent, TestAgent, allow_next_check, dispatch, json_response,
    wait_journal_status,
};

/// 业务只等待取消信号。停止后故意返回成功结果，验证运行时会丢弃它而不提交迟到回执。
struct CancellableHandler {
    starts: Arc<AtomicUsize>,
    started: mpsc::UnboundedSender<TaskInput>,
    stopped: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl AgentHandler for CancellableHandler {
    async fn handle(
        &self,
        task: TaskInput,
        context: AgentContext,
    ) -> Result<AgentResult, AgentError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        self.started.send(task).expect("测试应接收业务开始通知");
        context.cancellation.cancelled().await;
        self.stopped.send(()).expect("测试应接收业务已停止通知");
        Ok(completed_result())
    }
}

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；取消专项保留隔离证据，不连接链或模型"]
async fn agent_cancellation_stops_runtime_and_rejects_late_receipt() {
    // 分别检查领取前、执行中和回执已接受后的取消，避免一个成功分支掩盖其他时序。
    let test = Harness::new().await;
    let mut backend = test.start_backend().await;
    let owner = test.login().await;
    let other = test.login().await;
    let token = owner["token"].as_str().unwrap();
    // 对照一：还没有领取就取消，执行立即冻结，Agent 没有机会进入 Handler。
    let agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let assigned = create_funded_task(&test, token, &agent, "before-start").await;
    let assigned_id = dispatch(&test, &assigned.task).await;
    assert_eq!(
        cancel(
            &test,
            Some(token),
            &assigned_id,
            &assigned.version,
            "cancel-before",
            "无需开始"
        )
        .await
        .status(),
        StatusCode::ACCEPTED
    );
    assert!(agent.client.poll_task().await.unwrap().is_none());
    assert_cancelled(&test, &assigned_id, "cancelled_before_start").await;
    assert!(
        agent
            .client
            .heartbeat(&assigned_id)
            .await
            .unwrap()
            .cancellation_requested
    );
    assert_cancelled(&test, &assigned_id, "cancelled_before_start").await;

    // 对照二：真实运行时已开始业务，再通过用户取消 API 请求停止。
    // Unknown 仍占用原 Agent 并发额度；独立对照使用新身份，不能清除待核对记录绕过调度门。
    let agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let running = create_funded_task(&test, token, &agent, "while-running").await;
    let execution = dispatch(&test, &running.task).await;
    let (started_tx, mut started_rx) = mpsc::unbounded_channel();
    let (stopped_tx, mut stopped_rx) = mpsc::unbounded_channel();
    let starts = Arc::new(AtomicUsize::new(0));
    let journal = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("target/platform-file-e2e")
        .join(&test.database_name)
        .join("cancellation-runtime.sqlite");
    let make_runtime = || {
        AgentRuntime::open(
            agent.client.clone(),
            CancellableHandler {
                starts: starts.clone(),
                started: started_tx.clone(),
                stopped: stopped_tx.clone(),
            },
            agent.key.clone(),
            &journal,
        )
    };
    let runtime = make_runtime()
        .await
        .unwrap()
        .with_poll_interval(Duration::from_millis(50));
    let runtime = RunningAgent(tokio::spawn(runtime.run()));
    let input = tokio::time::timeout(Duration::from_secs(10), started_rx.recv())
        .await
        .expect("Agent 应实际开始处理")
        .expect("业务开始通道不能提前关闭");
    assert_eq!(input.execution_id, execution);
    wait_journal_status(&runtime, &journal, &execution, "running").await;

    // 拒绝例必须落在同一真实执行上，且不能留下取消记录。
    assert_eq!(
        cancel(
            &test,
            None,
            &execution,
            &running.version,
            "unauthenticated",
            "无权限"
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        cancel(
            &test,
            other["token"].as_str(),
            &execution,
            &running.version,
            "other-user",
            "越权"
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        cancel(
            &test,
            Some(token),
            &execution,
            "wrong-version",
            "wrong-version",
            "旧页面"
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let forged = agent
        .client
        .submit_event(&execution, "cancellation_requested", json!({}))
        .await
        .unwrap_err();
    assert!(matches!(
        forged,
        AgentError::Http {
            status: StatusCode::FORBIDDEN,
            ..
        }
    ));
    let rejected_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution_events WHERE execution_id = ? AND event_type = 'cancellation_requested'")
        .bind(&execution).fetch_one(&test.pool).await.unwrap();
    assert_eq!(rejected_count, 0, "被拒绝的请求不能产生控制面事件");

    // 两个同键 HTTP 请求并发提交，事件和幂等记录只记一次。
    let (first, duplicate) = tokio::join!(
        cancel(
            &test,
            Some(token),
            &execution,
            &running.version,
            "cancel-running",
            "用户停止"
        ),
        cancel(
            &test,
            Some(token),
            &execution,
            &running.version,
            "cancel-running",
            "用户停止"
        ),
    );
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    assert_eq!(duplicate.status(), StatusCode::ACCEPTED);
    assert_eq!(
        cancel(
            &test,
            Some(token),
            &execution,
            &running.version,
            "cancel-running",
            "改写原因"
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let remembered: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM idempotency_keys WHERE idempotency_key = 'cancel-running' AND operation_code = 'cancel_execution'")
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(remembered, 1);

    // 使用生产 30 秒心跳，不直接调用 Handler 的取消令牌或改写账本。
    tokio::time::timeout(Duration::from_secs(40), stopped_rx.recv())
        .await
        .expect("生产心跳应把取消信号传给 Handler")
        .expect("Handler 应完成协作式停止");
    wait_journal_status(&runtime, &journal, &execution, "uncertain").await;
    assert_cancelled(&test, &execution, "cancellation_requested").await;
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    let result = completed_result();
    let signed = SignedReceipt::sign(&input, &result, &agent.key).unwrap();
    let late = agent
        .client
        .submit_result(&input, &result, &signed)
        .await
        .unwrap_err();
    assert!(
        matches!(
            late,
            AgentError::Http {
                status: StatusCode::CONFLICT,
                ..
            }
        ),
        "正确签名也不能绕过已提交的取消请求"
    );
    assert_eq!(
        cancel(
            &test,
            Some(token),
            &execution,
            &running.version,
            "cancel-running",
            "用户停止"
        )
        .await
        .status(),
        StatusCode::ACCEPTED
    );
    assert!(
        agent
            .client
            .heartbeat(&execution)
            .await
            .unwrap()
            .cancellation_requested
    );
    assert_cancelled(&test, &execution, "cancellation_requested").await;
    runtime.stop().await;

    // 两端重启后仍保留 uncertain；一个真实调度轮次也不能给 Unknown 步骤自动创建新执行。
    drop(backend);
    backend = test.start_backend().await;
    let runtime = make_runtime()
        .await
        .unwrap()
        .with_poll_interval(Duration::from_millis(50));
    let runtime = RunningAgent(tokio::spawn(runtime.run()));
    wait_journal_status(&runtime, &journal, &execution, "uncertain").await;
    allow_next_check(&test, &running.task).await;
    assert!(matches!(
        scheduler::dispatch_one(&test.database()).await.unwrap(),
        DispatchOutcome::NoReadyStep
    ));
    assert!(agent.client.poll_task().await.unwrap().is_none());
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert!(started_rx.try_recv().is_err());
    assert_cancelled(&test, &execution, "cancellation_requested").await;
    runtime.stop().await;

    // 对照三：回执先被接受，则取消返回冲突，不能把 Submitted 改成 Unknown。
    let agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let delivered = create_funded_task(&test, token, &agent, "receipt-first").await;
    let delivered_id = dispatch(&test, &delivered.task).await;
    let input = agent
        .client
        .poll_task()
        .await
        .unwrap()
        .expect("应领取第三个独立任务");
    assert_eq!(input.execution_id, delivered_id);
    let receipt = SignedReceipt::sign(&input, &result, &agent.key).unwrap();
    agent
        .client
        .submit_result(&input, &result, &receipt)
        .await
        .unwrap();
    assert_eq!(
        cancel(
            &test,
            Some(token),
            &delivered_id,
            &delivered.version,
            "cancel-too-late",
            "已经交付"
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let status: String =
        sqlx::query_scalar("SELECT status FROM execution_runs WHERE execution_id = ?")
            .bind(&delivered_id)
            .fetch_one(&test.pool)
            .await
            .unwrap();
    assert_eq!(status, "Submitted");
    let cancellations: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution_events WHERE execution_id = ? AND event_type = 'cancellation_requested'")
        .bind(&delivered_id).fetch_one(&test.pool).await.unwrap();
    assert_eq!(cancellations, 0);
    // 已接受回执的重放继续确认历史交付，不因取消失败而失效。
    agent
        .client
        .submit_result(&input, &result, &receipt)
        .await
        .unwrap();

    let database_hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let expected: String = test
        .database_name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(database_hex, expected);
    println!(
        "Cancellation: Assigned stopped before claim; Running Handler started=1 stopped=1; concurrent replay event=1 acknowledgement=1; late receipt=409; both restarted uncertain; receipt-first cancellation=409; database={}",
        test.database_name
    );
    drop(backend);
}

fn completed_result() -> AgentResult {
    AgentResult {
        status: ResultStatus::Submitted,
        summary: "业务停止后返回，不能再交付".to_owned(),
        artifacts: Vec::new(),
        usage: UsageSummary::default(),
    }
}

pub(super) struct TaskFixture {
    pub task: String,
    pub version: String,
}

/// 任务、计划和 Agent 均走 API；只把链上资金事实作为显式隔离夹具。
pub(super) async fn create_funded_task(
    test: &Harness,
    token: &str,
    agent: &TestAgent,
    key: &str,
) -> TaskFixture {
    create_funded_task_with_budget(test, token, agent, key, "10", "10").await
}

/// 步骤预留与模型预留分别计入总预算；模型专项显式给两者留出额度。
pub(super) async fn create_funded_task_with_budget(
    test: &Harness,
    token: &str,
    agent: &TestAgent,
    key: &str,
    task_budget: &str,
    step_budget: &str,
) -> TaskFixture {
    let created = json_response(
        test.http
            .post(format!("{}/api/v1/tasks", test.base))
            .bearer_auth(token)
            .header("Idempotency-Key", key)
            .json(
                &json!({"title":format!("执行专项 {key}"),"goal":"验证执行边界","budget_total":task_budget,
            "input_file_ids":[],"output_requirements":{"format":"text"}}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    let task = created["task_id"].as_str().unwrap().to_owned();
    let version = created["task_version_id"].as_str().unwrap().to_owned();
    let saved = test.http.post(format!("{}/api/v1/tasks/{task}/steps", test.base)).bearer_auth(token)
        .json(&json!({"task_version_id":version,"steps":[{"step_key":"work","title":"可停止业务",
            "description":"验证执行状态门","capability_key":"cancellation.dynamic","budget_limit":step_budget,"depends_on":[]}]}))
        .send().await.unwrap();
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);
    let steps: Value = json_response(
        test.http
            .get(format!("{}/api/v1/tasks/{task}/steps", test.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let evidence =
        json!({"source":"integration_fixture_only","state":{"milestones":[{"status":"Pending"}]}});
    sqlx::query("INSERT INTO chain_projections (task_version_id, chain_slot, chain_status, execution_allowed, execution_deadline, evidence_text, verified_at) VALUES (?, 1, 'FixtureOnly', 1, UNIX_TIMESTAMP(CURRENT_TIMESTAMP) + 3600, ?, CURRENT_TIMESTAMP)")
        .bind(&version).bind(evidence.to_string()).execute(&test.pool).await.unwrap();
    sqlx::query("INSERT INTO chain_step_bindings (step_id, task_version_id, milestone_index, agent_id, agent_version_id, beneficiary) VALUES (?, ?, 0, ?, ?, ?)")
        .bind(steps[0]["step_id"].as_str().unwrap()).bind(&version).bind(&agent.id).bind(&agent.version)
        .bind(bs58::encode(agent.key.verifying_key().to_bytes()).into_string()).execute(&test.pool).await.unwrap();
    sqlx::query("UPDATE tasks SET status = 'Funded' WHERE task_id = ?")
        .bind(&task)
        .execute(&test.pool)
        .await
        .unwrap();
    TaskFixture { task, version }
}

async fn cancel(
    test: &Harness,
    token: Option<&str>,
    execution: &str,
    version: &str,
    key: &str,
    reason: &str,
) -> Response {
    let request = test
        .http
        .post(format!(
            "{}/api/v1/executions/{execution}/cancel",
            test.base
        ))
        .header("Idempotency-Key", key)
        .json(&json!({"expected_task_version_id":version,"reason":reason}));
    let request = match token {
        Some(value) => request.bearer_auth(value),
        None => request,
    };
    request.send().await.unwrap()
}

/// 用持久状态判定停止：两个状态、空租约、单次事件与零交付必须同时满足。
async fn assert_cancelled(test: &Harness, execution: &str, failure: &str) {
    let state: (String, String, String, bool) = sqlx::query_as("SELECT e.status, e.failure_code, s.status, e.lease_expires_at IS NULL FROM execution_runs e JOIN task_steps s ON s.step_id = e.step_id WHERE e.execution_id = ?")
        .bind(execution).fetch_one(&test.pool).await.unwrap();
    assert_eq!(
        state,
        (
            "Unknown".to_owned(),
            failure.to_owned(),
            "Unknown".to_owned(),
            true
        )
    );
    let counts: (i64, i64, i64, i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM execution_events WHERE execution_id = ? AND event_type = 'cancellation_requested'), (SELECT COUNT(*) FROM execution_events WHERE execution_id = ? AND event_type = 'cancellation_acknowledged'), (SELECT COUNT(*) FROM execution_events WHERE execution_id = ? AND event_type = 'agent_result_submitted'), (SELECT COUNT(*) FROM artifacts WHERE execution_id = ?), (SELECT COUNT(*) FROM audit_events WHERE resource_id = ? AND action_code = 'execution_cancellation_requested')")
        .bind(execution).bind(execution).bind(execution).bind(execution).bind(execution)
        .fetch_one(&test.pool).await.unwrap();
    assert_eq!(counts, (1, 1, 0, 0, 1), "取消重放不重复记事件、审计或交付");
    let executions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution_runs WHERE step_id = (SELECT step_id FROM execution_runs WHERE execution_id = ?)")
        .bind(execution).fetch_one(&test.pool).await.unwrap();
    assert_eq!(executions, 1, "待核对步骤不能自动重建执行");
}
