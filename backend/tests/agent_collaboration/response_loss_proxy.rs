//! 本机故障代理：先等后端提交回执，再关闭连接；客户端收不到任何 HTTP 成功响应。
use std::{
    format, io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use axum::body::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, Response, body::Incoming, header, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use reqwest::Client;
use tokio::{net::TcpListener, task::JoinSet};

struct ProxyState {
    backend: String,
    http: Client,
    lose_responses: AtomicBool,
    dropped: AtomicUsize,
    // 只留回执正文作逐字节比较；认证头不会进入证据或日志。
    receipts: Mutex<Vec<Vec<u8>>>,
}

pub(super) struct ResponseLossProxy {
    pub base_url: String,
    state: Arc<ProxyState>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ResponseLossProxy {
    fn drop(&mut self) {
        // 监听任务拥有 JoinSet；停止时连同本代理的活动连接一起结束。
        self.task.abort();
    }
}

impl ResponseLossProxy {
    pub async fn start(backend: &str, http: Client) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(ProxyState {
            backend: backend.to_owned(),
            http,
            lose_responses: AtomicBool::new(true),
            dropped: AtomicUsize::new(0),
            receipts: Mutex::new(Vec::new()),
        });
        let shared = state.clone();
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (socket, _) = accepted.unwrap();
                        let state = shared.clone();
                        connections.spawn(async move {
                            // service 返回错误会结束当前连接，故意不生成 HTTP 503 等替代响应。
                            let service = service_fn(move |request| forward(state.clone(), request));
                            let _ = http1::Builder::new()
                                .serve_connection(TokioIo::new(socket), service).await;
                        });
                    }
                    Some(completed) = connections.join_next(), if !connections.is_empty() => {
                        completed.expect("代理连接任务不能 panic");
                    }
                }
            }
        });
        Self {
            base_url,
            state,
            task,
        }
    }

    pub fn dropped_responses(&self) -> usize {
        self.state.dropped.load(Ordering::SeqCst)
    }

    pub fn allow_responses(&self) {
        self.state.lose_responses.store(false, Ordering::SeqCst);
    }

    pub fn receipts(&self) -> Vec<Vec<u8>> {
        self.state.receipts.lock().unwrap().clone()
    }

    pub fn assert_identical_replay(&self) {
        let receipts = self.state.receipts.lock().unwrap();
        assert!(receipts.len() >= 2, "必须实际观察到断线前后两次投递");
        for receipt in receipts.iter() {
            assert_eq!(receipt, &receipts[0], "不得更换请求 ID、结果或签名");
        }
    }
}

async fn forward(
    state: Arc<ProxyState>,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, io::Error> {
    let (mut parts, body) = request.into_parts();
    let bytes = Limited::new(body, 10 * 1024 * 1024)
        .collect()
        .await
        .map_err(io::Error::other)?
        .to_bytes();
    let is_receipt = parts.uri.path().ends_with("/result");
    if is_receipt {
        state.receipts.lock().unwrap().push(bytes.to_vec());
    }
    parts.headers.remove(header::HOST);
    parts.headers.remove(header::TRANSFER_ENCODING);
    let response = state
        .http
        .request(parts.method, format!("{}{}", state.backend, parts.uri))
        .headers(parts.headers)
        .body(bytes)
        .send()
        .await
        .map_err(io::Error::other)?;
    let status = response.status();
    let mut headers = response.headers().clone();
    let body = response.bytes().await.map_err(io::Error::other)?;
    if is_receipt && status.is_success() && state.lose_responses.load(Ordering::SeqCst) {
        // 只有后端已提交并返回成功，才注入断线；不能把请求未到达冒充已接受。
        state.dropped.fetch_add(1, Ordering::SeqCst);
        return Err(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "测试丢弃已接受回执的响应",
        ));
    }
    headers.remove(header::TRANSFER_ENCODING);
    headers.remove(header::CONNECTION);
    let mut outgoing = Response::new(Full::new(body));
    *outgoing.status_mut() = status;
    *outgoing.headers_mut() = headers;
    Ok(outgoing)
}

#[tokio::test]
async fn response_loss_proxy_really_disconnects_only_after_acceptance() {
    // 先确认后端已收到并接受请求才丢连接，再放开故障作对照，避免伪造响应丢失条件。
    use axum::{Router, routing::post};

    let accepted = Arc::new(AtomicUsize::new(0));
    let count = accepted.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let app = Router::new().route(
            "/result",
            post(move || {
                count.fetch_add(1, Ordering::SeqCst);
                async { reqwest::StatusCode::NO_CONTENT }
            }),
        );
        axum::serve(listener, app).await.unwrap();
    });
    let http = Client::new();
    let proxy = ResponseLossProxy::start(&format!("http://{address}"), http.clone()).await;
    let send = || {
        http.post(format!("{}/result", proxy.base_url))
            .body("same receipt")
            .send()
    };
    assert!(
        send().await.is_err(),
        "启用故障时客户端必须收不到 HTTP 响应"
    );
    assert_eq!(accepted.load(Ordering::SeqCst), 1, "后端须已处理请求");
    assert_eq!(proxy.dropped_responses(), 1);
    // 摘掉故障做对照：同一路由与相同正文应收到真实成功响应。
    proxy.allow_responses();
    assert_eq!(
        send().await.unwrap().status(),
        reqwest::StatusCode::NO_CONTENT
    );
    assert_eq!(accepted.load(Ordering::SeqCst), 2);
    assert_eq!(proxy.dropped_responses(), 1);
    proxy.assert_identical_replay();
    backend.abort();
}
