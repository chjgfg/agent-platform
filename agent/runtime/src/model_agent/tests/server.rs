use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    format,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
pub(super) struct Traffic {
    pub replies: Mutex<VecDeque<Value>>,
    pub requests: Mutex<Vec<Value>>,
    pub uploads: Mutex<Vec<Vec<u8>>>,
    pub upload_fails: AtomicBool,
}

pub(super) struct Server {
    pub base: String,
    pub traffic: Arc<Traffic>,
    worker: tokio::task::JoinHandle<()>,
}

impl Server {
    pub async fn start(replies: Vec<Value>) -> Self {
        let traffic = Arc::new(Traffic::default());
        *traffic.replies.lock().unwrap() = replies.into();
        let router = Router::new()
            .route("/chat", post(chat))
            .route("/api/v1/executions/{id}/files", post(upload))
            .with_state(traffic.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let worker = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            base,
            traffic,
            worker,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

async fn chat(State(traffic): State<Arc<Traffic>>, Json(input): Json<Value>) -> Response {
    // 先记录收到的原始请求再返回队列夹具，计数反映已发送网络动作，不等于成功回包数。
    traffic.requests.lock().unwrap().push(input.clone());
    let reply = traffic.replies.lock().unwrap().pop_front();
    match reply {
        // null 表示请求已收到但未返回正文，生产实现必须保留 ModelStarted。
        None | Some(Value::Null) => StatusCode::BAD_GATEWAY.into_response(),
        Some(mut reply) => {
            if reply.get("request_id").is_none() {
                reply["request_id"] = input["request_id"].clone();
            }
            Json(reply).into_response()
        }
    }
}

async fn upload(State(traffic): State<Arc<Traffic>>, body: Bytes) -> Response {
    // 记录实际收到的上传正文，再模拟成功或失败，用于验证恢复是否复用同一份文本。
    traffic.uploads.lock().unwrap().push(body.to_vec());
    if traffic.upload_fails.load(Ordering::SeqCst) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    Json(
        json!({"artifact_id":"artifact", "file_id":"file", "sha256":"a".repeat(64),
        "artifact_type":"text", "name":"交付报告.txt"}),
    )
    .into_response()
}
