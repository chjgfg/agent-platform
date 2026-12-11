//! Agent endpoint 健康探测和最近结果记录。
//!
//! 探测只请求登记在当前 Agent 版本里的公开 endpoint，不发送平台令牌、任务内容或模型凭证。
//! 健康结果单独存表，避免把“暂停接单”和“网络不通”混成一个状态。

use super::*;
use sqlx::Row;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct AgentHealthView {
    pub agent_id: String,
    pub agent_version_id: Option<String>,
    pub status: String,
    pub checked_endpoint: String,
    pub last_probe_at: Option<String>,
    pub last_success_at: Option<String>,
    pub latency_ms: Option<i64>,
    pub http_status: Option<i64>,
    pub consecutive_failures: i64,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug)]
struct ProbeResult {
    status: &'static str,
    latency_ms: i64,
    http_status: Option<i64>,
    error_code: Option<&'static str>,
    error_message: Option<&'static str>,
}

/// 读取 Agent 最近一次探测结果；从未探测过的 Agent 返回 unknown，而不是伪造 healthy。
pub async fn get_agent_health(
    database: &Database,
    agent_id: &str,
) -> Result<AgentHealthView, ServiceError> {
    // 没有历史探测时明确返回 unknown，不能把缺少失败记录解释为健康。
    let row = sqlx::query(
        "SELECT a.current_version_id, a.endpoint, h.agent_version_id AS health_version_id, h.status, h.checked_endpoint, DATE_FORMAT(h.last_probe_at, '%Y-%m-%dT%H:%i:%sZ') AS last_probe_at, DATE_FORMAT(h.last_success_at, '%Y-%m-%dT%H:%i:%sZ') AS last_success_at, h.latency_ms, h.http_status, h.consecutive_failures, h.error_code, h.error_message FROM agents a LEFT JOIN agent_health_status h ON h.agent_id = a.agent_id WHERE a.agent_id = ?",
    )
    .bind(agent_id)
    .fetch_optional(pool(database)?)
    .await
    .map_err(|_| ServiceError::internal("读取 Agent 健康状态失败"))?
    .ok_or_else(|| ServiceError::not_found("Agent 不存在"))?;

    let checked_endpoint: Option<String> = row
        .try_get("checked_endpoint")
        .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?;
    Ok(AgentHealthView {
        agent_id: agent_id.to_owned(),
        agent_version_id: row
            .try_get("health_version_id")
            .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?,
        status: row
            .try_get::<Option<String>, _>("status")
            .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?
            .unwrap_or_else(|| "unknown".to_owned()),
        checked_endpoint: checked_endpoint.unwrap_or_else(|| {
            row.try_get::<String, _>("endpoint")
                .unwrap_or_else(|_| "".to_owned())
        }),
        last_probe_at: row
            .try_get("last_probe_at")
            .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?,
        last_success_at: row
            .try_get("last_success_at")
            .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?,
        latency_ms: row
            .try_get("latency_ms")
            .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?,
        http_status: row
            .try_get("http_status")
            .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?,
        consecutive_failures: row
            .try_get::<Option<i64>, _>("consecutive_failures")
            .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?
            .unwrap_or(0),
        error_code: row
            .try_get("error_code")
            .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?,
        error_message: row
            .try_get("error_message")
            .map_err(|_| ServiceError::internal("Agent 健康记录损坏"))?,
    })
}

