//! 平台文件闭环：登录、MySQL 权限、断线跨进程恢复、SDK 内容核验与租约拒绝。
#[path = "agent_collaboration/mod.rs"]
mod collaboration;
mod support;

use std::{format, io::Write, net::TcpStream, time::Duration, vec};

use platform_agent_sdk::{AgentClient, FileGrant};
use reqwest::StatusCode;
use serde_json::json;
use sha2::{Digest, Sha256};
use support::{Harness, json_response};

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL 后运行；创建独立数据库并保留证据"]
async fn wallet_task_file_resume_and_agent_delivery() {
    // 先创建隔离登录和任务，再在传输中断后重启后端，使用原键和真实文件内容验续传。
    let test = Harness::new().await;
    let mut backend = test.start_backend().await;
    let owner = test.login().await;
    let other = test.login().await;
    let token = owner["token"].as_str().unwrap();
    let task = json_response(
        test.http
            .post(format!("{}/api/v1/tasks", test.base))
            .bearer_auth(token)
            .header("Idempotency-Key", "integration-task-create")
            .json(
                &json!({"title":"文件恢复联调","goal":"验证原文件可以恢复并交给 Agent",
            "budget_total":"100","input_file_ids":[],"output_requirements":{"format":"text"}}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    let task_id = task["task_id"].as_str().unwrap();
    let version = task["task_version_id"].as_str().unwrap();
    let upload_path =
        format!("/api/v1/tasks/{task_id}/files?filename=input.txt&content_type=text%2Fplain");
    let key = "integration-upload-resume-original";
    let content = "用于检查中文内容和断点恢复。\n".repeat(40000).into_bytes();
    let expected_sha = format!("{:x}", Sha256::digest(&content));

    // 不给权限就不能上传；没有认证时也不能进入业务流程。
    for (credential, status) in [
        (None, StatusCode::UNAUTHORIZED),
        (
            Some(other["token"].as_str().unwrap()),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let request = test
            .http
            .post(format!("{}{upload_path}", test.base))
            .header("Idempotency-Key", key)
            .body("denied");
        let request = if let Some(token) = credential {
            request.bearer_auth(token)
        } else {
            request
        };
        assert_eq!(request.send().await.unwrap().status(), status);
    }

    // 用与后端一致的归属/元信息找到待上传身份，真实请求随后复用这个上传键。
    let created = json_response(test.http.post(format!("{}/api/v1/files", test.file_base))
        .bearer_auth(&test.file_token).header("Idempotency-Key", key)
        .json(&json!({"owner_id":owner["user_id"],"task_id":task_id,"filename":"input.txt","content_type":"text/plain"}))
        .send().await.unwrap()).await;
    let file_id = created["file_id"].as_str().unwrap();
    // 声明完整长度却只写一块多一点，强制断线，不能把半个文件标为完成。
    let mut socket = TcpStream::connect(test.base.trim_start_matches("http://")).unwrap();
    socket.write_all(format!("POST {upload_path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nIdempotency-Key: {key}\r\nContent-Length: {}\r\n\r\n", content.len()).as_bytes()).unwrap();
    socket.write_all(&content[..256 * 1024 + 13]).unwrap();
    let progress_url = format!(
        "{}/api/v1/files/{file_id}/upload?include_prefix_digest=true",
        test.file_base
    );
    let mut offset = 0;
    for _ in 0..100 {
        let progress = json_response(
            test.http
                .get(&progress_url)
                .bearer_auth(&test.file_token)
                .send()
                .await
                .unwrap(),
        )
        .await;
        offset = progress["offset_bytes"].as_u64().unwrap();
        if offset >= 256 * 1024 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(offset, 256 * 1024);
    drop(socket);
    drop(backend);
    backend = test.start_backend().await;
    let partial = json_response(
        test.http
            .get(format!("{}/api/v1/files/{file_id}", test.file_base))
            .bearer_auth(&test.file_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(partial["file_state"], "uploading");

    // 新后端从持久会话恢复；错误前缀必须拒绝，原文件才能继续。
    let rejected = test
        .http
        .post(format!("{}{upload_path}", test.base))
        .bearer_auth(token)
        .header("Idempotency-Key", key)
        .body(vec![0_u8; content.len()])
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    let upload = || {
        test.http
            .post(format!("{}{upload_path}", test.base))
            .bearer_auth(token)
            .header("Idempotency-Key", key)
            .body(content.clone())
    };
    let uploaded = json_response(upload().send().await.unwrap()).await;
    assert_eq!(uploaded["file_id"], file_id);
    assert_eq!(uploaded["sha256"], expected_sha);
    let replay = json_response(upload().send().await.unwrap()).await;
    assert_eq!(replay["file_id"], file_id);
    let grant_path = format!("{}/api/v1/tasks/{task_id}/files/{file_id}/grant", test.base);
    assert_eq!(
        test.http
            .post(&grant_path)
            .bearer_auth(other["token"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let grant: FileGrant = serde_json::from_value(
        json_response(
            test.http
                .post(&grant_path)
                .bearer_auth(token)
                .send()
                .await
                .unwrap(),
        )
        .await,
    )
    .unwrap();
    // 用 SDK 的真实下载/摘要逻辑读取授权文件，而不是只检查服务端响应字段。
    let sdk = AgentClient::new(
        &test.base,
        "test-reader",
        "unused",
        "integration.agent-platform.local",
    )
    .unwrap();
    assert_eq!(
        sdk.file_client()
            .read_text(&grant)
            .await
            .unwrap()
            .as_bytes(),
        content
    );
    let mut changed = grant.clone();
    changed.sha256 = "0".repeat(64);
    assert!(sdk.file_client().read_text(&changed).await.is_err());

    check_agent_delivery(&test, token, task_id, version).await;
    let completed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM platform_schema_migrations WHERE status = 'completed'",
    )
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(completed, 8);
    println!(
        "8 migrations replayed; wallet login; denied foreign task; backend restarted at {offset} bytes; same file restored; SDK verified download; database={}",
        test.database_name
    );
    drop(backend);
}

async fn check_agent_delivery(test: &Harness, owner_token: &str, task: &str, version: &str) {
    // 此夹具只准备文件交付所需的运行中执行，不冒充已通过链上资助/调度。
    let agent = json_response(
        test.http
            .post(format!("{}/api/v1/agents", test.base))
            .bearer_auth(&test.admin_token)
            .header("Idempotency-Key", "integration-file-agent-register")
            .json(
                &json!({"name":"文件交付测试 Agent","endpoint":"http://127.0.0.1:9999",
            "public_key":"01".repeat(32),"version_label":"1.0",
            "capabilities":[{"capability_key":"report"}]}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    let agent_id = agent["agent_id"].as_str().unwrap();
    let agent_version = agent["current_version_id"].as_str().unwrap();
    let issued = json_response(
        test.http
            .post(format!("{}/api/v1/agents/{agent_id}/tokens", test.base))
            .bearer_auth(&test.admin_token)
            .send()
            .await
            .unwrap(),
    )
    .await;
    sqlx::query("UPDATE tasks SET status = 'Running' WHERE task_id = ?")
        .bind(task)
        .execute(&test.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO task_steps (step_id, task_id, task_version_id, step_key, title, status, assigned_agent_id, assigned_agent_version_id, created_at, updated_at, version_no) VALUES ('file-step', ?, ?, 'report', '文件交付', 'Running', ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
        .bind(task).bind(version).bind(agent_id).bind(agent_version).execute(&test.pool).await.unwrap();
    sqlx::query("INSERT INTO execution_runs (execution_id, task_id, task_version_id, step_id, agent_id, agent_version_id, attempt, status, lease_expires_at, created_at, updated_at, version_no) VALUES ('file-run', ?, ?, 'file-step', ?, ?, 1, 'Running', DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 10 MINUTE), CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
        .bind(task).bind(version).bind(agent_id).bind(agent_version).execute(&test.pool).await.unwrap();
    let client = AgentClient::new(
        &test.base,
        agent_id,
        issued["token"].as_str().unwrap(),
        "integration.agent-platform.local",
    )
    .unwrap()
    .with_agent_version_id(agent_version)
    .unwrap();
    let files = client.file_client();
    let artifact = files
        .upload_bytes(
            "file-run",
            "report.txt",
            "text/plain",
            "Agent 交付内容".as_bytes().to_vec(),
        )
        .await
        .unwrap();
    let replay = files
        .upload_bytes(
            "file-run",
            "report.txt",
            "text/plain",
            "Agent 交付内容".as_bytes().to_vec(),
        )
        .await
        .unwrap();
    assert_eq!(artifact.file_id, replay.file_id);
    let grant: FileGrant = serde_json::from_value(
        json_response(
            test.http
                .post(format!(
                    "{}/api/v1/tasks/{task}/files/{}/grant",
                    test.base, artifact.file_id
                ))
                .bearer_auth(owner_token)
                .send()
                .await
                .unwrap(),
        )
        .await,
    )
    .unwrap();
    assert_eq!(files.read_text(&grant).await.unwrap(), "Agent 交付内容");
    let wrong_version = client
        .clone()
        .with_agent_version_id("other-version")
        .unwrap();
    let wrong = wrong_version
        .file_client()
        .upload_bytes(
            "file-run",
            "wrong-version.txt",
            "text/plain",
            b"denied".to_vec(),
        )
        .await;
    assert_conflict(wrong, "错误 Agent 版本");
    // 已过期的执行不能继续创建新产物，这是文件交付的业务状态门。
    sqlx::query("UPDATE execution_runs SET lease_expires_at = DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 1 SECOND) WHERE execution_id = 'file-run'")
        .execute(&test.pool).await.unwrap();
    assert_conflict(
        files
            .upload_bytes("file-run", "late.txt", "text/plain", b"late".to_vec())
            .await,
        "过期租约",
    );
    sqlx::query("UPDATE execution_runs SET lease_expires_at = DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 10 MINUTE) WHERE execution_id = 'file-run'")
        .execute(&test.pool).await.unwrap();
    // 权限在开始时有效，但正文尚未完成时用户取消；收尾复核必须拒绝返回产物。
    let racing_key = "integration-delivery-cancel-race";
    let created = json_response(test.http.post(format!("{}/api/v1/files", test.file_base))
        .bearer_auth(&test.file_token).header("Idempotency-Key", racing_key)
        .json(&json!({"owner_id":agent_id,"task_id":task,"filename":"racing.txt","content_type":"text/plain"}))
        .send().await.unwrap()).await;
    let mut socket = TcpStream::connect(test.base.trim_start_matches("http://")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let agent_token = issued["token"].as_str().unwrap();
    socket.write_all(format!("POST /api/v1/executions/file-run/files?filename=racing.txt&content_type=text%2Fplain HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAuthorization: Bearer {agent_token}\r\nX-Agent-Version-Id: {agent_version}\r\nIdempotency-Key: {racing_key}\r\nContent-Length: 262145\r\n\r\n").as_bytes()).unwrap();
    socket.write_all(&vec![91_u8; 262144]).unwrap();
    let mut written = 0;
    for _ in 0..100 {
        let progress = json_response(
            test.http
                .get(format!(
                    "{}/api/v1/files/{}/upload",
                    test.file_base,
                    created["file_id"].as_str().unwrap()
                ))
                .bearer_auth(&test.file_token)
                .send()
                .await
                .unwrap(),
        )
        .await;
        written = progress["offset_bytes"].as_u64().unwrap();
        if written == 262144 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        written, 262144,
        "取消前必须证明请求已通过入口检查并写入一块"
    );
    let cancelled = test
        .http
        .post(format!("{}/api/v1/executions/file-run/cancel", test.base))
        .bearer_auth(owner_token)
        .header("Idempotency-Key", "integration-cancel-during-upload")
        .json(&json!({"expected_task_version_id":version,"reason":"联调取消上传"}))
        .send()
        .await
        .unwrap();
    assert_eq!(cancelled.status(), StatusCode::ACCEPTED);
    socket.write_all(&[92]).unwrap();
    // 阻塞读取移到专用线程，文件服务的异步任务仍能继续收尾。
    let response = tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut bytes = String::new();
        socket.read_to_string(&mut bytes).unwrap();
        bytes
    })
    .await
    .unwrap();
    assert!(
        response.starts_with("HTTP/1.1 409"),
        "取消后的上传收尾必须返回 409：{response}"
    );
    assert_conflict(
        files
            .upload_bytes("file-run", "cancelled.txt", "text/plain", b"late".to_vec())
            .await,
        "已请求取消",
    );
    println!(
        "Agent upload replay verified; wrong version and expired lease rejected; cancellation during streaming rejected at completion"
    );
}

fn assert_conflict(
    result: Result<platform_agent_sdk::ArtifactRef, platform_agent_sdk::AgentError>,
    reason: &str,
) {
    assert!(
        std::matches!(
            result,
            Err(platform_agent_sdk::AgentError::Http {
                status: StatusCode::CONFLICT,
                ..
            })
        ),
        "{reason} 必须按业务冲突拒绝，不能用任意网络错误冒充通过：{result:?}"
    );
}
