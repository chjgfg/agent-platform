use std::{format, matches, sync::Arc};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::io::AsyncReadExt;

use crate::{config::Config, storage::FileStore};

#[derive(Clone)]
struct AppState {
    store: FileStore,
    config: Arc<Config>,
}

#[derive(Debug, Serialize)]
struct ErrorResponse {
    code: &'static str,
    message: String,
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    service: &'static str,
    status: &'static str,
}

#[derive(Debug, Deserialize)]
pub struct CreateFileRequest {
    pub owner_id: Option<String>,
    pub task_id: Option<String>,
    pub filename: String,
    pub content_type: Option<String>,
    pub size_bytes: Option<u64>,
    pub sha256: Option<String>,
}

#[derive(Debug, Serialize)]
struct CreateFileResponse {
    file_id: String,
    upload_session_id: String,
    status: &'static str,
}

#[derive(Debug, Deserialize, Default)]
struct UploadProgressQuery {
    // 仅跨 HTTP 请求恢复时计算已存前缀摘要；常规分块确认保持轻量。
    include_prefix_digest: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct GrantRequest {
    action: String,
    subject_id: Option<String>,
    ttl_seconds: i64,
    max_uses: Option<i64>,
}

#[derive(Debug, Serialize)]
struct GrantResponse {
    grant_id: String,
    token: String,
    url: String,
    expires_at: String,
}

#[derive(Debug, Deserialize)]
struct RevokeRequest {
    grant_id: String,
}

#[derive(Debug, Deserialize)]
struct ShareQuery {
    disposition: Option<String>,
}

pub fn router(store: FileStore, config: Config) -> Router {
    let state = AppState {
        store,
        config: Arc::new(config),
    };
    // 静态页面必须使用已经解析好的配置路径，避免启动命令所在目录改变后找错 web/dist。
    let web_root = state.config.web_root.clone();

    let management = Router::new()
        .route("/api/v1/storage/usage", get(storage_usage))
        .route("/api/v1/files", post(create_file))
        .route("/api/v1/files/{file_id}/content", put(upload_content))
        .route("/api/v1/files/{file_id}/upload", get(upload_progress))
        .route("/api/v1/files/{file_id}/complete", post(complete_file))
        .route("/api/v1/files/{file_id}", get(get_file).delete(delete_file))
        .route("/api/v1/files/{file_id}/grant", post(create_grant))
        .route("/api/v1/files/{file_id}/revoke", post(revoke_grant))
        .route("/api/v1/files/{file_id}/references", post(retain_reference))
        .route(
            "/api/v1/files/{file_id}/references/{reference_id}",
            axum::routing::delete(release_reference),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), admin_guard));
    Router::new()
        .route("/health", get(health))
        .merge(management)
        .route("/share/{token}/{filename}", get(share_file))
        .fallback_service(tower_http::services::ServeDir::new(web_root))
        .layer(DefaultBodyLimit::max(1024 * 1024 * 1024))
        .with_state(state)
}

async fn admin_guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    match check_admin(&state.config, request.headers()) {
        Ok(()) => next.run(request).await,
        Err(error) => error.into_response(),
    }
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        service: "platform-file-server",
        status: "ok",
    })
}

/// 用量查询受管理令牌保护，不通过公开健康接口暴露文件存储情况。
async fn storage_usage(
    State(state): State<AppState>,
) -> Result<Json<crate::storage::StorageUsage>, ApiError> {
    state
        .store
        .storage_usage()
        .await
        .map(Json)
        .map_err(ApiError::internal)
}