/// 主动探测一个 Agent，并把结果与探测时的版本绑定保存。
pub async fn probe_agent_health(
    database: &Database,
    agent_id: &str,
    actor: &str,
) -> Result<AgentHealthView, ServiceError> {
    // 网络探测在事务外执行，保存前核对版本；旧 endpoint 的结果不能覆盖新版本。
    let agent = sqlx::query("SELECT endpoint, current_version_id FROM agents WHERE agent_id = ?")
        .bind(agent_id)
        .fetch_optional(pool(database)?)
        .await
        .map_err(|_| ServiceError::internal("读取 Agent endpoint 失败"))?
        .ok_or_else(|| ServiceError::not_found("Agent 不存在"))?;
    let endpoint: String = agent
        .try_get("endpoint")
        .map_err(|_| ServiceError::internal("Agent endpoint 记录损坏"))?;
    let version_id: Option<String> = agent
        .try_get("current_version_id")
        .map_err(|_| ServiceError::internal("Agent 版本记录损坏"))?;
    let probe = execute_probe(&endpoint).await;

    let mut transaction = pool(database)
        .map_err(|_| ServiceError::unavailable("平台数据库尚未配置或不可用"))?
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始保存 Agent 健康结果"))?;
    let current = sqlx::query(
        "SELECT endpoint, current_version_id FROM agents WHERE agent_id = ? FOR UPDATE",
    )
    .bind(agent_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| ServiceError::internal("无法锁定 Agent 健康结果"))?
    .ok_or_else(|| ServiceError::not_found("Agent 不存在"))?;
    let current_endpoint: String = current
        .try_get("endpoint")
        .map_err(|_| ServiceError::internal("Agent endpoint 记录损坏"))?;
    let current_version: Option<String> = current
        .try_get("current_version_id")
        .map_err(|_| ServiceError::internal("Agent 版本记录损坏"))?;
    // 网络返回前版本已切换时丢弃本次结果，不能把旧地址的故障写到新版本。
    if current_endpoint != endpoint || current_version != version_id {
        return Err(ServiceError::conflict(
            "Agent 版本在探测期间发生变化，请重新探测",
        ));
    }

    let existing = sqlx::query(
        "SELECT health_id, consecutive_failures FROM agent_health_status WHERE agent_id = ? FOR UPDATE",
    )
    .bind(agent_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| ServiceError::internal("无法读取 Agent 健康历史"))?;
    let previous_failures = existing
        .as_ref()
        .map(|row| row.try_get::<i64, _>("consecutive_failures"))
        .transpose()
        .map_err(|_| ServiceError::internal("Agent 健康计数损坏"))?
        .unwrap_or(0);
    let consecutive_failures = if probe.status == "healthy" {
        0
    } else {
        previous_failures.saturating_add(1)
    };
    let health_id = existing
        .as_ref()
        .map(|row| row.try_get::<String, _>("health_id"))
        .transpose()
        .map_err(|_| ServiceError::internal("Agent 健康标识损坏"))?
        .unwrap_or_else(|| id("health"));

    if existing.is_some() {
        sqlx::query(
            "UPDATE agent_health_status SET agent_version_id = ?, status = ?, checked_endpoint = ?, last_probe_at = CURRENT_TIMESTAMP, last_success_at = CASE WHEN ? = 'healthy' THEN CURRENT_TIMESTAMP ELSE last_success_at END, latency_ms = ?, http_status = ?, consecutive_failures = ?, error_code = ?, error_message = ?, updated_at = CURRENT_TIMESTAMP WHERE agent_id = ?",
        )
        .bind(&version_id)
        .bind(probe.status)
        .bind(&endpoint)
        .bind(probe.status)
        .bind(probe.latency_ms)
        .bind(probe.http_status)
        .bind(consecutive_failures)
        .bind(probe.error_code)
        .bind(probe.error_message)
        .bind(agent_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| ServiceError::internal("更新 Agent 健康结果失败"))?;
    } else {
        sqlx::query(
            "INSERT INTO agent_health_status (health_id, agent_id, agent_version_id, status, checked_endpoint, last_probe_at, last_success_at, latency_ms, http_status, consecutive_failures, error_code, error_message, created_at, updated_at, version_no) VALUES (?, ?, ?, ?, ?, CURRENT_TIMESTAMP, CASE WHEN ? = 'healthy' THEN CURRENT_TIMESTAMP ELSE NULL END, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')",
        )
        .bind(&health_id)
        .bind(agent_id)
        .bind(&version_id)
        .bind(probe.status)
        .bind(&endpoint)
        .bind(probe.status)
        .bind(probe.latency_ms)
        .bind(probe.http_status)
        .bind(consecutive_failures)
        .bind(probe.error_code)
        .bind(probe.error_message)
        .execute(&mut *transaction)
        .await
        .map_err(|_| ServiceError::internal("创建 Agent 健康结果失败"))?;
    }
    sqlx::query(
        "INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, details_text, created_at) VALUES (?, ?, 'user', 'agent_health_checked', 'agent', ?, ?, CURRENT_TIMESTAMP)",
    )
    .bind(id("audit"))
    .bind(actor)
    .bind(agent_id)
    .bind(serde_json::json!({
        "status": probe.status,
        "http_status": probe.http_status,
        "latency_ms": probe.latency_ms,
        "agent_version_id": version_id,
    }).to_string())
    .execute(&mut *transaction)
    .await
    .map_err(|_| ServiceError::internal("记录 Agent 健康审计事件失败"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("提交 Agent 健康结果失败"))?;

    get_agent_health(database, agent_id).await
}

async fn execute_probe(endpoint: &str) -> ProbeResult {
    let started = Instant::now();
    // 将 DNS、连接和响应头都包在一个三秒窗口内；禁止重定向、代理及内网地址。
    match tokio::time::timeout(Duration::from_secs(3), checked_probe(endpoint)).await {
        Ok(mut result) => {
            result.latency_ms = started.elapsed().as_millis().min(i64::MAX as u128) as i64;
            result
        }
        Err(_) => ProbeResult {
            status: "unhealthy",
            latency_ms: started.elapsed().as_millis().min(i64::MAX as u128) as i64,
            http_status: None,
            error_code: Some("timeout"),
            error_message: Some("健康探测超时"),
        },
    }
}

async fn checked_probe(endpoint: &str) -> ProbeResult {
    let Ok(url) = reqwest::Url::parse(endpoint) else {
        return unsafe_endpoint();
    };
    let client =
        match crate::secure_url::client_for_public_https(&url, Duration::from_secs(3)).await {
            Ok(client) => client,
            Err(_) => return unsafe_endpoint(),
        };
    // 此客户端仅用于 GET；不附带平台身份、不读正文，也不执行 endpoint 返回的指令。
    let response = client.get(url).send().await;
    classify_response(response)
}

fn unsafe_endpoint() -> ProbeResult {
    ProbeResult {
        status: "unhealthy",
        latency_ms: 0,
        http_status: None,
        error_code: Some("unsafe_endpoint"),
        error_message: Some("健康探测要求无凭证/查询参数的公网 HTTPS 地址且 DNS 全部可公开路由"),
    }
}

/// 固定错误文案不包含上游 URL、正文或驱动细节。3xx 也是异常，不跟随下一地址。
fn classify_response(response: Result<reqwest::Response, reqwest::Error>) -> ProbeResult {
    let latency_ms = 0;
    match response {
        Ok(response) if response.status().is_success() => ProbeResult {
            status: "healthy",
            latency_ms,
            http_status: Some(i64::from(response.status().as_u16())),
            error_code: None,
            error_message: None,
        },
        Ok(response) => ProbeResult {
            status: "unhealthy",
            latency_ms,
            http_status: Some(i64::from(response.status().as_u16())),
            error_code: Some("http_error"),
            error_message: Some("健康探测未返回 HTTP 2xx"),
        },
        Err(error) => ProbeResult {
            status: "unhealthy",
            latency_ms,
            http_status: None,
            error_code: Some(if error.is_timeout() {
                "timeout"
            } else {
                "network_error"
            }),
            error_message: Some(if error.is_timeout() {
                "健康探测超时"
            } else {
                "健康探测网络请求失败"
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{classify_response, execute_probe};
    use reqwest::StatusCode;
    use std::{
        format,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    /// 去掉地址门后此监听器会收到请求并返回 204，不能用连接失败冒充安全拒绝。
    #[tokio::test]
    async fn private_endpoint_is_rejected_before_any_network_request() {
        let hits = Arc::new(AtomicUsize::new(0));
        let observed = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route(
                    "/",
                    axum::routing::get(move || {
                        let observed = observed.clone();
                        async move {
                            observed.fetch_add(1, Ordering::SeqCst);
                            StatusCode::NO_CONTENT
                        }
                    }),
                ),
            )
            .await
            .unwrap();
        });
        let result = execute_probe(&endpoint).await;
        server.abort();
        assert_eq!(result.status, "unhealthy");
        assert_eq!(result.error_code, Some("unsafe_endpoint"));
        assert_eq!(hits.load(Ordering::SeqCst), 0, "地址拒绝前不能发送请求");
    }

    #[tokio::test]
    async fn unsafe_endpoint_forms_are_rejected_without_http_status() {
        for endpoint in [
            "invalid endpoint",
            "http://8.8.8.8/health",
            "https://127.0.0.1/health",
            "https://[::1]/health",
            "https://10.1.2.3/health",
            "https://169.254.169.254/health",
            "https://user:example@8.8.8.8/health",
            "https://8.8.8.8/health?target=localhost",
            "https://8.8.8.8/health#fragment",
        ] {
            let result = execute_probe(endpoint).await;
            assert_eq!(result.status, "unhealthy", "{endpoint}");
            assert_eq!(result.error_code, Some("unsafe_endpoint"), "{endpoint}");
            assert_eq!(result.http_status, None, "未发送请求不能伪造 HTTP 状态");
        }
    }

    /// 真实 HTTP 响应交给生产分类器，不能仅测试第三方 StatusCode 的 is_success。
    /// 此客户端仅做本地分类夹具；生产地址门由上面的独立拒绝实验验证。
    #[tokio::test]
    async fn response_classifier_records_success_http_error_redirect_and_network_error() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new()
                    .route(
                        "/ok",
                        axum::routing::get(|| async { StatusCode::NO_CONTENT }),
                    )
                    .route(
                        "/error",
                        axum::routing::get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
                    )
                    .route(
                        "/redirect",
                        axum::routing::get(|| async { (StatusCode::FOUND, [("location", "/ok")]) }),
                    ),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for (path, status, expected, code) in [
            ("ok", 204, "healthy", None),
            ("error", 503, "unhealthy", Some("http_error")),
            ("redirect", 302, "unhealthy", Some("http_error")),
        ] {
            let result = classify_response(client.get(format!("{base}/{path}")).send().await);
            assert_eq!(result.status, expected);
            assert_eq!(result.http_status, Some(status));
            assert_eq!(result.error_code, code);
        }
        server.abort();
        let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let refused = format!("http://{}", unused.local_addr().unwrap());
        drop(unused);
        let result = classify_response(client.get(refused).send().await);
        assert_eq!(result.status, "unhealthy");
        assert_eq!(result.error_code, Some("network_error"));
        assert_eq!(result.http_status, None);
    }
}
