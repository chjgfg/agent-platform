//! 仅用于联调的故障代理：文件/轮询正常转发，短暂拒绝回执以制造 pending 发件箱。
use std::{
    format,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use platform_agent_sdk::AgentClient;
use serde_json::Value;
use tokio::net::TcpListener;

use super::{Harness, TestAgent};

struct ProxyState {
    base: String,
    http: reqwest::Client,
    blocked: AtomicBool,
    // 只记录回执正文，不记录认证头、模型令牌或私钥。
    receipts: Mutex<Vec<Value>>,
}

pub(super) struct ReceiptProxy {
    state: Arc<ProxyState>,
    task: tokio::task::JoinHandle<()>,
    pub client: AgentClient,
}

impl Drop for ReceiptProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ReceiptProxy {
    /// 随机本机端口只代理本次隔离后端，不修改运行中的 8080/8090。
    pub async fn start(test: &Harness, agent: &TestAgent) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(ProxyState {
            base: test.base.clone(),
            http: test.http.clone(),
            blocked: AtomicBool::new(true),
            receipts: Mutex::new(Vec::new()),
        });
        let app = Router::new().fallback(forward).with_state(state.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = AgentClient::new(
            format!("http://{address}"),
            &agent.id,
            &agent.token,
            "integration.agent-platform.local",
        )
        .unwrap()
        .with_agent_version_id(&agent.version)
        .unwrap();
        Self {
            state,
            task,
            client,
        }
    }

    pub fn unblock(&self) {
        self.state.blocked.store(false, Ordering::SeqCst);
    }

    /// 回执故障前后必须保持完全相同的请求 ID、结果摘要和签名。
    pub fn assert_replayed_same_receipt(&self) {
        let receipts = self.state.receipts.lock().unwrap();
        assert!(receipts.len() >= 2, "应同时观察到失败投递与重启后的投递");
        for receipt in receipts.iter() {
            assert_eq!(receipt, &receipts[0]);
        }
    }

    pub fn rejected_request_seen(&self) -> bool {
        !self.state.receipts.lock().unwrap().is_empty()
    }
}

async fn forward(State(state): State<Arc<ProxyState>>, request: Request) -> Response {
    // 这是测试故障代理，只短暂拒绝回执；认证头只转发，不能写入记录正文的证据。
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, 10 * 1024 * 1024).await.unwrap();
    if parts.uri.path().ends_with("/result") {
        state
            .receipts
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&bytes).unwrap());
        if state.blocked.load(Ordering::SeqCst) {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "integration receipt unavailable",
            )
                .into_response();
        }
    }
    let mut headers = parts.headers;
    headers.remove(header::HOST);
    headers.remove(header::TRANSFER_ENCODING);
    // 请求及响应均保持字节原样；只移除由各自 HTTP 栈重新生成的连接头。
    let response = state
        .http
        .request(parts.method, format!("{}{}", state.base, parts.uri))
        .headers(headers)
        .body(bytes)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let mut headers = response.headers().clone();
    headers.remove(header::TRANSFER_ENCODING);
    let mut outgoing = Response::new(Body::from(response.bytes().await.unwrap()));
    *outgoing.status_mut() = status;
    *outgoing.headers_mut() = headers;
    outgoing
}