async fn create_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<CreateFileResponse>), ApiError> {
    check_admin(&state.config, &headers)?;
    let request: CreateFileRequest = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("文件创建请求 JSON 无效".to_owned()))?;
    let idempotency_key = headers
        .get("idempotency-key")
        .map(|value| {
            value
                .to_str()
                .map_err(|_| ApiError::bad_request("Idempotency-Key 必须是文本".to_owned()))
        })
        .transpose()?;
    let (file_id, upload_session_id) = state
        .store
        .create_upload_with_idempotency(
            request.owner_id.as_deref(),
            request.task_id.as_deref(),
            &request.filename,
            request.content_type.as_deref(),
            request.size_bytes,
            request.sha256.as_deref(),
            idempotency_key,
        )
        .await
        .map_err(ApiError::bad_request)?;
    Ok((
        StatusCode::CREATED,
        Json(CreateFileResponse {
            file_id,
            upload_session_id,
            status: "uploading",
        }),
    ))
}

async fn upload_progress(
    State(state): State<AppState>,
    Path(file_id): Path<String>,
    Query(query): Query<UploadProgressQuery>,
) -> Result<Json<crate::storage::UploadProgress>, ApiError> {
    let _content_guard = state.store.lock_content().await;
    let progress = if query.include_prefix_digest.unwrap_or(false) {
        state
            .store
            .upload_progress_with_prefix_digest(&file_id)
            .await
    } else {
        state.store.upload_progress(&file_id).await
    };
    progress.map(Json).map_err(ApiError::bad_request)
}

