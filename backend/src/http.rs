use crate::auth::Principal;
mod model_limits;
mod planning;
use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, StatusCode},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Serialize;
use std::net::SocketAddr;

use crate::{
    database::Database,
    service::{
        AgentResultEnvelope, CreateCredentialRequest, CreateModelChannelRequest, CreateTaskRequest,
        RegisterAgentRequest, ServiceError, TransitionTaskRequest, append_execution_event,
        create_model_channel, create_model_credential, create_task, get_task, list_agents,
        list_model_channels, list_tasks, poll_agent_task, probe_model_channel, register_agent,
        submit_agent_result, transition_task,
    },
};

#[derive(Clone)]
struct AppState {
    database: Database,
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    service: &'static str,
    version: &'static str,
    status: &'static str,
}

#[derive(Debug, Serialize)]
struct ReadyResponse {
    status: &'static str,
    database: &'static str,
}

#[derive(Debug, Serialize)]
struct ErrorResponse {
    code: &'static str,
    message: String,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn unauthorized(message: String) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message,
        }
    }

    fn from_service(error: ServiceError) -> Self {
        // 内部错误统一映射稳定 HTTP 状态，浏览器不接收数据库驱动或供应商原始错误。
        let status = match error.code {
            "database_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
            "invalid_argument" => StatusCode::BAD_REQUEST,
            "unauthorized" => StatusCode::UNAUTHORIZED,
            "forbidden" => StatusCode::FORBIDDEN,
            "rate_limited" => StatusCode::TOO_MANY_REQUESTS,
            "not_found" => StatusCode::NOT_FOUND,
            "conflict" => StatusCode::CONFLICT,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self {
            status,
            code: error.code,
            message: error.message,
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

#[derive(Debug, serde::Deserialize)]
struct ExecutionEventRequest {
    event_type: String,
    event_data: serde_json::Value,
}

pub fn router(database: Database) -> Router {
    // 按普通用户、管理员和 Agent 分别挂认证中间件；处理函数接收认证后的身份。
    let auth = crate::auth::AuthState::from_env(database.clone());
    let state = AppState { database };

    // 所有业务接口都从数据库服务层读取；前端和 Agent 不直接连接 MySQL。
    let user_routes = Router::new()
        .route("/api/v1/auth/me", get(get_current_user))
        .route("/api/v1/auth/logout", post(post_logout))
        .route("/api/v1/tasks", get(get_tasks).post(post_task))
        .route("/api/v1/agent-catalog", get(get_agent_catalog))
        .route(
            "/api/v1/organizations",
            get(get_organizations).post(post_organization),
        )
        .route("/api/v1/organizations/invitations", get(get_my_invitations))
        .route(
            "/api/v1/organizations/{organization_id}",
            get(get_organization).put(put_organization),
        )
        .route(
            "/api/v1/organizations/{organization_id}/invitations",
            post(post_organization_invitation),
        )
        .route(
            "/api/v1/organizations/{organization_id}/invitations/{invitation_id}",
            axum::routing::delete(delete_organization_invitation),
        )
        .route(
            "/api/v1/organizations/{organization_id}/members/{user_id}",
            axum::routing::put(put_organization_member),
        )
        .route(
            "/api/v1/organizations/{organization_id}/owner",
            post(post_transfer_organization_owner),
        )
        .route(
            "/api/v1/organizations/{organization_id}/leave",
            post(post_leave_organization),
        )
        .route(
            "/api/v1/organization-invitations/{invitation_id}/accept",
            post(post_accept_organization_invitation),
        )
        .route("/api/v1/tasks/{task_id}", get(get_one_task))
        .route("/api/v1/tasks/{task_id}/agreement", get(get_task_agreement))
        .route(
            "/api/v1/tasks/{task_id}/plan-proposals",
            get(planning::list).post(planning::generate),
        )
        .route("/api/v1/tasks/{task_id}/versions", post(post_task_version))
        .route(
            "/api/v1/tasks/{task_id}/steps",
            get(get_task_steps).post(post_task_plan),
        )
        .route("/api/v1/tasks/{task_id}/artifacts", get(get_task_artifacts))
        .route("/api/v1/tasks/{task_id}/review", post(post_task_review))
        .route("/api/v1/tasks/{task_id}/reviews", get(get_task_reviews))
        .route(
            "/api/v1/tasks/{task_id}/executions",
            get(get_task_executions),
        )
        .route("/api/v1/tasks/{task_id}/events", get(get_task_events))
        .route(
            "/api/v1/tasks/{task_id}/model-calls",
            get(get_task_model_calls),
        )
        .route("/api/v1/tasks/{task_id}/files", post(post_task_file))
        .route(
            "/api/v1/tasks/{task_id}/files/{file_id}/grant",
            post(post_task_file_grant),
        )
        .route(
            "/api/v1/executions/{execution_id}/retry",
            post(post_execution_retry),
        )
        .route(
            "/api/v1/executions/{execution_id}/cancel",
            post(post_execution_cancel),
        )
        .route(
            "/api/v1/executions/{execution_id}/input",
            get(get_execution_input),
        )
        .route(
            "/api/v1/tasks/{task_id}/transition",
            post(post_task_transition),
        )
        .route("/api/v1/settlement/network", get(get_settlement_network))
        .route("/api/v1/tasks/{task_id}/settlement", get(get_settlement))
        .route(
            "/api/v1/tasks/{task_id}/settlement/binding",
            post(post_settlement_binding),
        )
        .route(
            "/api/v1/tasks/{task_id}/settlement/sync",
            post(post_settlement_sync),
        )
        .route(
            "/api/v1/tasks/{task_id}/settlement/intents",
            post(post_settlement_intent),
        )
        .route(
            "/api/v1/tasks/{task_id}/settlement/intents/{intent_id}/relay",
            post(post_settlement_relay),
        )
        .route(
            "/api/v1/tasks/{task_id}/settlement/intents/{intent_id}/confirm",
            post(post_settlement_confirm),
        )
        .route(
            "/api/v1/tasks/{task_id}/settlement/intents/{intent_id}/expire",
            post(post_settlement_expire),
        )
        .route_layer(middleware::from_fn_with_state(
            auth.clone(),
            crate::auth::require_user,
        ));
    // 运维接口不接受普通钱包会话；普通用户无须加载模型凭证、Agent 令牌。
    let admin_routes = Router::new()
        .route(
            "/api/v1/model-calls/{call_id}/reconciliation",
            get(get_model_reconciliation).post(post_model_reconciliation),
        )
        .route("/api/v1/agents", get(get_agents).post(post_agent))
        .route(
            "/api/v1/agents/{agent_id}/versions",
            get(get_agent_versions).post(post_agent_version),
        )
        .route(
            "/api/v1/agents/{agent_id}/health",
            get(get_agent_health).post(post_agent_health_check),
        )
        .route(
            "/api/v1/model-channels",
            get(get_model_channels).post(post_model_channel),
        )
        .route(
            "/api/v1/model-channels/{channel_id}/health",
            post(post_model_channel_health),
        )
        .route(
            "/api/v1/model-channels/{channel_id}/models",
            get(get_channel_models).put(put_channel_model),
        )
        .route(
            "/api/v1/model-channels/{channel_id}/limits",
            get(model_limits::get).put(model_limits::put),
        )
        .route(
            "/api/v1/model-credentials",
            get(get_model_credentials).post(post_model_credential),
        )
        .route(
            "/api/v1/model-credentials/{credential_id}",
            axum::routing::delete(delete_model_credential),
        )
        .route(
            "/api/v1/agents/{agent_id}/tokens",
            get(get_agent_tokens).post(post_agent_token),
        )
        .route(
            "/api/v1/agents/{agent_id}/tokens/{token_id}",
            axum::routing::delete(delete_agent_token),
        )
        .route(
            "/api/v1/agents/{agent_id}/availability",
            axum::routing::put(put_agent_availability),
        )
        .route(
            "/api/v1/agents/{agent_id}/model-policy",
            get(get_model_policy).put(put_model_policy),
        )
        .route_layer(middleware::from_fn_with_state(
            auth.clone(),
            crate::auth::require_admin,
        ));
    // Agent 路由只授予执行与模型代理入口，不能借 Agent 凭证访问运维配置。
    let agent_routes = Router::new()
        .route(
            "/api/v1/executions/{execution_id}/events",
            post(post_execution_event),
        )
        .route(
            "/api/v1/executions/{execution_id}/heartbeat",
            post(post_execution_heartbeat),
        )
        .route("/api/v1/agent/inbox", get(get_agent_inbox))
        .route(
            "/api/v1/executions/{execution_id}/result",
            post(post_agent_result),
        )
        .route(
            "/api/v1/executions/{execution_id}/files",
            post(post_execution_file),
        )
        .route("/api/v1/agent/model/chat", post(post_model_chat))
        .route("/api/v1/agent/model/calls", get(get_agent_model_call))
        .route_layer(middleware::from_fn_with_state(
            auth,
            crate::auth::require_agent,
        ));
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/api/v1/auth/wallet/challenge", post(post_wallet_challenge))
        .route("/api/v1/auth/wallet/login", post(post_wallet_login))
        // 公开健康与钱包登录入口单独注册，业务路由合并时保留各自认证边界。
        .merge(user_routes)
        .merge(admin_routes)
        .merge(agent_routes)
        .layer(middleware::from_fn(disable_cache))
        .with_state(state)
}

async fn disable_cache(request: axum::extract::Request, next: middleware::Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

fn login_origin(headers: &HeaderMap) -> Result<&str, ApiError> {
    headers
        .get("origin")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            ApiError::from_service(ServiceError::forbidden("钱包登录需要 Origin 请求头"))
        })
}

async fn post_wallet_challenge(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<crate::wallet_login::ChallengeRequest>,
) -> Result<Json<crate::wallet_login::ChallengeResponse>, ApiError> {
    // 使用真实 TCP 对端进行限流，浏览器可填写的转发头不作为可信来源。
    Ok(Json(
        crate::wallet_login::challenge(
            &state.database,
            peer.ip(),
            login_origin(&headers)?,
            request,
        )
        .await
        .map_err(ApiError::from_service)?,
    ))
}

async fn post_wallet_login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<crate::wallet_login::LoginRequest>,
) -> Result<Json<crate::wallet_login::LoginResponse>, ApiError> {
    // 只验证登录挑战签名，成功后返回平台会话，不向钱包请求资金签名。
    Ok(Json(
        crate::wallet_login::login(&state.database, peer.ip(), login_origin(&headers)?, request)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_current_user(Extension(principal): Extension<Principal>) -> Json<Principal> {
    Json(principal)
}

// 钱包端只接收公开网络标识和交易消息，RPC URL 与服务凭证始终留在后端。
async fn get_settlement_network() -> Result<Json<crate::settlement::ChainIdentity>, ApiError> {
    Ok(Json(
        crate::settlement::network().map_err(ApiError::from_service)?,
    ))
}
async fn get_settlement(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
) -> Result<Json<crate::settlement::SettlementView>, ApiError> {
    Ok(Json(
        crate::settlement::view(&state.database, &principal, &task_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}
async fn post_settlement_binding(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
    Json(request): Json<crate::settlement::BindingRequest>,
) -> Result<Json<crate::settlement::Binding>, ApiError> {
    // 资金冻结由任务写权限和已验证参与钱包共同约束，不能只检查登录成功。
    Ok(Json(
        crate::settlement::bind(&state.database, &principal, &task_id, request)
            .await
            .map_err(ApiError::from_service)?,
    ))
}
async fn post_settlement_sync(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // 先授权资金事实读取，再调用受信 RPC 核验，不把普通刷新当作转账。
    crate::settlement::authorize_read(&state.database, &principal, &task_id)
        .await
        .map_err(ApiError::from_service)?;
    Ok(Json(
        crate::settlement::synchronize(&state.database, &task_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}
async fn post_settlement_intent(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<crate::settlement::IntentRequest>,
) -> Result<Json<crate::settlement::IntentView>, ApiError> {
    // 保持用户原幂等键，交易准备只给出固定消息，签名由钱包完成。
    Ok(Json(
        crate::settlement::prepare(
            &state.database,
            &principal,
            &task_id,
            idempotency_key(&headers)?,
            request,
        )
        .await
        .map_err(ApiError::from_service)?,
    ))
}
async fn post_settlement_relay(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path((task_id, intent_id)): Path<(String, String)>,
    Json(request): Json<crate::settlement::SignedTransactionRequest>,
) -> Result<Json<crate::settlement::IntentView>, ApiError> {
    // 只接收原意图的签名交易，由资金模块核对正文和钱包后登记广播。
    Ok(Json(
        crate::settlement::relay(&state.database, &principal, &task_id, &intent_id, request)
            .await
            .map_err(ApiError::from_service)?,
    ))
}
async fn post_settlement_confirm(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path((task_id, intent_id)): Path<(String, String)>,
) -> Result<Json<crate::settlement::IntentView>, ApiError> {
    // 确认查询以意图中保存的签名为准，接口不接受任意外部成功签名。
    Ok(Json(
        crate::settlement::confirm(&state.database, &principal, &task_id, &intent_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}
async fn post_settlement_expire(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path((task_id, intent_id)): Path<(String, String)>,
) -> Result<Json<crate::settlement::IntentView>, ApiError> {
    Ok(Json(
        crate::settlement::expire_prepared(&state.database, &principal, &task_id, &intent_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_logout(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
) -> Result<StatusCode, ApiError> {
    crate::permissions::logout(&state.database, &principal)
        .await
        .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn health() -> Json<HealthResponse> {
    // 健康检查只说明进程还活着，不把数据库不可用误报成服务已就绪。
    Json(HealthResponse {
        service: "platform-backend",
        version: env!("CARGO_PKG_VERSION"),
        status: "ok",
    })
}

async fn ready(State(state): State<AppState>) -> impl IntoResponse {
    let database_available = state.database.is_available().await;
    let response = if database_available {
        ReadyResponse {
            status: "ready",
            database: "available",
        }
    } else {
        ReadyResponse {
            status: "not_ready",
            database: "unavailable",
        }
    };
    let status = if database_available {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(response))
}

fn actor_id(headers: &HeaderMap) -> Result<String, ApiError> {
    // 这个头已由管理认证中间件覆盖，业务不能直接信任客户端自报操作者。
    headers
        .get("x-actor-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| ApiError::unauthorized("写操作需要 X-Actor-Id".to_owned()))
}

fn agent_id(headers: &HeaderMap) -> Result<String, ApiError> {
    // 这个头已由 Agent 认证中间件设置，执行归属仍要在业务层单独检查。
    headers
        .get("x-agent-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| ApiError::unauthorized("Agent 请求需要 X-Agent-Id".to_owned()))
}

async fn get_agents(
    State(state): State<AppState>,
) -> Result<Json<Vec<crate::service::AgentView>>, ApiError> {
    Ok(Json(
        list_agents(&state.database)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_agent_catalog(
    State(state): State<AppState>,
) -> Result<Json<Vec<crate::service::AgentCandidate>>, ApiError> {
    Ok(Json(
        crate::service::catalog(&state.database)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_organizations(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Vec<crate::organizations::OrganizationView>>, ApiError> {
    Ok(Json(
        crate::organizations::list(&state.database, &principal)
            .await
            .map_err(ApiError::from_service)?,
    ))
}
async fn post_organization(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<crate::organizations::CreateRequest>,
) -> Result<Json<crate::organizations::OrganizationView>, ApiError> {
    Ok(Json(
        crate::organizations::create(
            &state.database,
            &principal,
            idempotency_key(&headers)?,
            request,
        )
        .await
        .map_err(ApiError::from_service)?,
    ))
}
async fn get_organization(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(organization_id): Path<String>,
) -> Result<Json<crate::organizations::OrganizationDetail>, ApiError> {
    Ok(Json(
        crate::organizations::detail(&state.database, &principal, &organization_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}
async fn put_organization(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(organization_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<crate::organizations::RenameRequest>,
) -> Result<StatusCode, ApiError> {
    crate::organizations::rename(
        &state.database,
        &principal,
        &organization_id,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn post_organization_invitation(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(organization_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<crate::organizations::InviteRequest>,
) -> Result<Json<crate::organizations::InvitationView>, ApiError> {
    Ok(Json(
        crate::organizations::invite(
            &state.database,
            &principal,
            &organization_id,
            idempotency_key(&headers)?,
            request,
        )
        .await
        .map_err(ApiError::from_service)?,
    ))
}
async fn get_my_invitations(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Vec<crate::organizations::InvitationView>>, ApiError> {
    Ok(Json(
        crate::organizations::invitations(&state.database, &principal)
            .await
            .map_err(ApiError::from_service)?,
    ))
}
async fn post_accept_organization_invitation(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(invitation_id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    crate::organizations::accept(
        &state.database,
        &principal,
        &invitation_id,
        idempotency_key(&headers)?,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn delete_organization_invitation(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path((organization_id, invitation_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(request): Json<crate::organizations::VersionRequest>,
) -> Result<StatusCode, ApiError> {
    crate::organizations::revoke(
        &state.database,
        &principal,
        &organization_id,
        &invitation_id,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn put_organization_member(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path((organization_id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(request): Json<crate::organizations::MemberRequest>,
) -> Result<StatusCode, ApiError> {
    crate::organizations::change_member(
        &state.database,
        &principal,
        &organization_id,
        &user_id,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn post_transfer_organization_owner(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(organization_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<crate::organizations::TransferRequest>,
) -> Result<StatusCode, ApiError> {
    crate::organizations::transfer(
        &state.database,
        &principal,
        &organization_id,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn post_leave_organization(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(organization_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<crate::organizations::VersionRequest>,
) -> Result<StatusCode, ApiError> {
    crate::organizations::leave(
        &state.database,
        &principal,
        &organization_id,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<RegisterAgentRequest>,
) -> Result<(StatusCode, Json<crate::service::AgentView>), ApiError> {
    let actor = actor_id(&headers)?;
    // 登记可能因响应丢失而重试；同一管理操作者必须复用原键取回原 Agent。
    let agent = register_agent(&state.database, &actor, idempotency_key(&headers)?, request)
        .await
        .map_err(ApiError::from_service)?;
    Ok((StatusCode::CREATED, Json(agent)))
}

async fn get_agent_versions(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> Result<Json<Vec<crate::service::AgentVersionView>>, ApiError> {
    Ok(Json(
        crate::service::list_agent_versions(&state.database, &agent_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_agent_version(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<crate::service::PublishAgentVersionRequest>,
) -> Result<(StatusCode, Json<crate::service::AgentVersionView>), ApiError> {
    let actor = actor_id(&headers)?;
    let key = idempotency_key(&headers)?;
    let version =
        crate::service::publish_agent_version(&state.database, &agent_id, &actor, key, request)
            .await
            .map_err(ApiError::from_service)?;
    Ok((StatusCode::CREATED, Json(version)))
}

async fn get_agent_health(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> Result<Json<crate::service::AgentHealthView>, ApiError> {
    Ok(Json(
        crate::service::get_agent_health(&state.database, &agent_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_agent_health_check(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<crate::service::AgentHealthView>, ApiError> {
    let actor = actor_id(&headers)?;
    Ok(Json(
        crate::service::probe_agent_health(&state.database, &agent_id, &actor)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_tasks(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Vec<crate::service::TaskView>>, ApiError> {
    Ok(Json(
        list_tasks(&state.database, &principal)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_task(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<CreateTaskRequest>,
) -> Result<(StatusCode, Json<crate::service::TaskView>), ApiError> {
    let idempotency_key = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            ApiError::from_service(ServiceError {
                code: "invalid_argument",
                message: "缺少 Idempotency-Key".to_owned(),
            })
        })?;
    let task = create_task(&state.database, &principal, request, idempotency_key)
        .await
        .map_err(ApiError::from_service)?;
    Ok((StatusCode::CREATED, Json(task)))
}

async fn get_one_task(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
) -> Result<Json<crate::service::TaskView>, ApiError> {
    Ok(Json(
        get_task(&state.database, &task_id, &principal)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_task_steps(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
) -> Result<Json<Vec<crate::scheduler::StepView>>, ApiError> {
    // 先验证任务读取范围，再取当前计划，不能只凭步骤接口地址绕过权限。
    crate::permissions::require_read(&state.database, &principal, &task_id)
        .await
        .map_err(ApiError::from_service)?;
    Ok(Json(
        crate::scheduler::steps(&state.database, &task_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_task_agreement(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
) -> Result<Json<crate::agreement::AgreementView>, ApiError> {
    // 约定包含任务需求，读取前同样要验证任务成员范围。
    crate::permissions::require_read(&state.database, &principal, &task_id)
        .await
        .map_err(ApiError::from_service)?;
    Ok(Json(
        crate::agreement::current(&state.database, &task_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_task_version(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<crate::agreement::NewVersionRequest>,
) -> Result<StatusCode, ApiError> {
    crate::agreement::create_version(
        &state.database,
        &task_id,
        &principal,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_task_plan(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Extension(principal): Extension<Principal>,
    Json(plan): Json<crate::scheduler::PlanRequest>,
) -> Result<StatusCode, ApiError> {
    // 保存的是用户明确确认的正式步骤，仍由服务层校验版本、依赖与共同预算。
    crate::scheduler::save_plan(&state.database, &task_id, &principal, plan)
        .await
        .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn get_task_artifacts(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Vec<crate::review::ArtifactView>>, ApiError> {
    // 文件编号属于任务业务数据，列产物之前先检查任务读取权限。
    crate::permissions::require_read(&state.database, &principal, &task_id)
        .await
        .map_err(ApiError::from_service)?;
    Ok(Json(
        crate::review::artifacts(&state.database, &task_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_task_executions(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Vec<crate::execution::ExecutionView>>, ApiError> {
    // 执行历史和失败信息只给当前有任务读取权的身份。
    crate::permissions::require_read(&state.database, &principal, &task_id)
        .await
        .map_err(ApiError::from_service)?;
    Ok(Json(
        crate::execution::list(&state.database, &task_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_task_events(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Vec<crate::execution::EventView>>, ApiError> {
    // 事件正文可能包含业务进度，读取范围跟随任务权限。
    crate::permissions::require_read(&state.database, &principal, &task_id)
        .await
        .map_err(ApiError::from_service)?;
    Ok(Json(
        crate::execution::events(&state.database, &task_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_task_reviews(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Vec<crate::review::ReviewView>>, ApiError> {
    // 验收历史也属于任务内容，先授权再读取当前版本记录。
    crate::permissions::require_read(&state.database, &principal, &task_id)
        .await
        .map_err(ApiError::from_service)?;
    Ok(Json(
        crate::review::history(&state.database, &task_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_execution_retry(
    State(state): State<AppState>,
    Path(execution_id): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<crate::execution::RecoveryRequest>,
) -> Result<StatusCode, ApiError> {
    // 人工恢复附带证据和原键；服务层为新代次排队，保留原执行账本。
    crate::execution::retry(
        &state.database,
        &execution_id,
        &principal,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_execution_cancel(
    State(state): State<AppState>,
    Path(execution_id): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<crate::execution::CancellationRequest>,
) -> Result<(StatusCode, Json<crate::execution::CancellationView>), ApiError> {
    // 此请求只发出停止执行信号，不表示链上资金已经退款。
    let cancellation = crate::execution::request_cancellation(
        &state.database,
        &execution_id,
        &principal,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok((StatusCode::ACCEPTED, Json(cancellation)))
}

async fn get_execution_input(
    State(state): State<AppState>,
    Path(execution_id): Path<String>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<crate::execution::InputSnapshotView>, ApiError> {
    Ok(Json(
        crate::execution::input_snapshot(&state.database, &execution_id, &principal)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_execution_heartbeat(
    State(state): State<AppState>,
    Path(execution_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<crate::execution::HeartbeatResponse>, ApiError> {
    // Agent 身份取自认证头，心跳由执行账本确认归属、期限和取消状态。
    let agent = agent_id(&headers)?;
    let response = crate::execution::heartbeat(&state.database, &execution_id, &agent)
        .await
        .map_err(ApiError::from_service)?;
    Ok(Json(response))
}

async fn post_task_review(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(review): Json<crate::review::ReviewRequest>,
) -> Result<StatusCode, ApiError> {
    // 验收结论和产物清单一并交给服务层核对，不由 HTTP 处理函数直接改状态。
    crate::review::review(
        &state.database,
        &task_id,
        &principal,
        idempotency_key(&headers)?,
        review,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_task_transition(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
    Json(request): Json<TransitionTaskRequest>,
) -> Result<Json<crate::service::TaskView>, ApiError> {
    Ok(Json(
        transition_task(&state.database, &task_id, &principal, request)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

fn idempotency_key(headers: &HeaderMap) -> Result<&str, ApiError> {
    // 写请求必须带稳定原键，网络结果未知时客户端应复用该键查询或重试。
    headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::from_service(ServiceError::invalid("缺少 Idempotency-Key")))
}

async fn get_model_channels(
    State(state): State<AppState>,
) -> Result<Json<Vec<crate::service::ModelChannelView>>, ApiError> {
    Ok(Json(
        list_model_channels(&state.database)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_model_channel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateModelChannelRequest>,
) -> Result<(StatusCode, Json<crate::service::ModelChannelView>), ApiError> {
    let _actor = actor_id(&headers)?;
    let channel = create_model_channel(&state.database, request)
        .await
        .map_err(ApiError::from_service)?;
    Ok((StatusCode::CREATED, Json(channel)))
}

/// 目录沿用管理员认证边界；普通用户和 Agent 不读取渠道能力及管理表单。
async fn get_channel_models(
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
) -> Result<Json<Vec<crate::models::catalog::ModelView>>, ApiError> {
    Ok(Json(
        crate::models::catalog::list(&state.database, &channel_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn put_channel_model(
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<crate::models::catalog::SaveModelRequest>,
) -> Result<StatusCode, ApiError> {
    crate::models::catalog::save(
        &state.database,
        &channel_id,
        &principal.user_id,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_model_channel_health(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<crate::service::ModelChannelView>, ApiError> {
    let actor = actor_id(&headers)?;
    Ok(Json(
        probe_model_channel(&state.database, &channel_id, &actor)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_model_credential(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateCredentialRequest>,
) -> Result<StatusCode, ApiError> {
    let _actor = actor_id(&headers)?;
    create_model_credential(&state.database, request)
        .await
        .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_execution_event(
    State(state): State<AppState>,
    Path(execution_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<ExecutionEventRequest>,
) -> Result<StatusCode, ApiError> {
    // 先验证执行归属；平台保留的取消和超时事件仍由服务层拒绝 Agent 伪造。
    let agent = agent_id(&headers)?;
    crate::service::check_execution_owner(&state.database, &execution_id, &agent)
        .await
        .map_err(ApiError::from_service)?;
    append_execution_event(
        &state.database,
        &execution_id,
        &request.event_type,
        request.event_data,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_agent_token(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> Result<(StatusCode, Json<crate::auth::IssuedAgentToken>), ApiError> {
    // 明文令牌只在签发响应中出现，后续管理列表不能再次读回。
    let issued = crate::auth::issue_agent_token(&state.database, &agent_id)
        .await
        .map_err(ApiError::from_service)?;
    Ok((StatusCode::CREATED, Json(issued)))
}

async fn get_model_policy(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> Result<Json<crate::models::ModelPolicy>, ApiError> {
    Ok(Json(
        crate::models::get_policy(&state.database, &agent_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn put_agent_availability(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<crate::administration::AgentAvailability>,
) -> Result<StatusCode, ApiError> {
    let actor = actor_id(&headers)?;
    crate::administration::set_agent_availability(
        &state.database,
        &agent_id,
        &actor,
        request.enabled,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn get_agent_tokens(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> Result<Json<Vec<crate::administration::TokenView>>, ApiError> {
    Ok(Json(
        crate::administration::tokens(&state.database, &agent_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn delete_agent_token(
    State(state): State<AppState>,
    Path((agent_id, token_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    crate::administration::revoke_token(&state.database, &agent_id, &token_id)
        .await
        .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn get_model_credentials(
    State(state): State<AppState>,
) -> Result<Json<Vec<crate::administration::CredentialView>>, ApiError> {
    Ok(Json(
        crate::administration::credentials(&state.database)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn delete_model_credential(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(credential_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    // 管理员身份由认证中间件注入；审计不用客户端自填的操作者名称。
    let actor = actor_id(&headers)?;
    crate::administration::revoke_credential(&state.database, &credential_id, &actor)
        .await
        .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn put_model_policy(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    Json(policy): Json<crate::models::ModelPolicy>,
) -> Result<StatusCode, ApiError> {
    // 将候选优先级保存到该 Agent 的数据库策略，后续请求按策略选择可用渠道。
    crate::models::put_policy(&state.database, &agent_id, policy)
        .await
        .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 只有管理认证路由能进入费用核对，操作者来自 Principal。
async fn post_model_reconciliation(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(call_id): Path<String>,
    Json(request): Json<crate::models::ReconcileRequest>,
) -> Result<StatusCode, ApiError> {
    // 管理员凭账单证据核对费用，普通任务成员不能直接释放未知预留。
    crate::models::reconcile(
        &state.database,
        &principal,
        &call_id,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn get_model_reconciliation(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(call_id): Path<String>,
) -> Result<Json<crate::models::ReconciliationRecord>, ApiError> {
    Ok(Json(
        crate::models::get_reconciliation(&state.database, &principal, &call_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_task_model_calls(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
    Query(query): Query<crate::models::HistoryQuery>,
) -> Result<Json<crate::models::ModelCallPage>, ApiError> {
    Ok(Json(
        crate::models::list_calls(&state.database, &principal, &task_id, query)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_agent_model_call(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<crate::models::CallLookup>,
) -> Result<Json<platform_agent_sdk::ModelCallRecord>, ApiError> {
    // 查询原请求状态不要求重新运行任务，也不会触发供应商调用。
    let agent = agent_id(&headers)?;
    let version = headers
        .get("x-agent-version-id")
        .and_then(|value| value.to_str().ok());
    Ok(Json(
        crate::models::lookup_call(&state.database, &agent, version, query)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_model_chat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<crate::models::ChatRequest>,
) -> Result<Json<platform_agent_sdk::ModelResponse>, ApiError> {
    // 把已认证 Agent 与进程版本传入模型入口，服务端独立核对执行和预算。
    let agent = agent_id(&headers)?;
    let version = headers
        .get("x-agent-version-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty());
    Ok(Json(
        crate::models::chat(&state.database, &agent, version, request)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn get_agent_inbox(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    // 没有可领取任务时返回 204，和请求失败分开，便于运行时正常轮询。
    let agent = agent_id(&headers)?;
    let version = headers
        .get("x-agent-version-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty());
    match poll_agent_task(&state.database, &agent, version)
        .await
        .map_err(ApiError::from_service)?
    {
        Some(task) => Ok((StatusCode::OK, Json(task)).into_response()),
        None => Ok(StatusCode::NO_CONTENT.into_response()),
    }
}

async fn post_agent_result(
    State(state): State<AppState>,
    Path(execution_id): Path<String>,
    headers: HeaderMap,
    Json(mut envelope): Json<AgentResultEnvelope>,
) -> Result<StatusCode, ApiError> {
    let agent = agent_id(&headers)?;
    // 路径中的 execution_id 与回执正文必须一致，防止把结果投递到另一条执行记录。
    if envelope.task.execution_id != execution_id {
        return Err(ApiError::from_service(ServiceError {
            code: "invalid_argument",
            message: "路径 execution_id 与回执不一致".to_owned(),
        }));
    }
    envelope.request_id = envelope.request_id.trim().to_owned();
    let version = headers
        .get("x-agent-version-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty());
    submit_agent_result(&state.database, &agent, version, envelope)
        .await
        .map_err(ApiError::from_service)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
struct ArtifactUploadQuery {
    filename: String,
    content_type: String,
}

async fn post_task_file(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path(task_id): Path<String>,
    Query(query): Query<ArtifactUploadQuery>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Result<Json<platform_agent_sdk::ArtifactRef>, ApiError> {
    // 输入文件上传沿用当前用户及稳定上传键，传输不直接改写任务约定。
    let upload_key = idempotency_key(&headers)?;
    Ok(Json(
        crate::task_files::upload(
            &state.database,
            &principal,
            &task_id,
            &query.filename,
            &query.content_type,
            upload_key,
            body,
        )
        .await
        .map_err(ApiError::from_service)?,
    ))
}

async fn post_task_file_grant(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Path((task_id, file_id)): Path<(String, String)>,
) -> Result<Json<platform_agent_sdk::FileGrant>, ApiError> {
    // 只为本任务可读文件签发限时链接，不能凭 file_id 获取全站文件。
    Ok(Json(
        crate::task_files::preview(&state.database, &principal, &task_id, &file_id)
            .await
            .map_err(ApiError::from_service)?,
    ))
}

async fn post_execution_file(
    State(state): State<AppState>,
    Path(execution_id): Path<String>,
    Query(query): Query<ArtifactUploadQuery>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Result<Json<platform_agent_sdk::ArtifactRef>, ApiError> {
    // 先校验执行资格，再流式转发；上传完成后还要复查取消、租约和版本。
    let agent = agent_id(&headers)?;
    let upload_key = idempotency_key(&headers)?;
    let version = headers
        .get("x-agent-version-id")
        .and_then(|value| value.to_str().ok());
    let task_id =
        crate::execution::authorize_delivery(&state.database, &execution_id, &agent, version)
            .await
            .map_err(ApiError::from_service)?;
    let file = crate::file_client::FileServiceClient::from_env()
        .map_err(ApiError::from_service)?
        .upload_stream(
            &task_id,
            &agent,
            &query.filename,
            &query.content_type,
            upload_key,
            body,
        )
        .await
        .map_err(ApiError::from_service)?;
    // 传输期间可能到期、取消或改派；残留文件保留核对，不把它作为有效产物返回。
    crate::execution::authorize_delivery(&state.database, &execution_id, &agent, version)
        .await
        .map_err(ApiError::from_service)?;
    Ok(Json(file))
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use crate::database::Database;

    use super::router;

    #[tokio::test]
    async fn health_route_returns_process_status_without_a_database() {
        let response = router(Database::unconfigured())
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .expect("测试请求应该有效"),
            )
            .await
            .expect("路由应该返回响应");
        assert_eq!(response.status(), StatusCode::OK);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("响应体应该可读取")
            .to_bytes();
        let health: serde_json::Value =
            serde_json::from_slice(&body).expect("响应体应该是健康状态 JSON");
        assert_eq!(health["service"], "platform-backend");
        assert_eq!(health["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(health["status"], "ok");
    }

    #[tokio::test]
    async fn ready_route_reports_missing_database() {
        let response = router(Database::unconfigured())
            .oneshot(
                Request::builder()
                    .uri("/ready")
                    .body(Body::empty())
                    .expect("测试请求应该有效"),
            )
            .await
            .expect("路由应该返回响应");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("响应体应该可读取")
            .to_bytes();
        let ready: serde_json::Value =
            serde_json::from_slice(&body).expect("响应体应该是 readiness JSON");
        assert_eq!(ready["status"], "not_ready");
        assert_eq!(ready["database"], "unavailable");
    }
}
