//! 人工核对后新代次读取真实检查点：执行签名换身份，业务进度只在相同输入下继续。
use std::{
    format, matches,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use platform_agent_runtime::AgentRuntime;
use platform_agent_sdk::{
    AgentContext, AgentError, AgentHandler, AgentResult, ResultStatus, SignedReceipt, TaskInput,
    UsageSummary, async_trait,
};
use platform_backend::execution::{self, ExpiryOutcome};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{
    Harness, RunningAgent, TestAgent, cancellation::create_funded_task, dispatch, json_response,
    wait_delivered, wait_journal_status,
};

/// 第一代次完成第一项后落进度；新代次只经 resume 完成第二项，旧副作用不得重做。
struct CheckpointHandler {
    effects: Arc<Mutex<Vec<u32>>>,
    started: mpsc::UnboundedSender<TaskInput>,
    resumed: mpsc::UnboundedSender<TaskInput>,
}

#[async_trait]
impl AgentHandler for CheckpointHandler {
    async fn handle(
        &self,
        task: TaskInput,
        context: AgentContext,
    ) -> Result<AgentResult, AgentError> {
        assert_eq!(task.attempt, 1, "新代次必须走 resume，不能从头调用 handle");
        self.effects.lock().unwrap().push(1);
        context
            .checkpoints
            .save(json!({"next_item":2,"completed":[1]}))
            .await?;
        self.started.send(task).unwrap();
        std::future::pending().await
    }

    async fn resume(
        &self,
        task: TaskInput,
        context: AgentContext,
        checkpoint: Value,
    ) -> Result<AgentResult, AgentError> {
        assert_eq!(task.attempt, 2);
        assert_eq!(checkpoint, json!({"next_item":2,"completed":[1]}));
        assert_eq!(*self.effects.lock().unwrap(), [1]);
        self.effects.lock().unwrap().push(2);
        context
            .checkpoints
            .save(json!({"next_item":3,"completed":[1,2]}))
            .await?;
        let artifact = context
            .files
            .upload_bytes(
                &task.execution_id,
                "resumed.txt",
                "text/plain",
                b"items=1,2; each once".to_vec(),
            )
            .await?;
        self.resumed.send(task).unwrap();
        Ok(AgentResult {
            status: ResultStatus::Submitted,
            summary: "从第二项恢复交付".to_owned(),
            artifacts: std::vec![artifact],
            usage: UsageSummary::default(),
        })
    }
}

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；检查点专项使用资金/过期时间夹具，不连接链或模型"]
async fn agent_checkpoint_resumes_new_attempt_after_manual_verification() {
    // 先在旧代次产生并保存进度，再经人工恢复创建新代次，检查已完成副作用不重做。
    let test = Harness::new().await;
    let mut backend = test.start_backend().await;
    let owner = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let agent = TestAgent::register(&test, "cancellation.dynamic").await;
    let task = create_funded_task(&test, token, &agent, "checkpoint-recovery").await;
    let execution = dispatch(&test, &task.task).await;
    let effects = Arc::new(Mutex::new(Vec::new()));
    let (started, mut starts) = mpsc::unbounded_channel();
    let (resumed, mut resumes) = mpsc::unbounded_channel();
    let journal = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("target/platform-file-e2e")
        .join(&test.database_name)
        .join("checkpoint-runtime.sqlite");
    let open_runtime = || {
        AgentRuntime::open(
            agent.client.clone(),
            CheckpointHandler {
                effects: effects.clone(),
                started: started.clone(),
                resumed: resumed.clone(),
            },
            agent.key.clone(),
            &journal,
        )
    };
    let runtime = RunningAgent(tokio::spawn(
        open_runtime()
            .await
            .unwrap()
            .with_poll_interval(Duration::from_millis(50))
            .run(),
    ));
    let first = tokio::time::timeout(Duration::from_secs(10), starts.recv())
        .await
        .unwrap()
        .unwrap();
    wait_journal_status(&runtime, &journal, &execution, "running").await;
    runtime.stop().await;
    drop(backend);
    backend = test.start_backend().await;

    // 只把时钟条件移到过去，Unknown 状态必须由生产 expire_one 事务产生。
    sqlx::query("UPDATE execution_runs SET lease_expires_at = DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 1 SECOND) WHERE execution_id = ?")
        .bind(&execution).execute(&test.pool).await.unwrap();
    match execution::expire_one(&test.database()).await.unwrap() {
        ExpiryOutcome::MarkedUnknown { execution_id } => assert_eq!(execution_id, execution),
        ExpiryOutcome::NoExpiredExecution => panic!("生产扫描必须冻结已过期执行"),
    }
    let retry_url = format!("{}/api/v1/executions/{execution}/retry", test.base);
    let request = |attempt, safe| {
        test.http
            .post(&retry_url)
            .bearer_auth(token)
            .header("Idempotency-Key", "manual-checkpoint-retry")
            .json(
                &json!({"expected_attempt":attempt,"side_effects_verified_safe":safe,
            "evidence":"本地确定性对照确认第一项仅执行一次，允许从已保存第二项继续"}),
            )
    };
    assert_eq!(
        request(1, false).send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(99, true).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(1, true).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(1, true).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let next = dispatch(&test, &task.task).await;
    assert_ne!(next, execution);
    let runtime = RunningAgent(tokio::spawn(
        open_runtime()
            .await
            .unwrap()
            .with_poll_interval(Duration::from_millis(50))
            .run(),
    ));
    let second = tokio::time::timeout(Duration::from_secs(10), resumes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.execution_id, next);
    second.validate_input().unwrap();
    assert_ne!(
        first.input_sha256, second.input_sha256,
        "新执行的签名输入必须不同"
    );
    assert_eq!(
        first.manifest().checkpoint_sha256().unwrap(),
        second.manifest().checkpoint_sha256().unwrap()
    );
    wait_delivered(&runtime, &journal, &next).await;
    runtime.stop().await;
    assert_eq!(
        *effects.lock().unwrap(),
        [1, 2],
        "第一项只发生一次，恢复只做第二项"
    );
    assert!(starts.try_recv().is_err(), "新代次不能调用 handle");
    let old_result = AgentResult {
        status: ResultStatus::Submitted,
        summary: "迟到旧执行".to_owned(),
        artifacts: Vec::new(),
        usage: UsageSummary::default(),
    };
    let signature = SignedReceipt::sign(&first, &old_result, &agent.key).unwrap();
    assert!(matches!(
        agent
            .client
            .submit_result(&first, &old_result, &signature)
            .await
            .unwrap_err(),
        AgentError::Http {
            status: StatusCode::CONFLICT,
            ..
        }
    ));
    let runs: Vec<(i32, String)> = sqlx::query_as(
        "SELECT attempt, status FROM execution_runs WHERE task_id = ? ORDER BY attempt",
    )
    .bind(&task.task)
    .fetch_all(&test.pool)
    .await
    .unwrap();
    assert_eq!(
        runs,
        [(1, "Superseded".to_owned()), (2, "Submitted".to_owned())]
    );
    let audits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE resource_id = ? AND action_code = 'execution_retry_authorized'")
        .bind(&execution).fetch_one(&test.pool).await.unwrap();
    assert_eq!(audits, 1);
    let artifacts = json_response(
        test.http
            .get(format!(
                "{}/api/v1/tasks/{}/artifacts",
                test.base, task.task
            ))
            .bearer_auth(token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(artifacts.as_array().unwrap().len(), 1);
    let reviewed = test
        .http
        .post(format!("{}/api/v1/tasks/{}/review", test.base, task.task))
        .bearer_auth(token)
        .header("Idempotency-Key", "checkpoint-review")
        .json(
            &json!({"task_version_id":task.version,"expected_review_count":0,"decision":"approve",
            "artifact_ids":[artifacts[0]["artifact_id"]],"feedback":"恢复后两项各执行一次"}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(reviewed.status(), StatusCode::NO_CONTENT);
    let status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE task_id = ?")
        .bind(&task.task)
        .fetch_one(&test.pool)
        .await
        .unwrap();
    assert_eq!(status, "Completed");
    let actual: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let expected: String = test
        .database_name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(actual, expected);
    println!(
        "Checkpoint: real digests changed across attempts; business digest same; backend/runtime restarted; manual retry audit=1; handle=1 resume=1 effects=[1,2]; old receipt=409; Completed; database={}",
        test.database_name
    );
    drop(backend);
}