async fn upload_content(
    State(state): State<AppState>,
    Path(file_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, ApiError> {
    check_admin(&state.config, &headers)?;
    let mut offset = headers
        .get("Upload-Offset")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| ApiError::bad_request("须提供有效的 Upload-Offset 起始偏移".to_owned()))?;
    let session_id = state
        .store
        .upload_session_id(&file_id)
        .await
        .map_err(ApiError::not_found)?;
    let _content_guard = state.store.lock_content().await;
    let progress = state
        .store
        .upload_progress(&file_id)
        .await
        .map_err(ApiError::bad_request)?;
    if progress.status != "open" {
        return Err(ApiError::bad_request("上传会话不能继续追加".to_owned()));
    }
    if progress.offset_bytes != offset {
        return Err(ApiError::conflict(
            "上传偏移冲突，请重新查询进度".to_owned(),
        ));
    }
    // 把网络请求分块写入临时文件，避免把整个文件一次性装进服务进程内存。
    let mut stream = body.into_data_stream();
    while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
        let chunk = chunk.map_err(|_| ApiError::bad_request("上传内容读取失败".to_owned()))?;
        offset = state
            .store
            .append_upload_at(&session_id, offset, &chunk)
            .await
            .map_err(ApiError::bad_request)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn complete_file(
    State(state): State<AppState>,
    Path(file_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<crate::storage::UploadResult>, ApiError> {
    check_admin(&state.config, &headers)?;
    let _content_guard = state.store.lock_content().await;
    let result = state
        .store
        .complete_file(&file_id)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(result))
}

async fn get_file(
    State(state): State<AppState>,
    Path(file_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<crate::storage::FileRecord>, ApiError> {
    check_admin(&state.config, &headers)?;
    let record = state
        .store
        .get_file(&file_id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("文件不存在".to_owned()))?;
    Ok(Json(record))
}

async fn create_grant(
    State(state): State<AppState>,
    Path(file_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<GrantRequest>,
) -> Result<(StatusCode, Json<GrantResponse>), ApiError> {
    check_admin(&state.config, &headers)?;
    let grant = state
        .store
        .create_grant(
            &file_id,
            &request.action,
            request.subject_id.as_deref(),
            request.ttl_seconds,
            request.max_uses,
        )
        .await
        .map_err(ApiError::bad_request)?;
    let display_name = percent_encode_filename(&grant.display_name);
    let disposition = if request.action == "download" {
        "?disposition=attachment"
    } else {
        ""
    };
    Ok((
        StatusCode::CREATED,
        Json(GrantResponse {
            grant_id: grant.grant_id,
            // URL 的文件名只负责展示；访问检查仍然只使用高熵令牌。
            url: format!("/share/{}/{display_name}{disposition}", grant.token),
            token: grant.token,
            expires_at: grant.expires_at,
        }),
    ))
}

async fn revoke_grant(
    State(state): State<AppState>,
    Path(file_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<RevokeRequest>,
) -> Result<StatusCode, ApiError> {
    check_admin(&state.config, &headers)?;
    state
        .store
        .revoke_grant(&file_id, &request.grant_id)
        .await
        .map_err(ApiError::not_found)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_file(
    State(state): State<AppState>,
    Path(file_id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    check_admin(&state.config, &headers)?;
    let _content_guard = state.store.lock_content().await;
    state
        .store
        .soft_delete(&file_id)
        .await
        .map_err(ApiError::not_found)?;
    Ok(StatusCode::ACCEPTED)
}

async fn retain_reference(
    State(state): State<AppState>,
    Path(file_id): Path<String>,
    Json(request): Json<crate::storage::ReferenceRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let reference_id = state
        .store
        .retain_reference(&file_id, &request)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(serde_json::json!({"reference_id":reference_id})))
}

async fn release_reference(
    State(state): State<AppState>,
    Path((file_id, reference_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    state
        .store
        .release_reference(&file_id, &reference_id)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn share_file(
    State(state): State<AppState>,
    Path((token, _filename)): Path<(String, String)>,
    Query(query): Query<ShareQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let requested_action = if query.disposition.as_deref() == Some("attachment") {
        "download"
    } else {
        "read"
    };
    let authorized = state
        .store
        .authorize(&token, requested_action)
        .await
        .map_err(ApiError::forbidden)?;
    let relative_path = authorized
        .record
        .object_path
        .as_deref()
        .ok_or_else(|| ApiError::not_found("文件对象不存在".to_owned()))?;
    let path = state
        .store
        .object_absolute_path(relative_path)
        .map_err(ApiError::internal)?;
    let metadata = fs::metadata(&path)
        .await
        .map_err(|_| ApiError::not_found("文件对象不存在".to_owned()))?;
    let size = metadata.len();
    let etag_text = authorized
        .record
        .sha256
        .as_deref()
        .ok_or_else(|| ApiError::internal("文件摘要缺失".to_owned()))?;
    let etag = format!("\"{etag_text}\"");

    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == etag)
    {
        return Ok(Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, etag)
            .body(Body::empty())
            .expect("固定响应头应有效"));
    }

    // 续传只接受与当前内容完全一致的强 ETag，避免把旧前缀和另一份文件的后缀拼接。
    // 服务没有发布 Last-Modified，日期和弱 ETag 无法确认内容一致，改为返回完整文件。
    let range = if headers
        .get(header::IF_RANGE)
        .is_some_and(|value| value.to_str().map_or(true, |value| value != etag))
    {
        None
    } else {
        headers.get(header::RANGE)
    };
    let (start, end, status) = match parse_range(range, size) {
        Ok(Some((start, end))) => (start, end, StatusCode::PARTIAL_CONTENT),
        Ok(None) => (0, size.saturating_sub(1), StatusCode::OK),
        Err(()) => {
            return Ok(Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .body(Body::empty())
                .expect("固定响应头应有效"));
        }
    };
    let content_length = if size == 0 { 0 } else { end - start + 1 };
    let mut file = fs::File::open(&path)
        .await
        .map_err(|_| ApiError::not_found("文件对象不存在".to_owned()))?;
    if start > 0 {
        use tokio::io::AsyncSeekExt;
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(|_| ApiError::internal("无法定位文件内容".to_owned()))?;
    }
    let limited_reader = file.take(content_length);
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(limited_reader));

    let display_name = authorized.record.safe_display_name;
    let disposition =
        if requested_action == "download" || !is_inline_type(&authorized.record.content_type) {
            "attachment"
        } else {
            "inline"
        };
    let encoded_name = percent_encode_filename(&display_name);
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_LENGTH, content_length)
        .header(
            header::CONTENT_TYPE,
            safe_content_type(&authorized.record.content_type),
        )
        .header(header::ETAG, etag)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header("x-content-type-options", "nosniff")
        .header(
            header::CONTENT_DISPOSITION,
            format!("{disposition}; filename*=UTF-8''{encoded_name}"),
        )
        .body(body)
        .map_err(|_| ApiError::internal("无法构造文件响应".to_owned()))?;
    if status == StatusCode::PARTIAL_CONTENT {
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{size}"))
                .map_err(|_| ApiError::internal("Range 响应头无效".to_owned()))?,
        );
    }
    Ok(response)
}

fn check_admin(config: &Config, headers: &HeaderMap) -> Result<(), ApiError> {
    let expected = config
        .admin_token
        .as_deref()
        .ok_or_else(|| ApiError::unauthorized("请配置 FILE_SERVER_ADMIN_TOKEN".to_owned()))?;
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::unauthorized("需要文件服务管理令牌".to_owned()))?;
    if !constant_time_equal(expected.as_bytes(), supplied.as_bytes()) {
        return Err(ApiError::unauthorized("文件服务管理令牌无效".to_owned()));
    }
    Ok(())
}

fn parse_range(value: Option<&HeaderValue>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(value) = value else { return Ok(None) };
    let value = value.to_str().map_err(|_| ())?;
    let range = value.strip_prefix("bytes=").ok_or(())?;
    if range.contains(',') {
        return Err(());
    }
    let (start, end) = range.split_once('-').ok_or(())?;
    if size == 0 {
        return Err(());
    }
    let (start, end) = if start.is_empty() {
        let suffix = end.parse::<u64>().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        (size.saturating_sub(suffix.min(size)), size - 1)
    } else {
        let start = start.parse::<u64>().map_err(|_| ())?;
        let end = if end.is_empty() {
            size - 1
        } else {
            end.parse::<u64>().map_err(|_| ())?.min(size - 1)
        };
        if start >= size || start > end {
            return Err(());
        }
        (start, end)
    };
    Ok(Some((start, end)))
}

fn is_inline_type(content_type: &Option<String>) -> bool {
    content_type.as_deref().is_some_and(|value| {
        matches!(
            value,
            "application/pdf"
                | "text/plain"
                | "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
        )
    })
}

fn safe_content_type(content_type: &Option<String>) -> &'static str {
    match content_type.as_deref() {
        Some("application/pdf") => "application/pdf",
        Some("text/plain") => "text/plain; charset=utf-8",
        Some("image/png") => "image/png",
        Some("image/jpeg") => "image/jpeg",
        Some("image/gif") => "image/gif",
        Some("image/webp") => "image/webp",
        _ => "application/octet-stream",
    }
}

fn percent_encode_filename(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push_str(&format!("{byte:02X}"));
        }
    }
    encoded
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn conflict(message: String) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "conflict",
            message,
        }
    }
    fn unauthorized(message: String) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message,
        }
    }
    fn forbidden(message: String) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "forbidden",
            message,
        }
    }
    fn bad_request(message: String) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_argument",
            message,
        }
    }
    fn not_found(message: String) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message,
        }
    }
    fn internal(message: String) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal_error",
            message,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorResponse {
                code: self.code,
                message: self.message,
            }),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use std::format;

    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use http_body_util::BodyExt;
    use tokio::fs;
    use tower::ServiceExt;

    use super::{parse_range, percent_encode_filename, router};
    use crate::{config::Config, storage::FileStore};
    use serde_json::{Value, json};

    #[test]
    fn parses_full_open_ended_and_suffix_ranges() {
        assert_eq!(parse_range(None, 10), Ok(None));
        assert_eq!(
            parse_range(Some(&"bytes=2-5".parse().unwrap()), 10),
            Ok(Some((2, 5)))
        );
        assert_eq!(
            parse_range(Some(&"bytes=7-".parse().unwrap()), 10),
            Ok(Some((7, 9)))
        );
        assert_eq!(
            parse_range(Some(&"bytes=-3".parse().unwrap()), 10),
            Ok(Some((7, 9)))
        );
        assert!(parse_range(Some(&"bytes=10-12".parse().unwrap()), 10).is_err());
    }

    #[test]
    fn encodes_non_ascii_filename_for_safe_response_header() {
        assert_eq!(
            percent_encode_filename("报告 1.pdf"),
            "%E6%8A%A5%E5%91%8A%201.pdf"
        );
    }

    #[tokio::test]
    async fn health_route_works_without_an_admin_token() {
        let root = std::path::PathBuf::from("target/file-server-tests")
            .join(format!("http-health-{}", uuid::Uuid::new_v4()));
        let database = root.join("files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .expect("临时 SQLite 应可打开");
        let config = Config {
            bind_address: "127.0.0.1:8090".parse().unwrap(),
            database_path: database,
            objects_root: objects,
            web_root: root.join("web"),
            max_upload_bytes: 1024,
            max_storage_bytes: None,
            admin_token: None,
        };
        let response = router(store.clone(), config)
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("健康检查应返回 HTTP 响应");
        assert_eq!(response.status(), StatusCode::OK);
        let _ = response.into_body().collect().await.unwrap();
        store.close().await;
        let _ = fs::remove_dir_all(root).await;
    }

    #[tokio::test]
    async fn create_route_reuses_stable_upload_key_and_can_return_prefix_digest() {
        let root = std::path::PathBuf::from("target/file-server-tests").join(format!(
            "idempotent-create-http-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let database = root.join("files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .expect("临时 SQLite 应可打开");
        let config = Config {
            bind_address: "127.0.0.1:8090".parse().unwrap(),
            database_path: database,
            objects_root: objects,
            web_root: root.join("web"),
            max_upload_bytes: 1024,
            max_storage_bytes: None,
            admin_token: Some("admin-secret".to_owned()),
        };
        let app = router(store.clone(), config);
        let key = "http-upload-idempotency-012345";
        let create_request = || {
            Request::builder()
                .method("POST")
                .uri("/api/v1/files")
                .header(header::AUTHORIZATION, "Bearer admin-secret")
                .header("Idempotency-Key", key)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "owner_id": "user_http",
                        "task_id": "task_http",
                        "filename": "resume.txt",
                        "content_type": "text/plain"
                    }))
                    .unwrap(),
                ))
                .unwrap()
        };
        let first = app.clone().oneshot(create_request()).await.unwrap();
        assert_eq!(first.status(), StatusCode::CREATED);
        let first: Value =
            serde_json::from_slice(&first.into_body().collect().await.unwrap().to_bytes()).unwrap();
        let replay = app.clone().oneshot(create_request()).await.unwrap();
        assert_eq!(replay.status(), StatusCode::CREATED);
        let replay: Value =
            serde_json::from_slice(&replay.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(first["file_id"], replay["file_id"]);
        assert_eq!(first["upload_session_id"], replay["upload_session_id"]);

        let progress = app
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/v1/files/{}/upload?include_prefix_digest=true",
                        first["file_id"].as_str().unwrap()
                    ))
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(progress.status(), StatusCode::OK);
        let progress: Value =
            serde_json::from_slice(&progress.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(progress["offset_bytes"], 0);
        assert_eq!(
            progress["prefix_sha256"],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        store.close().await;
        let _ = fs::remove_dir_all(root).await;
    }

    #[tokio::test]
    async fn file_http_flow_checks_admin_token_share_range_etag_and_revoke() {
        let root = std::path::PathBuf::from("target/file-server-tests").join(format!(
            "file-server-http-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let database = root.join("files.sqlite");
        let objects = root.join("objects");
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .expect("临时 SQLite 应可打开");
        let config = Config {
            bind_address: "127.0.0.1:8090".parse().unwrap(),
            database_path: database,
            objects_root: objects,
            web_root: root.join("web"),
            max_upload_bytes: 1024,
            max_storage_bytes: None,
            admin_token: Some("admin-secret".to_owned()),
        };
        let app = router(store.clone(), config);

        // 管理接口必须有 Bearer 令牌，不能因为路由地址已知就直接上传。
        let unauthorized = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/files")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .expect("未授权请求应返回响应");
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

        let private_usage = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/storage/usage")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(private_usage.status(), StatusCode::UNAUTHORIZED);
        let usage = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/storage/usage")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(usage.status(), StatusCode::OK);
        let usage: Value =
            serde_json::from_slice(&usage.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(usage["used_bytes"], 0);
        assert_eq!(usage["limit_bytes"], Value::Null);
        assert_eq!(usage["max_upload_bytes"], 1024);

        let content = b"hello world";
        let sha256 = format!("sha256:{}", crate::storage::sha256_hex(content));
        let create_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/files")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "owner_id": "user_test",
                            "task_id": "task_test",
                            "filename": "报告.txt",
                            "content_type": "text/plain",
                            "size_bytes": content.len(),
                            "sha256": sha256,
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("创建文件应返回响应");
        assert_eq!(create_response.status(), StatusCode::CREATED);
        let create_body = create_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let create_json: Value = serde_json::from_slice(&create_body).unwrap();
        let file_id = create_json["file_id"].as_str().unwrap().to_owned();
        let initial_progress = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/files/{file_id}/upload"))
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(initial_progress.status(), StatusCode::OK);
        let initial: Value = serde_json::from_slice(
            &initial_progress
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes(),
        )
        .unwrap();
        assert_eq!(initial["offset_bytes"], 0);

        let upload_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/files/{file_id}/content"))
                    .header("Upload-Offset", "0")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::from(content.as_slice()))
                    .unwrap(),
            )
            .await
            .expect("上传内容应返回响应");
        assert_eq!(upload_response.status(), StatusCode::NO_CONTENT);
        // 响应丢失后原请求若重发，旧偏移必须冲突，不能再次追加整段。
        let duplicate = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/files/{file_id}/content"))
                    .header("Upload-Offset", "0")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::from(content.as_slice()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);
        let resumed_progress = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/files/{file_id}/upload"))
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let resumed: Value = serde_json::from_slice(
            &resumed_progress
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes(),
        )
        .unwrap();
        assert_eq!(resumed["offset_bytes"], content.len());
        let missing_offset = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/files/{file_id}/content"))
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing_offset.status(), StatusCode::BAD_REQUEST);

        let complete_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/files/{file_id}/complete"))
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("完成上传应返回响应");
        assert_eq!(complete_response.status(), StatusCode::OK);
        let original_result = complete_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let repeated = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/files/{file_id}/complete"))
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(repeated.status(), StatusCode::OK);
        assert_eq!(
            repeated.into_body().collect().await.unwrap().to_bytes(),
            original_result
        );
        let usage = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/storage/usage")
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(usage.status(), StatusCode::OK);
        let usage: Value =
            serde_json::from_slice(&usage.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(usage["used_bytes"], content.len());

        let grant_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/files/{file_id}/grant"))
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "action": "read",
                            "subject_id": "agent_test",
                            "ttl_seconds": 3600,
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("创建分享授权应返回响应");
        assert_eq!(grant_response.status(), StatusCode::CREATED);
        let grant_body = grant_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let grant_json: Value = serde_json::from_slice(&grant_body).unwrap();
        let token = grant_json["token"].as_str().unwrap().to_owned();
        let grant_id = grant_json["grant_id"].as_str().unwrap().to_owned();

        let share_uri = format!("/share/{token}/wrong-name.txt");
        let share_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&share_uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("分享链接应返回响应");
        assert_eq!(share_response.status(), StatusCode::OK);
        assert_eq!(
            share_response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );
        let etag = share_response.headers().get(header::ETAG).unwrap().clone();
        assert_eq!(
            share_response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            content
        );

        let range_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&share_uri)
                    .header(header::RANGE, "bytes=0-4")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("Range 请求应返回响应");
        assert_eq!(range_response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            range_response.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 0-4/11"
        );
        assert_eq!(
            range_response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            b"hello"
        );

        // 同一份文件可按标识续传；不匹配、弱标识和日期必须返回全文。
        for (validator, expected_status) in [
            (
                etag.to_str().unwrap().to_owned(),
                StatusCode::PARTIAL_CONTENT,
            ),
            ("\"old-file\"".to_owned(), StatusCode::OK),
            (format!("W/{}", etag.to_str().unwrap()), StatusCode::OK),
            ("Fri, 11 Dec 2026 00:00:00 GMT".to_owned(), StatusCode::OK),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(&share_uri)
                        .header(header::RANGE, "bytes=5-")
                        .header(header::IF_RANGE, validator)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .expect("续传标识核对请求应返回响应");
            assert_eq!(response.status(), expected_status);
            assert_eq!(
                response.headers().contains_key(header::CONTENT_RANGE),
                expected_status == StatusCode::PARTIAL_CONTENT
            );
            let expected: &[u8] = if expected_status == StatusCode::PARTIAL_CONTENT {
                &content[5..]
            } else {
                content
            };
            assert_eq!(
                response
                    .into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .as_ref(),
                expected
            );
        }

        let not_modified = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&share_uri)
                    .header(header::IF_NONE_MATCH, etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("命中 ETag 应返回响应");
        assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);

        let invalid_token = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/share/st_invalid/wrong-name.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("无效令牌应返回响应");
        assert_eq!(invalid_token.status(), StatusCode::FORBIDDEN);

        let revoke_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/files/{file_id}/revoke"))
                    .header(header::AUTHORIZATION, "Bearer admin-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({"grant_id": grant_id})).unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("撤销授权应返回响应");
        assert_eq!(revoke_response.status(), StatusCode::NO_CONTENT);

        let revoked_share = app
            .oneshot(
                Request::builder()
                    .uri(share_uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("撤销后的分享链接应返回响应");
        assert_eq!(revoked_share.status(), StatusCode::FORBIDDEN);

        store.close().await;
        remove_test_directory(&root).await;
    }

    #[tokio::test]
    async fn static_root_uses_the_resolved_web_root_from_config() {
        let root = std::path::PathBuf::from("target/file-server-tests").join(format!(
            "file-server-static-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let database = root.join("files.sqlite");
        let objects = root.join("objects");
        let web_root = root.join("custom-web");
        fs::create_dir_all(&web_root)
            .await
            .expect("临时静态页面目录应可创建");
        fs::write(&web_root.join("index.html"), "configured-web-root")
            .await
            .expect("测试首页应可写入");
        let store = FileStore::open_for_tests(&database, &objects, 1024, None)
            .await
            .expect("临时 SQLite 应可打开");
        let config = Config {
            bind_address: "127.0.0.1:8090".parse().unwrap(),
            database_path: database,
            objects_root: objects,
            web_root,
            max_upload_bytes: 1024,
            max_storage_bytes: None,
            admin_token: None,
        };

        let response = router(store.clone(), config)
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .expect("静态首页应返回 HTTP 响应");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .into_body()
                .collect()
                .await
                .expect("静态首页响应体应可读取")
                .to_bytes(),
            "configured-web-root"
        );

        store.close().await;
        remove_test_directory(&root).await;
    }

    async fn remove_test_directory(root: &std::path::Path) {
        // Windows 释放 SQLite 文件句柄可能晚于 close() 返回，短暂重试只处理这个平台时序。
        let mut last_error = None;
        for _ in 0..20 {
            match fs::remove_dir_all(root).await {
                Ok(()) => return,
                Err(error) => {
                    last_error = Some(error);
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            }
        }
        panic!("测试结束后应移除本测试创建的数据: {:?}", last_error);
    }
}
