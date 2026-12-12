//! 管理员路由统一认证；表单版本与幂等键由业务事务核对。
use super::*;
use crate::models::limits::{LimitsView, SaveLimitsRequest};

pub(super) async fn get(
    State(state): State<AppState>,
    Path(channel): Path<String>,
) -> Result<Json<LimitsView>, ApiError> {
    // 此入口挂在管理员路由下；普通用户和 Agent 不能读取管理配置。
    crate::models::limits::get(&state.database, &channel)
        .await
        .map(Json)
        .map_err(ApiError::from_service)
}
pub(super) async fn put(
    State(state): State<AppState>,
    Path(channel): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<SaveLimitsRequest>,
) -> Result<StatusCode, ApiError> {
    // 不相信浏览器自填操作者，审计只取认证得到的管理员身份。
    // 请求键缺失会在进入保存事务前拒绝；响应丢失后应携原键和原正文重试。
    crate::models::limits::save(
        &state.database,
        &channel,
        &principal.user_id,
        idempotency_key(&headers)?,
        request,
    )
    .await
    .map_err(ApiError::from_service)?;
    // 业务层提交成功（包括确认原请求已成功）后，才向页面返回 204。
    Ok(StatusCode::NO_CONTENT)
}
