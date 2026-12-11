use std::{env, format};

use axum::{
    Json,
    body::Body,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::{
    database::Database,
    service::{ServiceError, id, pool},
};

/// 此身份只由认证中间件构造，业务层不读取浏览器自行提供的用户 ID。
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountRole {
    Administrator,
    User,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Principal {
    pub(crate) user_id: String,
    pub(crate) role: AccountRole,
    #[serde(skip)]
    pub(crate) session_id: Option<String>,
}

impl Principal {
    pub fn user_id(&self) -> &str {
        &self.user_id
    }
    pub fn is_administrator(&self) -> bool {
        std::matches!(self.role, AccountRole::Administrator)
    }
}

/// 管理员引导令牌只从进程环境读取；请求头中的身份标识不能当作认证依据。
#[derive(Clone)]
pub struct AuthState {
    pub database: Database,
    admin_digest: Option<[u8; 32]>,
    admin_user_id: String,
}

impl AuthState {
    pub fn from_env(database: Database) -> Self {
        let admin_digest = env::var("PLATFORM_ADMIN_TOKEN")
            .ok()
            .filter(|value| value.len() >= 32)
            .map(|value| digest(&value));
        let admin_user_id =
            env::var("PLATFORM_ADMIN_USER_ID").unwrap_or_else(|_| "bootstrap_admin".to_owned());
        Self {
            database,
            admin_digest,
            admin_user_id,
        }
    }
}

pub async fn require_admin(
    State(state): State<AuthState>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(expected) = state.admin_digest else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "auth_not_configured",
            "请设置至少 32 字符的 PLATFORM_ADMIN_TOKEN",
        );
    };
    let Some(supplied) = bearer(&request) else {
        return error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "需要管理员 Bearer 凭证",
        );
    };
    if !equal_digest(&expected, &digest(supplied)) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "管理员凭证无效");
    }
    let Ok(actor) = HeaderValue::from_str(&state.admin_user_id) else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "auth_not_configured",
            "管理员身份配置无效",
        );
    };
    // 覆盖客户端自填身份，后续业务层仅接收认证后生成的调用者。
    request.headers_mut().insert("x-actor-id", actor);
    request.headers_mut().remove("x-agent-id");
    request.extensions_mut().insert(Principal {
        user_id: state.admin_user_id,
        role: AccountRole::Administrator,
        session_id: None,
    });
    next.run(request).await
}

/// 用户会话与管理引导令牌共用任务接口，但保持明确的身份类型。
pub async fn require_user(
    State(state): State<AuthState>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(supplied) = bearer(&request) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "请先登录");
    };
    let principal = if state
        .admin_digest
        .is_some_and(|expected| equal_digest(&expected, &digest(supplied)))
    {
        Principal {
            user_id: state.admin_user_id,
            role: AccountRole::Administrator,
            session_id: None,
        }
    } else {
        let Some(database) = state.database.pool() else {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "database_unavailable",
                "数据库未配置",
            );
        };
        let session = sqlx::query(
            "SELECT s.session_id, s.user_id FROM user_sessions s JOIN users u ON u.user_id = s.user_id WHERE s.session_hash = ? AND s.revoked_at IS NULL AND s.expires_at > CURRENT_TIMESTAMP AND u.status = 'active'",
        ).bind(hex_digest(supplied)).fetch_optional(database).await;
        match session {
            Ok(Some(row)) => {
                let Ok(user_id) = row.try_get::<String, _>("user_id") else {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_error",
                        "用户身份记录损坏",
                    );
                };
                let Ok(session_id) = row.try_get::<String, _>("session_id") else {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_error",
                        "会话记录损坏",
                    );
                };
                Principal {
                    user_id,
                    role: AccountRole::User,
                    session_id: Some(session_id),
                }
            }
            Ok(None) => {
                return error(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "会话无效、已过期或已退出",
                );
            }
            Err(_) => {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "database_unavailable",
                    "暂时无法验证会话",
                );
            }
        }
    };
    request.headers_mut().remove("x-actor-id");
    request.headers_mut().remove("x-agent-id");
    request.extensions_mut().insert(principal);
    // 会话响应和任务正文不进入共享缓存；原会话令牌也不通过日志输出。
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub async fn require_agent(
    State(state): State<AuthState>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(supplied) = bearer(&request) else {
        return error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "需要 Agent Bearer 凭证",
        );
    };
    let Some(database) = state.database.pool() else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "database_unavailable",
            "数据库未配置",
        );
    };
    let result: Result<Option<String>, _> = sqlx::query_scalar(
        "SELECT t.agent_id FROM agent_api_tokens t JOIN agents a ON a.agent_id = t.agent_id WHERE t.token_digest = ? AND t.status = 'active' AND t.revoked_at IS NULL AND t.expires_at > CURRENT_TIMESTAMP AND a.status IN ('active','paused')",
    ).bind(hex_digest(supplied)).fetch_optional(database).await;
    let agent_id = match result {
        Ok(Some(agent_id)) => agent_id,
        Ok(None) => {
            return error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Agent 凭证无效、过期或已撤销",
            );
        }
        Err(_) => {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "database_unavailable",
                "暂时无法验证 Agent 凭证",
            );
        }
    };
    let Ok(agent_header) = HeaderValue::from_str(&agent_id) else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Agent 身份记录损坏",
        );
    };
    request.headers_mut().remove("x-actor-id");
    request.headers_mut().insert("x-agent-id", agent_header);
    next.run(request).await
}

fn bearer(request: &axum::http::Request<Body>) -> Option<&str> {
    request
        .headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .filter(|value| !value.is_empty() && value.len() <= 512)
}

fn digest(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

fn equal_digest(left: &[u8; 32], right: &[u8; 32]) -> bool {
    left.iter()
        .zip(right)
        .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

pub(crate) fn hex_digest(value: &str) -> String {
    digest(value)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({"code": code, "message": message})),
    )
        .into_response()
}

#[derive(serde::Serialize)]
pub struct IssuedAgentToken {
    pub token_id: String,
    pub token: String,
}

pub async fn issue_agent_token(
    database: &Database,
    agent_id: &str,
) -> Result<IssuedAgentToken, ServiceError> {
    let database = pool(database)?;
    let mut transaction = database
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始签发凭证事务"))?;
    let row = sqlx::query("SELECT status FROM agents WHERE agent_id = ? FOR UPDATE")
        .bind(agent_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| ServiceError::internal("无法查询 Agent"))?
        .ok_or_else(|| ServiceError::not_found("Agent 不存在"))?;
    let status: String = row
        .try_get("status")
        .map_err(|_| ServiceError::internal("Agent 记录损坏"))?;
    if status != "active" {
        return Err(ServiceError::conflict("只能为启用的 Agent 签发凭证"));
    }
    let token_id = id("token");
    let token = format!(
        "agt_{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    sqlx::query("INSERT INTO agent_api_tokens (token_id, agent_id, token_digest, status, created_at, expires_at) VALUES (?, ?, ?, 'active', CURRENT_TIMESTAMP, DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 30 DAY))")
        .bind(&token_id).bind(agent_id).bind(hex_digest(&token))
        .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法保存 Agent 凭证摘要"))?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交凭证事务"))?;
    Ok(IssuedAgentToken { token_id, token })
}
