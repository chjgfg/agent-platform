//! 规划接口复用钱包会话与任务对象权限；幂等键由用户请求明确携带。
use super::*;
use crate::planning::{ProposalRequest, ProposalView};

pub(super) async fn generate(
    State(state): State<AppState>,
    Path(task): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<ProposalRequest>,
) -> Result<Json<ProposalView>, ApiError> {
    // 规划请求沿用用户身份和原幂等键，生成建议不会自动保存正式步骤。
    let key = idempotency_key(&headers)?;
    crate::planning::generate(&state.database, &task, &principal, key, request)
        .await
        .map(Json)
        .map_err(ApiError::from_service)
}
pub(super) async fn list(
    State(state): State<AppState>,
    Path(task): Path<String>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Vec<ProposalView>>, ApiError> {
    crate::planning::list(&state.database, &task, &principal)
        .await
        .map(Json)
        .map_err(ApiError::from_service)
}
