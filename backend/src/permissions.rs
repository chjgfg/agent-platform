//! 任务权限集中在这里，查询过滤和事务内写权限遵循同一套业务规则。
use sqlx::{MySql, Row, Transaction};

use crate::{
    auth::Principal,
    database::Database,
    service::{ServiceError, pool},
};

#[derive(Clone, Copy)]
pub enum TaskAccess {
    Read,
    Write,
}

/// 列表在 SQL 内筛选，不把其他用户的任务先读出再交给浏览器过滤。
/// 只允许已知角色；未来增加的角色默认无权限。
pub(crate) const VISIBLE_TASK: &str = "((t.organization_id IS NULL AND t.creator_user_id = ?) OR EXISTS (SELECT 1 FROM organizations o JOIN organization_members m ON m.organization_id = o.organization_id WHERE o.organization_id = t.organization_id AND o.status = 'active' AND m.user_id = ? AND m.status = 'active' AND m.role_code IN ('owner','admin','member','viewer')))";

/// 创建和写入会锁住身份记录，避免停用用户与写操作交错提交。
async fn active_user(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
) -> Result<(), ServiceError> {
    // HTTP 认证之后身份仍可能被撤销，因此写事务内再锁定并复核用户和会话。
    if principal.is_administrator() {
        return Ok(());
    }
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM users WHERE user_id = ? FOR SHARE")
            .bind(principal.user_id())
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|_| failed())?;
    if status.as_deref() != Some("active") {
        return Err(ServiceError::unauthorized("用户已停用或不存在"));
    }
    let session = principal
        .session_id
        .as_deref()
        .ok_or_else(|| ServiceError::unauthorized("缺少用户会话"))?;
    let active: Option<String> = sqlx::query_scalar("SELECT session_id FROM user_sessions WHERE session_id = ? AND user_id = ? AND revoked_at IS NULL AND expires_at > CURRENT_TIMESTAMP FOR SHARE")
        .bind(session).bind(principal.user_id()).fetch_optional(&mut **transaction).await.map_err(|_| failed())?;
    if active.is_none() {
        return Err(ServiceError::unauthorized("用户会话已退出或过期"));
    }
    Ok(())
}

/// 资金钱包参与者未必是任务成员，但资金写事务仍须锁定并复核其会话。
pub(crate) async fn authorize_identity(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
) -> Result<(), ServiceError> {
    active_user(transaction, principal).await
}

async fn organization_role(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
    organization_id: &str,
) -> Result<String, ServiceError> {
    // 锁组织和成员，未来停用/撤权必须更新这些相同行；不能仅在 HTTP 层预查。
    let organization: Option<String> =
        sqlx::query_scalar("SELECT status FROM organizations WHERE organization_id = ? FOR SHARE")
            .bind(organization_id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|_| failed())?;
    if organization.as_deref() != Some("active") {
        return Err(hidden());
    }
    let role: Option<String> = sqlx::query_scalar("SELECT role_code FROM organization_members WHERE organization_id = ? AND user_id = ? AND status = 'active' FOR SHARE")
        .bind(organization_id).bind(principal.user_id()).fetch_optional(&mut **transaction).await.map_err(|_| failed())?;
    role.filter(|role| ["owner", "admin", "member", "viewer"].contains(&role.as_str()))
        .ok_or_else(hidden)
}

pub(crate) async fn authorize_create(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
    organization_id: Option<&str>,
) -> Result<(), ServiceError> {
    if principal.is_administrator() {
        return Ok(());
    }
    active_user(transaction, principal).await?;
    if let Some(organization_id) = organization_id {
        let role = organization_role(transaction, principal, organization_id).await?;
        if role == "viewer" {
            return Err(ServiceError::forbidden("只读成员不能创建任务"));
        }
    }
    Ok(())
}

/// 任务行先锁定，再锁用户、组织、成员；各写入口使用相同顺序。
pub(crate) async fn authorize_task(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
    task_id: &str,
    access: TaskAccess,
) -> Result<(), ServiceError> {
    // 先锁任务确定归属，再核对成员身份；组织任务不能只凭创建者身份越过现有角色。
    let task = sqlx::query(
        "SELECT creator_user_id, organization_id FROM tasks WHERE task_id = ? FOR UPDATE",
    )
    .bind(task_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| failed())?
    .ok_or_else(hidden)?;
    if principal.is_administrator() {
        return Ok(());
    }
    active_user(transaction, principal).await?;
    let creator: String = task.try_get("creator_user_id").map_err(|_| failed())?;
    let organization: Option<String> = task.try_get("organization_id").map_err(|_| failed())?;
    let Some(organization_id) = organization else {
        return if creator == principal.user_id() {
            Ok(())
        } else {
            Err(hidden())
        };
    };
    let role = organization_role(transaction, principal, &organization_id).await?;
    if role_allows(&role, creator == principal.user_id(), access) {
        return Ok(());
    }
    Err(ServiceError::forbidden("当前组织角色不能修改此任务"))
}

/// 子资源读取前统一验任务归属；没有任务或无权访问都返回 404，避免探测存在性。
pub async fn require_read(
    database: &Database,
    principal: &Principal,
    task_id: &str,
) -> Result<(), ServiceError> {
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    authorize_task(&mut transaction, principal, task_id, TaskAccess::Read).await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

pub async fn logout(database: &Database, principal: &Principal) -> Result<(), ServiceError> {
    // 撤销当前数据库会话；后续请求和事务复核都会拒绝此会话。
    let session = principal
        .session_id
        .as_deref()
        .ok_or_else(|| ServiceError::invalid("管理令牌需要从进程环境轮换，不能当作用户会话退出"))?;
    sqlx::query("UPDATE user_sessions SET revoked_at = COALESCE(revoked_at, CURRENT_TIMESTAMP) WHERE session_id = ? AND user_id = ?")
        .bind(session).bind(principal.user_id()).execute(pool(database)?).await.map_err(|_| failed())?;
    Ok(())
}

fn hidden() -> ServiceError {
    ServiceError::not_found("任务不存在或无权访问")
}
fn failed() -> ServiceError {
    ServiceError::internal("无法核对任务权限")
}

fn role_allows(role: &str, own_task: bool, access: TaskAccess) -> bool {
    // 只列明已知角色的权限，未知角色默认拒绝，避免新增角色意外获得写权限。
    match role {
        "owner" | "admin" => true,
        "member" => own_task || std::matches!(access, TaskAccess::Read),
        "viewer" => std::matches!(access, TaskAccess::Read),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{TaskAccess, role_allows};

    #[test]
    fn organization_role_does_not_grant_unintended_task_writes() {
        assert!(role_allows("member", true, TaskAccess::Write));
        assert!(!role_allows("member", false, TaskAccess::Write));
        assert!(role_allows("member", false, TaskAccess::Read));
        assert!(role_allows("viewer", true, TaskAccess::Read));
        assert!(!role_allows("viewer", true, TaskAccess::Write));
        assert!(role_allows("admin", false, TaskAccess::Write));
        assert!(role_allows("owner", false, TaskAccess::Write));
        assert!(!role_allows("unknown", true, TaskAccess::Read));
        assert!(!role_allows("unknown", true, TaskAccess::Write));
    }
}
