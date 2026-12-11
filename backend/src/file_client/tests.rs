//! 上传代理的故障服务：记录服务端实际接收的字节，不能只断言请求成功。
use std::{format, matches, sync::Arc, time::Duration, vec};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, sync::Mutex, task::JoinHandle};

use super::FileServiceClient;

const FILE_ID: &str = "file_0123456789abcdef0123456789abcdef";
const SESSION_ID: &str = "upload_0123456789abcdef0123456789abcdef";

#[derive(Clone, Copy)]
enum Fault {
    None,
    PartialWrite,
    PartialWriteBadRequest,
    BadRequest,
    FullWrite,
    InvalidProgress,
    Forbidden,
    AlwaysUnavailable,
    ProgressUnavailable,
    CompletionResponseLost,
    CrossRequestResume,
    WrongDigest,
}

struct Received {
    fault: Fault,
    bytes: Vec<u8>,
    offsets: Vec<u64>,
    creates: usize,
    create_keys: Vec<String>,
    progress_queries: usize,
    completions: usize,
    largest_request: usize,
}

/// 每个测试使用独立端口；离开作用域即结束测试服务器，不影响已运行服务。
struct TestServer {
    client: FileServiceClient,
    received: Arc<Mutex<Received>>,
    task: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    async fn start(fault: Fault) -> Self {
        let received = Arc::new(Mutex::new(Received {
            fault,
            bytes: Vec::new(),
            offsets: Vec::new(),
            creates: 0,
            create_keys: Vec::new(),
            progress_queries: 0,
            completions: 0,
            largest_request: 0,
        }));
        let app = Router::new()
            .route("/api/v1/files", post(create))
            .route("/api/v1/files/{file_id}/content", put(append))
            .route("/api/v1/files/{file_id}/upload", get(progress))
            .route("/api/v1/files/{file_id}/complete", post(complete))
            .with_state(received.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = FileServiceClient {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
            base,
            token: "test-file-service-token".to_owned(),
        };
        Self {
            client,
            received,
            task,
        }
    }

    async fn upload(
        &self,
        bytes: Vec<u8>,
    ) -> Result<platform_agent_sdk::ArtifactRef, crate::service::ServiceError> {
        self.upload_with_key(bytes, "test-upload-idempotency-key")
            .await
    }

    async fn upload_with_key(
        &self,
        bytes: Vec<u8>,
        idempotency_key: &str,
    ) -> Result<platform_agent_sdk::ArtifactRef, crate::service::ServiceError> {
        self.client
            .upload_stream(
                "task_test",
                "user_test",
                "测试.txt",
                "text/plain",
                idempotency_key,
                Body::from(bytes),
            )
            .await
    }
}

async fn create(State(state): State<Arc<Mutex<Received>>>, headers: HeaderMap) -> Json<Value> {
    let mut received = state.lock().await;
    received.creates += 1;
    received
        .create_keys
        .push(headers["idempotency-key"].to_str().unwrap().to_owned());
    Json(json!({"file_id": FILE_ID, "upload_session_id": SESSION_ID, "status": "uploading"}))
}

async fn append(
    State(state): State<Arc<Mutex<Received>>>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    assert_eq!(headers["authorization"], "Bearer test-file-service-token");
    let offset: u64 = headers["Upload-Offset"].to_str().unwrap().parse().unwrap();
    let mut received = state.lock().await;
    received.offsets.push(offset);
    received.largest_request = received.largest_request.max(body.len());
    if matches!(received.fault, Fault::Forbidden) {
        return StatusCode::FORBIDDEN;
    }
    if matches!(received.fault, Fault::BadRequest) {
        return StatusCode::BAD_REQUEST;
    }
    if matches!(
        received.fault,
        Fault::AlwaysUnavailable | Fault::ProgressUnavailable
    ) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if matches!(received.fault, Fault::CrossRequestResume) && received.creates == 1 {
        // 第一次逻辑请求只落下前三字节；请求重试前的其余分块持续失败。
        if offset == 0 && received.bytes.is_empty() {
            received.bytes.extend_from_slice(&body[..body.len().min(3)]);
        }
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if offset != received.bytes.len() as u64 {
        return StatusCode::CONFLICT;
    }
    // 第一次只落部分字节再报错，模拟服务器写入后断线；后续请求必须从实际偏移继续。
    if received.offsets.len() == 1
        && matches!(
            received.fault,
            Fault::PartialWrite | Fault::PartialWriteBadRequest | Fault::InvalidProgress
        )
    {
        received.bytes.extend_from_slice(&body[..body.len().min(3)]);
        if matches!(received.fault, Fault::PartialWriteBadRequest) {
            return StatusCode::BAD_REQUEST;
        }
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    received.bytes.extend_from_slice(&body);
    if received.offsets.len() == 1 && matches!(received.fault, Fault::FullWrite) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    StatusCode::NO_CONTENT
}

async fn progress(State(state): State<Arc<Mutex<Received>>>) -> Result<Json<Value>, StatusCode> {
    let mut received = state.lock().await;
    received.progress_queries += 1;
    if matches!(received.fault, Fault::ProgressUnavailable) {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let offset =
        if matches!(received.fault, Fault::InvalidProgress) && received.progress_queries > 1 {
            u64::MAX
        } else {
            received.bytes.len() as u64
        };
    Ok(Json(
        json!({"file_id": FILE_ID, "upload_session_id": SESSION_ID, "status": "open", "offset_bytes": offset, "prefix_sha256": format!("{:x}", Sha256::digest(&received.bytes))}),
    ))
}

async fn complete(State(state): State<Arc<Mutex<Received>>>) -> Result<Json<Value>, StatusCode> {
    let mut received = state.lock().await;
    received.completions += 1;
    if received.completions == 1 && matches!(received.fault, Fault::CompletionResponseLost) {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let sha256 = if matches!(received.fault, Fault::WrongDigest) {
        "0".repeat(64)
    } else {
        format!("{:x}", Sha256::digest(&received.bytes))
    };
    Ok(Json(json!({"sha256": sha256, "record": {
        "file_id": FILE_ID, "sha256": sha256, "size_bytes": received.bytes.len(),
        "safe_display_name": "测试.txt", "file_state": "available", "object_state": "present",
        "task_id": "task_test", "owner_id": "user_test"
    }})))
}

#[tokio::test]
async fn partial_write_is_resumed_without_duplicate_bytes() {
    // 服务器先落部分字节再报错，检查代理查询偏移后只补剩余内容。
    let server = TestServer::start(Fault::PartialWrite).await;
    let content = b"resume this file".to_vec();
    let result = server
        .upload(content.clone())
        .await
        .expect("部分写入后应按服务器偏移续传");
    let received = server.received.lock().await;
    assert_eq!(received.bytes, content);
    assert_eq!(received.offsets, vec![0, 3]);
    // 每次上传开始都会先查询真实偏移，确认是否存在可恢复的旧会话。
    assert_eq!(received.progress_queries, 2);
    assert_eq!(received.creates, 1);
    assert_eq!(result.file_id, FILE_ID);
}

#[tokio::test]
async fn lost_full_write_response_does_not_append_again() {
    // 完整块已落盘但响应丢失，恢复必须依据偏移确认成功，不能把整块写第二遍。
    let server = TestServer::start(Fault::FullWrite).await;
    let content = b"already received".to_vec();
    server.upload(content.clone()).await.unwrap();
    let received = server.received.lock().await;
    assert_eq!(received.bytes, content);
    assert_eq!(received.offsets, vec![0]);
    // 第一次查询用于确认会话，第二次查询用于确认完整写入后的真实偏移。
    assert_eq!(received.progress_queries, 2);
}

#[tokio::test]
async fn progress_outside_current_chunk_stops_without_completing() {
    let server = TestServer::start(Fault::InvalidProgress).await;
    assert!(server.upload(b"must not skip".to_vec()).await.is_err());
    let received = server.received.lock().await;
    assert_eq!(received.completions, 0);
    assert_eq!(received.offsets, vec![0]);
}

#[tokio::test]
async fn authorization_failure_is_not_retried() {
    let server = TestServer::start(Fault::Forbidden).await;
    assert!(server.upload(b"private".to_vec()).await.is_err());
    let received = server.received.lock().await;
    assert_eq!(received.offsets, vec![0]);
    // 即使后续写入被拒绝，上传开始时仍需要先读取会话状态。
    assert_eq!(received.progress_queries, 1);
    assert_eq!(received.completions, 0);
}

#[tokio::test]
async fn repeated_unavailability_has_a_bounded_retry_budget() {
    let server = TestServer::start(Fault::AlwaysUnavailable).await;
    assert!(server.upload(b"bounded retries".to_vec()).await.is_err());
    let received = server.received.lock().await;
    assert_eq!(received.offsets, vec![0, 0, 0]);
    assert_eq!(received.progress_queries, 4);
    assert_eq!(received.creates, 1);
    assert_eq!(received.completions, 0);
}

#[tokio::test]
async fn unknown_progress_retries_queries_without_resending_content() {
    // 进度不可知时只重查状态，用实际接收字节证明没有盲目重发正文。
    let server = TestServer::start(Fault::ProgressUnavailable).await;
    assert!(server.upload(b"unknown progress".to_vec()).await.is_err());
    let received = server.received.lock().await;
    // 初始进度查询连续失败时，不应发送任何文件内容。
    assert!(received.offsets.is_empty());
    assert_eq!(received.progress_queries, 3);
    assert_eq!(received.completions, 0);
}

#[tokio::test]
async fn completion_response_can_be_retrieved_without_reuploading() {
    let server = TestServer::start(Fault::CompletionResponseLost).await;
    server.upload(b"complete once".to_vec()).await.unwrap();
    let received = server.received.lock().await;
    assert_eq!(received.completions, 2);
    assert_eq!(received.offsets, vec![0]);
    assert_eq!(received.creates, 1);
}

#[tokio::test]
async fn wrong_completed_digest_is_rejected() {
    let server = TestServer::start(Fault::WrongDigest).await;
    assert!(server.upload(b"verify these bytes".to_vec()).await.is_err());
}

#[tokio::test]
async fn large_frame_is_split_and_its_bytes_are_preserved() {
    let server = TestServer::start(Fault::None).await;
    let content: Vec<u8> = (0..super::upload::CHUNK_BYTES * 3 + 7)
        .map(|i| (i % 251) as u8)
        .collect();
    server.upload(content.clone()).await.unwrap();
    let received = server.received.lock().await;
    assert_eq!(received.bytes, content);
    assert_eq!(received.offsets.len(), 4);
    assert_eq!(received.largest_request, super::upload::CHUNK_BYTES);
}

#[tokio::test]
async fn empty_file_completes_without_content_requests() {
    let server = TestServer::start(Fault::None).await;
    server.upload(Vec::new()).await.unwrap();
    let received = server.received.lock().await;
    assert!(received.offsets.is_empty());
    assert_eq!(received.completions, 1);
}

#[tokio::test]
async fn file_server_stream_read_error_resumes_only_if_progress_advanced() {
    let server = TestServer::start(Fault::PartialWriteBadRequest).await;
    let content = b"partial stream read".to_vec();
    server.upload(content.clone()).await.unwrap();
    let received = server.received.lock().await;
    assert_eq!(received.bytes, content);
    // 同一个请求内只发送初始块和从已确认偏移 3 开始的剩余部分。
    assert_eq!(received.offsets, vec![0, 3]);
}

#[tokio::test]
async fn interrupted_proxy_request_resumes_with_same_key_after_new_request() {
    let server = TestServer::start(Fault::CrossRequestResume).await;
    let content = b"resume across requests".to_vec();
    let key = "stable-upload-key-0123456789";
    assert!(server.upload_with_key(content.clone(), key).await.is_err());
    {
        let received = server.received.lock().await;
        assert_eq!(received.bytes, content[..3]);
        assert_eq!(received.creates, 1);
    }

    server
        .upload_with_key(content.clone(), key)
        .await
        .expect("同一内容和幂等键应从服务端偏移续传");
    let received = server.received.lock().await;
    assert_eq!(received.bytes, content);
    // 第一次请求内部进行了两次安全重试；新请求复用原会话，从偏移 3 续传。
    assert_eq!(received.offsets, vec![0, 3, 3, 3]);
    assert_eq!(received.create_keys, vec![key, key]);
    assert_eq!(received.completions, 1);
}

#[tokio::test]
async fn changed_prefix_is_rejected_before_cross_request_append() {
    // 同键换文件必须在追加前被拒绝，防止把两个不同正文拼成一个对象。
    let server = TestServer::start(Fault::CrossRequestResume).await;
    let key = "stable-upload-key-0123456789";
    assert!(
        server
            .upload_with_key(b"original body".to_vec(), key)
            .await
            .is_err()
    );
    assert!(
        server
            .upload_with_key(b"changed body".to_vec(), key)
            .await
            .is_err()
    );
    let received = server.received.lock().await;
    assert_eq!(received.bytes, b"ori");
    assert_eq!(received.offsets, vec![0, 3, 3]);
    assert_eq!(received.completions, 0);
}

#[tokio::test]
async fn rejected_content_without_progress_is_not_retried() {
    let server = TestServer::start(Fault::BadRequest).await;
    assert!(server.upload(b"invalid content".to_vec()).await.is_err());
    let received = server.received.lock().await;
    assert_eq!(received.offsets, vec![0]);
    assert_eq!(received.progress_queries, 2);
    assert_eq!(received.completions, 0);
}

#[tokio::test]
async fn broken_caller_stream_is_never_completed_as_an_empty_file() {
    let server = TestServer::start(Fault::None).await;
    // Limited 明确产生读取错误，用来区分“空文件正常结束”和“调用方流损坏”。
    let body = Body::new(http_body_util::Limited::new(
        http_body_util::Full::new(Bytes::from_static(b"too long")),
        1,
    ));
    assert!(
        server
            .client
            .upload_stream(
                "task_test",
                "user_test",
                "bad.txt",
                "text/plain",
                "broken-stream-idempotency-012345",
                body,
            )
            .await
            .is_err()
    );
    let received = server.received.lock().await;
    assert!(received.offsets.is_empty());
    assert_eq!(received.completions, 0);
}

/// 用真实文件服务/SQLite/磁盘对象验证协议；只丢已写完请求的响应，不改存储实现。
#[tokio::test]
async fn real_file_service_upload_download_survives_lost_responses() {
    // 使用真实文件服务和磁盘对象，经故障代理丢响应，最终下载内容与原字节比较。
    use axum::{
        extract::Request,
        middleware::{self, Next},
        response::{IntoResponse, Response},
    };
    use platform_file_server::{config::Config, storage::FileStore};
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicBool, Ordering},
    };

    #[derive(Clone)]
    struct DropResponses {
        content: Arc<AtomicBool>,
        complete: Arc<AtomicBool>,
    }

    async fn lose_response(
        State(fault): State<DropResponses>,
        request: Request,
        next: Next,
    ) -> Response {
        let content = request.uri().path().ends_with("/content");
        let complete = request.uri().path().ends_with("/complete");
        let response = next.run(request).await;
        let discard = response.status().is_success()
            && ((content && fault.content.swap(false, Ordering::SeqCst))
                || (complete && fault.complete.swap(false, Ordering::SeqCst)));
        if discard {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        } else {
            response
        }
    }

    // 每次构造独立测试库，绝不使用 FILE_SERVER_DATABASE 或现有服务数据目录。
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../target/file-client-tests")
        .join(uuid::Uuid::new_v4().to_string());
    let database_path = root.join("files.sqlite");
    let objects_root = root.join("objects");
    let store = FileStore::open(&database_path, &objects_root, 2 * 1024 * 1024, None)
        .await
        .unwrap();
    let config = Config {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        database_path,
        objects_root,
        web_root: root.join("web"),
        max_upload_bytes: 2 * 1024 * 1024,
        max_storage_bytes: None,
        admin_token: Some("test-file-service-token".to_owned()),
    };
    let fault = DropResponses {
        content: Arc::new(AtomicBool::new(true)),
        complete: Arc::new(AtomicBool::new(true)),
    };
    let router = platform_file_server::http::router(store.clone(), config)
        .layer(middleware::from_fn_with_state(fault, lose_response));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = FileServiceClient {
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap(),
        base: format!("http://{}", listener.local_addr().unwrap())
            .parse()
            .unwrap(),
        token: "test-file-service-token".to_owned(),
    };
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let server = TestServer {
        client,
        received: Arc::new(Mutex::new(Received {
            fault: Fault::None,
            bytes: Vec::new(),
            offsets: Vec::new(),
            creates: 0,
            create_keys: Vec::new(),
            progress_queries: 0,
            completions: 0,
            largest_request: 0,
        })),
        task,
    };
    let content: Vec<u8> = (0..super::upload::CHUNK_BYTES + 11)
        .map(|i| (i % 239) as u8)
        .collect();
    let artifact = server.upload(content.clone()).await.unwrap();
    assert!(platform_agent_sdk::protocol::valid_sha256(&artifact.sha256));
    assert_eq!(
        server
            .client
            .metadata(&artifact.file_id)
            .await
            .unwrap()
            .sha256
            .as_deref(),
        Some(artifact.sha256.as_str())
    );
    let grant = server
        .client
        .grant(&artifact.file_id, "agent_test")
        .await
        .unwrap();
    assert_eq!(grant.sha256, artifact.sha256);
    let downloaded = server
        .client
        .http
        .get(grant.read_url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(downloaded.as_ref(), content.as_slice());
    assert_eq!(
        store.storage_usage().await.unwrap().used_bytes,
        content.len() as u64
    );
    let progress = store.upload_progress(&artifact.file_id).await.unwrap();
    assert_eq!(progress.status, "completed");
    assert_eq!(progress.offset_bytes, content.len() as u64);
    server.task.abort();
    store.close().await;
}

#[test]
fn file_service_digest_is_canonicalized_without_weakening_the_agent_protocol() {
    let digest = "ab".repeat(32);
    let prefixed = format!("sha256:{digest}");
    assert_eq!(super::canonical_file_sha256(&digest), Ok(digest.as_str()));
    assert_eq!(super::canonical_file_sha256(&prefixed), Ok(digest.as_str()));
    assert!(!platform_agent_sdk::protocol::valid_sha256(&prefixed));
    for invalid in [
        "".to_owned(),
        "ab".repeat(31),
        "AB".repeat(32),
        format!("sha512:{digest}"),
        format!("sha256:{prefixed}"),
    ] {
        assert!(super::canonical_file_sha256(&invalid).is_err());
    }
}
