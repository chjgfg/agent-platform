//! 组织作为权限聚合：所有成员变更先锁组织，始终保持唯一且有效的 owner。
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{MySql, Row, Transaction};

use crate::{
    auth::Principal,
    database::Database,
    idempotency::{self, RequestState},
    permissions,
    service::{ServiceError, id, pool},
};

// 邀请列表和单条回读共用相同派生字段，保证 DTO 不会因查询分支缺列而失败。
const INVITATION_SELECT_COLUMNS: &str = "i.*, o.name AS organization_name, CAST(UNIX_TIMESTAMP(i.expires_at) AS CHAR) AS expires_text, CASE WHEN i.status = 'pending' AND i.expires_at <= CURRENT_TIMESTAMP THEN 'expired' ELSE i.status END AS effective_status";

#[derive(Serialize, Deserialize)]
pub struct OrganizationView {
    pub organization_id: String,
    pub name: String,
    pub owner_user_id: String,
    pub status: String,
    pub version: String,
    pub my_role: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    pub name: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InviteRequest {
    pub expected_version: String,
    pub recipient_user_id: String,
    pub role: MemberRole,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberRequest {
    pub expected_version: String,
    pub role: MemberRole,
    pub active: bool,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TransferRequest {
    pub expected_version: String,
    pub new_owner_user_id: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VersionRequest {
    pub expected_version: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RenameRequest {
    pub expected_version: String,
    pub name: String,
}

/// 普通成员接口不能把自己变成 owner；所有权只经专用原子转移接口修改。
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberRole {
    Admin,
    Member,
    Viewer,
}
impl MemberRole {
    fn name(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Member => "member",
            Self::Viewer => "viewer",
        }
    }
}

#[derive(Serialize)]
pub struct MemberView {
    pub user_id: String,
    pub display_name: String,
    pub role: String,
    pub status: String,
}
#[derive(Serialize, Deserialize)]
pub struct InvitationView {
    pub invitation_id: String,
    pub organization_id: String,
    pub organization_name: String,
    pub inviter_user_id: String,
    pub recipient_user_id: String,
    pub role: String,
    pub status: String,
    pub expires_at_unix: String,
}
#[derive(Serialize)]
pub struct OrganizationDetail {
    pub organization: OrganizationView,
    pub members: Vec<MemberView>,
    pub invitations: Vec<InvitationView>,
}

pub async fn list(
    database: &Database,
    principal: &Principal,
) -> Result<Vec<OrganizationView>, ServiceError> {
    // 管理员可以审阅全部组织，但组织角色不能由管理令牌自行伪造。
    let rows = if principal.is_administrator() {
        sqlx::query("SELECT o.*, 'platform_admin' AS my_role FROM organizations o ORDER BY o.created_at DESC, o.organization_id LIMIT 200")
            .fetch_all(pool(database)?).await.map_err(|_| failed())?
    } else {
        sqlx::query("SELECT o.*, m.role_code AS my_role FROM organizations o JOIN organization_members m ON m.organization_id = o.organization_id WHERE m.user_id = ? AND m.status = 'active' AND m.role_code IN ('owner','admin','member','viewer') ORDER BY o.created_at DESC, o.organization_id LIMIT 200")
            .bind(principal.user_id()).fetch_all(pool(database)?).await.map_err(|_| failed())?
    };
    rows.iter().map(organization_view).collect()
}

pub async fn create(
    database: &Database,
    principal: &Principal,
    key: &str,
    request: CreateRequest,
) -> Result<OrganizationView, ServiceError> {
    // 组织和首位 owner 在同一事务创建，不能留下没有所有者的组织。
    regular_user(principal)?;
    if request.name.trim().is_empty() || request.name.len() > 255 {
        return Err(ServiceError::invalid("组织名称不能为空，最多 255 字节"));
    }
    let hash = idempotency::fingerprint("organization", &request)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    permissions::authorize_identity(&mut transaction, principal).await?;
    if let Some(response) = replay(
        &mut transaction,
        principal,
        key,
        "create_organization",
        &hash,
    )
    .await?
    {
        return serde_json::from_value(response).map_err(|_| failed());
    }
    let organization_id = id("org");
    let version = id("orgversion");
    let response = OrganizationView {
        organization_id: organization_id.clone(),
        name: request.name.trim().to_owned(),
        owner_user_id: principal.user_id().to_owned(),
        status: "active".to_owned(),
        version: version.clone(),
        my_role: "owner".to_owned(),
    };
    sqlx::query("INSERT INTO organizations (organization_id, name, owner_user_id, status, created_at, updated_at, version_no) VALUES (?, ?, ?, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, ?)")
        .bind(&organization_id).bind(&response.name).bind(principal.user_id()).bind(version)
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    sqlx::query("INSERT INTO organization_members (membership_id, organization_id, user_id, role_code, status, created_at, updated_at) VALUES (?, ?, ?, 'owner', 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(id("membership")).bind(&organization_id).bind(principal.user_id()).execute(&mut *transaction).await.map_err(|_| failed())?;
    remember_response(
        &mut transaction,
        principal,
        key,
        "create_organization",
        &hash,
        &response,
    )
    .await?;
    audit(
        &mut transaction,
        principal,
        &organization_id,
        "organization_created",
        json!({"name":response.name}),
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(response)
}

pub async fn detail(
    database: &Database,
    principal: &Principal,
    organization_id: &str,
) -> Result<OrganizationDetail, ServiceError> {
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let organization = lock(&mut transaction, principal, organization_id).await?;
    let rows = sqlx::query("SELECT m.user_id, u.display_name, m.role_code, m.status FROM organization_members m JOIN users u ON u.user_id = m.user_id WHERE m.organization_id = ? ORDER BY m.created_at, m.user_id LIMIT 500")
        .bind(organization_id).fetch_all(&mut *transaction).await.map_err(|_| failed())?;
    let members = rows
        .iter()
        .map(|row| {
            Ok(MemberView {
                user_id: row.try_get("user_id").map_err(|_| failed())?,
                display_name: row.try_get("display_name").map_err(|_| failed())?,
                role: row.try_get("role_code").map_err(|_| failed())?,
                status: row.try_get("status").map_err(|_| failed())?,
            })
        })
        .collect::<Result<Vec<_>, ServiceError>>()?;
    let invitations = if ["owner", "admin", "platform_admin"]
        .contains(&organization.my_role.as_str())
    {
        let statement = invitation_select(
            "FROM organization_invitations i JOIN organizations o ON o.organization_id = i.organization_id WHERE i.organization_id = ? ORDER BY i.created_at DESC, i.invitation_id LIMIT 200",
        );
        let rows = sqlx::query(&statement)
            .bind(organization_id)
            .fetch_all(&mut *transaction)
            .await
            .map_err(|_| failed())?;
        rows.iter()
            .map(invitation_view)
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    transaction.commit().await.map_err(|_| failed())?;
    Ok(OrganizationDetail {
        organization,
        members,
        invitations,
    })
}

pub async fn rename(
    database: &Database,
    principal: &Principal,
    organization_id: &str,
    key: &str,
    request: RenameRequest,
) -> Result<(), ServiceError> {
    // 改名只允许钱包会话中的当前 owner，避免管理员凭引导令牌修改组织资料。
    regular_user(principal)?;
    let name = request.name.trim();
    if name.is_empty() || name.len() > 255 {
        return Err(ServiceError::invalid("组织名称不能为空，最多 255 字节"));
    }
    let normalized = RenameRequest {
        expected_version: request.expected_version,
        name: name.to_owned(),
    };
    let hash = idempotency::fingerprint(organization_id, &normalized)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let organization = lock(&mut transaction, principal, organization_id).await?;
    if let RequestState::Replayed = idempotency::inspect(
        &mut transaction,
        principal.user_id(),
        key,
        "rename_organization",
        &hash,
    )
    .await?
    {
        return Ok(());
    }
    if organization.my_role != "owner" || organization.owner_user_id != principal.user_id() {
        return Err(ServiceError::forbidden("只有当前组织所有者能修改组织名称"));
    }
    check_version(&organization, &normalized.expected_version)?;
    sqlx::query("UPDATE organizations SET name = ?, version_no = ?, updated_at = CURRENT_TIMESTAMP WHERE organization_id = ?")
        .bind(&normalized.name)
        .bind(id("orgversion"))
        .bind(organization_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| failed())?;
    idempotency::remember(
        &mut transaction,
        principal.user_id(),
        key,
        "rename_organization",
        &hash,
    )
    .await?;
    audit(
        &mut transaction,
        principal,
        organization_id,
        "organization_renamed",
        json!({"previous_name":organization.name,"name":normalized.name}),
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

pub async fn invite(
    database: &Database,
    principal: &Principal,
    organization_id: &str,
    key: &str,
    request: InviteRequest,
) -> Result<InvitationView, ServiceError> {
    // 邀请只面向已注册用户；创建时检查角色权限，接受时还要再次检查授权是否有效。
    regular_user(principal)?;
    let hash = idempotency::fingerprint(organization_id, &request)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let organization = lock(&mut transaction, principal, organization_id).await?;
    can_manage(
        &organization.my_role,
        request.role.name(),
        request.role.name(),
    )?;
    if let Some(response) = replay(
        &mut transaction,
        principal,
        key,
        "invite_organization_member",
        &hash,
    )
    .await?
    {
        return serde_json::from_value(response).map_err(|_| failed());
    }
    check_version(&organization, &request.expected_version)?;
    let user: Option<String> =
        sqlx::query_scalar("SELECT user_id FROM users WHERE user_id = ? AND status = 'active'")
            .bind(&request.recipient_user_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    if user.is_none() {
        return Err(ServiceError::not_found(
            "受邀用户尚未注册或不可用，请先让对方钱包登录取得 user_id",
        ));
    }
    // 邀请必须经过另一用户接受，不能用自邀绕开成员变更规则。
    if request.recipient_user_id == principal.user_id() {
        return Err(ServiceError::invalid("不能邀请自己"));
    }
    let member: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM organization_members WHERE organization_id = ? AND user_id = ? AND status = 'active'")
        .bind(organization_id).bind(&request.recipient_user_id).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
    let pending: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM organization_invitations WHERE organization_id = ? AND recipient_user_id = ? AND status = 'pending' AND expires_at > CURRENT_TIMESTAMP")
        .bind(organization_id).bind(&request.recipient_user_id).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
    // 有效成员或待确认邀请不能重复建立，防止一人出现多份互相冲突的加入路径。
    if member != 0 || pending != 0 {
        return Err(ServiceError::conflict("对方已是成员或已有待确认邀请"));
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM organization_invitations WHERE organization_id = ? AND status = 'pending' AND expires_at > CURRENT_TIMESTAMP")
        .bind(organization_id).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
    if count >= 100 {
        return Err(ServiceError::conflict(
            "待确认邀请已达 100 条，请先处理旧邀请",
        ));
    }
    let invitation_id = id("invite");
    sqlx::query("INSERT INTO organization_invitations (invitation_id, organization_id, inviter_user_id, recipient_user_id, role_code, status, expires_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 'pending', DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 7 DAY), CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(&invitation_id).bind(organization_id).bind(principal.user_id()).bind(&request.recipient_user_id).bind(request.role.name())
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    let response = read_invitation(&mut transaction, &invitation_id).await?;
    bump(&mut transaction, organization_id).await?;
    remember_response(
        &mut transaction,
        principal,
        key,
        "invite_organization_member",
        &hash,
        &response,
    )
    .await?;
    audit(&mut transaction, principal, organization_id, "organization_invited", json!({"invitation_id":invitation_id,"recipient":request.recipient_user_id,"role":request.role})).await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(response)
}

pub async fn invitations(
    database: &Database,
    principal: &Principal,
) -> Result<Vec<InvitationView>, ServiceError> {
    regular_user(principal)?;
    let statement = invitation_select(
        "FROM organization_invitations i JOIN organizations o ON o.organization_id = i.organization_id WHERE i.recipient_user_id = ? ORDER BY i.created_at DESC, i.invitation_id LIMIT 200",
    );
    let rows = sqlx::query(&statement)
        .bind(principal.user_id())
        .fetch_all(pool(database)?)
        .await
        .map_err(|_| failed())?;
    rows.iter().map(invitation_view).collect()
}

/// 接受只改变自己的成员关系。邀请撤销、角色提升及接受竞争通过组织行串行化。
pub async fn accept(
    database: &Database,
    principal: &Principal,
    invitation_id: &str,
    key: &str,
) -> Result<(), ServiceError> {
    // 先锁组织再消费邀请，邀请撤销和接受只能有一个最终结果。
    regular_user(principal)?;
    let hash = idempotency::fingerprint(invitation_id, &json!({"action":"accept"}))?;
    let organization_id: Option<String> = sqlx::query_scalar("SELECT organization_id FROM organization_invitations WHERE invitation_id = ? AND recipient_user_id = ?")
        .bind(invitation_id).bind(principal.user_id()).fetch_optional(pool(database)?).await.map_err(|_| failed())?;
    let organization_id = organization_id.ok_or_else(hidden)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    permissions::authorize_identity(&mut transaction, principal).await?;
    let active: Option<String> =
        sqlx::query_scalar("SELECT status FROM organizations WHERE organization_id = ? FOR UPDATE")
            .bind(&organization_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    if active.as_deref() != Some("active") {
        return Err(hidden());
    }
    if let RequestState::Replayed = idempotency::inspect(
        &mut transaction,
        principal.user_id(),
        key,
        "accept_organization_invite",
        &hash,
    )
    .await?
    {
        return Ok(());
    }
    let invitation = read_invitation(&mut transaction, invitation_id).await?;
    // 只有指定接收人能消费仍有效的邀请，拿到邀请编号不等于拥有加入权限。
    if invitation.recipient_user_id != principal.user_id() || invitation.status != "pending" {
        return Err(ServiceError::conflict("邀请已失效、已处理或已被撤销"));
    }
    // 邀请在生成后可能因邀请者被降权而失去授权，接受时重新检查。
    let inviter_role: Option<String> = sqlx::query_scalar("SELECT role_code FROM organization_members WHERE organization_id = ? AND user_id = ? AND status = 'active'")
        .bind(&organization_id).bind(&invitation.inviter_user_id).fetch_optional(&mut *transaction).await.map_err(|_| failed())?;
    can_manage(
        inviter_role.as_deref().unwrap_or(""),
        &invitation.role,
        &invitation.role,
    )?;
    let existing = sqlx::query("SELECT membership_id, status FROM organization_members WHERE organization_id = ? AND user_id = ?")
        .bind(&organization_id).bind(principal.user_id()).fetch_optional(&mut *transaction).await.map_err(|_| failed())?;
    if let Some(existing) = existing {
        if existing
            .try_get::<String, _>("status")
            .map_err(|_| failed())?
            == "active"
        {
            return Err(ServiceError::conflict("已成为组织成员，请撤销旧邀请"));
        }
        let membership: String = existing.try_get("membership_id").map_err(|_| failed())?;
        sqlx::query("UPDATE organization_members SET role_code = ?, status = 'active', updated_at = CURRENT_TIMESTAMP WHERE membership_id = ?")
            .bind(&invitation.role).bind(membership).execute(&mut *transaction).await.map_err(|_| failed())?;
    } else {
        sqlx::query("INSERT INTO organization_members (membership_id, organization_id, user_id, role_code, status, created_at, updated_at) VALUES (?, ?, ?, ?, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(id("membership")).bind(&organization_id).bind(principal.user_id()).bind(&invitation.role)
            .execute(&mut *transaction).await.map_err(|_| failed())?;
    }
    let consumed = sqlx::query("UPDATE organization_invitations SET status = 'accepted', accepted_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE invitation_id = ? AND status = 'pending' AND expires_at > CURRENT_TIMESTAMP")
        .bind(invitation_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    // 接受过程也可能刚好跨过到期时刻，最终条件更新失败就整体回滚成员写入。
    if consumed.rows_affected() != 1 {
        return Err(ServiceError::conflict("邀请刚刚过期，请重新申请"));
    }
    bump(&mut transaction, &organization_id).await?;
    idempotency::remember(
        &mut transaction,
        principal.user_id(),
        key,
        "accept_organization_invite",
        &hash,
    )
    .await?;
    audit(
        &mut transaction,
        principal,
        &organization_id,
        "organization_invite_accepted",
        json!({"invitation_id":invitation_id,"role":invitation.role}),
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

pub async fn revoke(
    database: &Database,
    principal: &Principal,
    organization_id: &str,
    invitation_id: &str,
    key: &str,
    request: VersionRequest,
) -> Result<(), ServiceError> {
    regular_user(principal)?;
    let hash = idempotency::fingerprint(invitation_id, &request)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let organization = lock(&mut transaction, principal, organization_id).await?;
    let invitation = read_invitation(&mut transaction, invitation_id).await?;
    if invitation.organization_id != organization_id {
        return Err(hidden());
    }
    can_manage(&organization.my_role, &invitation.role, &invitation.role)?;
    if let RequestState::Replayed = idempotency::inspect(
        &mut transaction,
        principal.user_id(),
        key,
        "revoke_organization_invite",
        &hash,
    )
    .await?
    {
        return Ok(());
    }
    check_version(&organization, &request.expected_version)?;
    if invitation.status != "pending" && invitation.status != "expired" {
        return Err(ServiceError::conflict("邀请已经处理"));
    }
    sqlx::query("UPDATE organization_invitations SET status = 'revoked', revoked_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE invitation_id = ?")
        .bind(invitation_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    bump(&mut transaction, organization_id).await?;
    idempotency::remember(
        &mut transaction,
        principal.user_id(),
        key,
        "revoke_organization_invite",
        &hash,
    )
    .await?;
    audit(
        &mut transaction,
        principal,
        organization_id,
        "organization_invite_revoked",
        json!({"invitation_id":invitation_id}),
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

pub async fn change_member(
    database: &Database,
    principal: &Principal,
    organization_id: &str,
    user_id: &str,
    key: &str,
    request: MemberRequest,
) -> Result<(), ServiceError> {
    // 先复核组织版本，再改成员；所有者不能经普通成员接口被降级或停用。
    regular_user(principal)?;
    let hash = idempotency::fingerprint(
        organization_id,
        &json!({"user_id":user_id,"request":request}),
    )?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let organization = lock(&mut transaction, principal, organization_id).await?;
    if let RequestState::Replayed = idempotency::inspect(
        &mut transaction,
        principal.user_id(),
        key,
        "change_organization_member",
        &hash,
    )
    .await?
    {
        return Ok(());
    }
    check_version(&organization, &request.expected_version)?;
    let role: Option<String> = sqlx::query_scalar(
        "SELECT role_code FROM organization_members WHERE organization_id = ? AND user_id = ?",
    )
    .bind(organization_id)
    .bind(user_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| failed())?;
    let role = role.ok_or_else(hidden)?;
    // owner 必须经专用转移接口原子交接，普通成员变更不能造成组织失去所有者。
    if user_id == organization.owner_user_id || role == "owner" {
        return Err(ServiceError::conflict(
            "所有者必须通过转移所有权变更，不能停用或直接降级",
        ));
    }
    can_manage(&organization.my_role, &role, request.role.name())?;
    sqlx::query("UPDATE organization_members SET role_code = ?, status = ?, updated_at = CURRENT_TIMESTAMP WHERE organization_id = ? AND user_id = ?")
        .bind(request.role.name()).bind(if request.active { "active" } else { "removed" }).bind(organization_id).bind(user_id)
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    // 被移除成员不能靠一份旧邀请自动回到组织；降权邀请者的遗留邀请也立即撤销。
    sqlx::query("UPDATE organization_invitations SET status = 'revoked', revoked_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE organization_id = ? AND status = 'pending' AND (recipient_user_id = ? OR inviter_user_id = ?)")
        .bind(organization_id).bind(user_id).bind(user_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    bump(&mut transaction, organization_id).await?;
    idempotency::remember(
        &mut transaction,
        principal.user_id(),
        key,
        "change_organization_member",
        &hash,
    )
    .await?;
    audit(
        &mut transaction,
        principal,
        organization_id,
        "organization_member_changed",
        json!({"user_id":user_id,"previous_role":role,"role":request.role,"active":request.active}),
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

pub async fn leave(
    database: &Database,
    principal: &Principal,
    organization_id: &str,
    key: &str,
    request: VersionRequest,
) -> Result<(), ServiceError> {
    // 成员可以自行退出；组织所有者必须先转移所有权，不能让组织进入无 owner 状态。
    regular_user(principal)?;
    let hash = idempotency::fingerprint(organization_id, &request)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    permissions::authorize_identity(&mut transaction, principal).await?;

    // 先锁组织再查询幂等键，避免等待组织锁前建立旧快照而看不到并发已提交的退出。
    let row = sqlx::query(
        "SELECT o.*, '' AS my_role FROM organizations o WHERE o.organization_id = ? FOR UPDATE",
    )
    .bind(organization_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| failed())?
    .ok_or_else(hidden)?;
    let organization = organization_view(&row)?;
    if organization.status != "active" {
        return Err(hidden());
    }
    // 查询放在组织锁之后，既能重放已退出成员的原请求，也能序列化并发同键请求。
    if let RequestState::Replayed = idempotency::inspect(
        &mut transaction,
        principal.user_id(),
        key,
        "leave_organization",
        &hash,
    )
    .await?
    {
        return Ok(());
    }
    check_version(&organization, &request.expected_version)?;

    let role: Option<String> = sqlx::query_scalar(
        "SELECT role_code FROM organization_members WHERE organization_id = ? AND user_id = ? AND status = 'active' FOR UPDATE",
    )
    .bind(organization_id)
    .bind(principal.user_id())
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| failed())?;
    let role = role.ok_or_else(hidden)?;
    if role == "owner" || organization.owner_user_id == principal.user_id() {
        return Err(ServiceError::conflict(
            "组织所有者须先转移所有权，之后才能退出组织",
        ));
    }

    sqlx::query("UPDATE organization_members SET status = 'removed', updated_at = CURRENT_TIMESTAMP WHERE organization_id = ? AND user_id = ? AND status = 'active'")
        .bind(organization_id)
        .bind(principal.user_id())
        .execute(&mut *transaction)
        .await
        .map_err(|_| failed())?;
    // 退出者发起或收到的待确认邀请都失去当前成员关系依据，统一撤销。
    sqlx::query("UPDATE organization_invitations SET status = 'revoked', revoked_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE organization_id = ? AND status = 'pending' AND (recipient_user_id = ? OR inviter_user_id = ?)")
        .bind(organization_id)
        .bind(principal.user_id())
        .bind(principal.user_id())
        .execute(&mut *transaction)
        .await
        .map_err(|_| failed())?;
    bump(&mut transaction, organization_id).await?;
    idempotency::remember(
        &mut transaction,
        principal.user_id(),
        key,
        "leave_organization",
        &hash,
    )
    .await?;
    audit(
        &mut transaction,
        principal,
        organization_id,
        "organization_member_left",
        json!({"user_id":principal.user_id(),"role":role}),
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

pub async fn transfer(
    database: &Database,
    principal: &Principal,
    organization_id: &str,
    key: &str,
    request: TransferRequest,
) -> Result<(), ServiceError> {
    // 新旧所有者和组织指针一起更新，任一步失败就回滚，保持唯一有效 owner。
    regular_user(principal)?;
    let hash = idempotency::fingerprint(organization_id, &request)?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let organization = lock(&mut transaction, principal, organization_id).await?;
    if let RequestState::Replayed = idempotency::inspect(
        &mut transaction,
        principal.user_id(),
        key,
        "transfer_organization_owner",
        &hash,
    )
    .await?
    {
        return Ok(());
    }
    // 角色和所有权指针都要一致，平台管理令牌也不能冒用当前 owner 签署转移。
    if organization.my_role != "owner" || organization.owner_user_id != principal.user_id() {
        return Err(ServiceError::forbidden("只有当前所有者能转移所有权"));
    }
    check_version(&organization, &request.expected_version)?;
    if request.new_owner_user_id == principal.user_id() {
        return Err(ServiceError::invalid("请选择另一位有效成员"));
    }
    let target: Option<String> = sqlx::query_scalar("SELECT m.role_code FROM organization_members m JOIN users u ON u.user_id = m.user_id WHERE m.organization_id = ? AND m.user_id = ? AND m.status = 'active' AND u.status = 'active'")
        .bind(organization_id).bind(&request.new_owner_user_id).fetch_optional(&mut *transaction).await.map_err(|_| failed())?;
    if !target
        .as_deref()
        .is_some_and(|role| ["admin", "member", "viewer"].contains(&role))
    {
        return Err(ServiceError::conflict("新所有者须是有效组织成员"));
    }
    sqlx::query("UPDATE organization_members SET role_code = 'admin', updated_at = CURRENT_TIMESTAMP WHERE organization_id = ? AND user_id = ? AND role_code = 'owner'")
        .bind(organization_id).bind(principal.user_id()).execute(&mut *transaction).await.map_err(|_| failed())?;
    sqlx::query("UPDATE organization_members SET role_code = 'owner', updated_at = CURRENT_TIMESTAMP WHERE organization_id = ? AND user_id = ?")
        .bind(organization_id).bind(&request.new_owner_user_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    sqlx::query("UPDATE organizations SET owner_user_id = ?, version_no = ?, updated_at = CURRENT_TIMESTAMP WHERE organization_id = ?")
        .bind(&request.new_owner_user_id).bind(id("orgversion")).bind(organization_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    // 原 owner 的待确认邀请有更高权限来源，转移后统一撤销，需由新 owner 明确重邀。
    sqlx::query("UPDATE organization_invitations SET status = 'revoked', revoked_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE organization_id = ? AND inviter_user_id = ? AND status = 'pending'")
        .bind(organization_id).bind(principal.user_id()).execute(&mut *transaction).await.map_err(|_| failed())?;
    idempotency::remember(
        &mut transaction,
        principal.user_id(),
        key,
        "transfer_organization_owner",
        &hash,
    )
    .await?;
    audit(
        &mut transaction,
        principal,
        organization_id,
        "organization_owner_transferred",
        json!({"previous":principal.user_id(),"current":request.new_owner_user_id}),
    )
    .await?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

/// 身份先锁，再锁组织。成员写操作不再反向锁任务，避免与任务→身份→组织的事务形成锁环。
async fn lock(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
    organization_id: &str,
) -> Result<OrganizationView, ServiceError> {
    permissions::authorize_identity(transaction, principal).await?;
    let row = sqlx::query(
        "SELECT o.*, '' AS my_role FROM organizations o WHERE o.organization_id = ? FOR UPDATE",
    )
    .bind(organization_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| failed())?
    .ok_or_else(hidden)?;
    let mut organization = organization_view(&row)?;
    if organization.status != "active" {
        return Err(hidden());
    }
    if principal.is_administrator() {
        organization.my_role = "platform_admin".to_owned();
        return Ok(organization);
    }
    let role: Option<String> = sqlx::query_scalar("SELECT role_code FROM organization_members WHERE organization_id = ? AND user_id = ? AND status = 'active'")
        .bind(organization_id).bind(principal.user_id()).fetch_optional(&mut **transaction).await.map_err(|_| failed())?;
    organization.my_role = role
        .filter(|role| ["owner", "admin", "member", "viewer"].contains(&role.as_str()))
        .ok_or_else(hidden)?;
    Ok(organization)
}

fn can_manage(actor: &str, previous: &str, next: &str) -> Result<(), ServiceError> {
    // admin 只能管理 member 和 viewer，不能提升自己或修改同级管理员。
    if actor == "owner" && previous != "owner" && next != "owner" {
        return Ok(());
    }
    if actor == "admin"
        && ["member", "viewer"].contains(&previous)
        && ["member", "viewer"].contains(&next)
    {
        return Ok(());
    }
    Err(ServiceError::forbidden(
        "当前角色不能管理该成员或分配该权限",
    ))
}
fn regular_user(principal: &Principal) -> Result<(), ServiceError> {
    if principal.is_administrator() {
        return Err(ServiceError::forbidden(
            "组织成员变更需要钱包用户会话，管理引导令牌仅可审阅",
        ));
    }
    Ok(())
}
fn check_version(organization: &OrganizationView, expected: &str) -> Result<(), ServiceError> {
    // 同一组织的任何成员或邀请变更都会换版本，旧管理页面必须刷新后重试。
    if organization.version != expected {
        return Err(ServiceError::conflict("组织成员或邀请已变更，请刷新后重试"));
    }
    Ok(())
}
fn organization_view(row: &sqlx::mysql::MySqlRow) -> Result<OrganizationView, ServiceError> {
    Ok(OrganizationView {
        organization_id: row.try_get("organization_id").map_err(|_| failed())?,
        name: row.try_get("name").map_err(|_| failed())?,
        owner_user_id: row.try_get("owner_user_id").map_err(|_| failed())?,
        status: row.try_get("status").map_err(|_| failed())?,
        version: row.try_get("version_no").map_err(|_| failed())?,
        my_role: row.try_get("my_role").map_err(|_| failed())?,
    })
}
fn invitation_view(row: &sqlx::mysql::MySqlRow) -> Result<InvitationView, ServiceError> {
    // SQL 单独返回 Unix 秒文本，避免为这一个 DTO 依赖数据库时间类型特性。
    let status: String = row.try_get("effective_status").map_err(|_| failed())?;
    Ok(InvitationView {
        invitation_id: row.try_get("invitation_id").map_err(|_| failed())?,
        organization_id: row.try_get("organization_id").map_err(|_| failed())?,
        organization_name: row.try_get("organization_name").map_err(|_| failed())?,
        inviter_user_id: row.try_get("inviter_user_id").map_err(|_| failed())?,
        recipient_user_id: row.try_get("recipient_user_id").map_err(|_| failed())?,
        role: row.try_get("role_code").map_err(|_| failed())?,
        status,
        expires_at_unix: row.try_get("expires_text").map_err(|_| failed())?,
    })
}
async fn read_invitation(
    transaction: &mut Transaction<'_, MySql>,
    invitation_id: &str,
) -> Result<InvitationView, ServiceError> {
    let statement = invitation_select(
        "FROM organization_invitations i JOIN organizations o ON o.organization_id = i.organization_id WHERE i.invitation_id = ?",
    );
    let row = sqlx::query(&statement)
        .bind(invitation_id)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| failed())?
        .ok_or_else(hidden)?;
    invitation_view(&row)
}

// 过滤条件由各调用点提供常量，邀请状态及到期时间字段只在此处定义。
fn invitation_select(from_and_filter: &str) -> String {
    std::format!("SELECT {} {}", INVITATION_SELECT_COLUMNS, from_and_filter)
}
async fn bump(
    transaction: &mut Transaction<'_, MySql>,
    organization_id: &str,
) -> Result<(), ServiceError> {
    // 成员或邀请发生变化就更换版本，让已打开的旧管理页面失效。
    sqlx::query("UPDATE organizations SET version_no = ?, updated_at = CURRENT_TIMESTAMP WHERE organization_id = ?")
        .bind(id("orgversion")).bind(organization_id).execute(&mut **transaction).await.map_err(|_| failed())?;
    Ok(())
}
async fn audit(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
    organization_id: &str,
    action: &str,
    details: Value,
) -> Result<(), ServiceError> {
    sqlx::query("INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, details_text, created_at) VALUES (?, ?, 'user', ?, 'organization', ?, ?, CURRENT_TIMESTAMP)")
        .bind(id("audit")).bind(principal.user_id()).bind(action).bind(organization_id).bind(details.to_string())
        .execute(&mut **transaction).await.map_err(|_| failed())?;
    Ok(())
}
async fn replay(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
    key: &str,
    operation: &str,
    hash: &str,
) -> Result<Option<Value>, ServiceError> {
    if let RequestState::New =
        idempotency::inspect(transaction, principal.user_id(), key, operation, hash).await?
    {
        return Ok(None);
    }
    let body: Option<String> = sqlx::query_scalar(
        "SELECT response_body FROM idempotency_keys WHERE actor_id = ? AND idempotency_key = ?",
    )
    .bind(principal.user_id())
    .bind(key)
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| failed())?;
    Ok(Some(
        serde_json::from_str(&body.ok_or_else(failed)?).map_err(|_| failed())?,
    ))
}
async fn remember_response(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
    key: &str,
    operation: &str,
    hash: &str,
    response: &impl Serialize,
) -> Result<(), ServiceError> {
    idempotency::remember(transaction, principal.user_id(), key, operation, hash).await?;
    sqlx::query(
        "UPDATE idempotency_keys SET response_body = ? WHERE actor_id = ? AND idempotency_key = ?",
    )
    .bind(serde_json::to_string(response).map_err(|_| failed())?)
    .bind(principal.user_id())
    .bind(key)
    .execute(&mut **transaction)
    .await
    .map_err(|_| failed())?;
    Ok(())
}
fn hidden() -> ServiceError {
    ServiceError::not_found("组织、成员或邀请不存在或无权访问")
}
fn failed() -> ServiceError {
    ServiceError::internal("组织权限或成员账本读写失败")
}

#[cfg(test)]
mod tests {
    use super::{MemberRole, can_manage};
    #[test]
    fn administrators_cannot_grant_peer_privileges_or_change_owner() {
        assert!(can_manage("owner", "member", "admin").is_ok());
        assert!(can_manage("admin", "member", "viewer").is_ok());
        for (actor, previous, next) in [
            ("admin", "member", "admin"),
            ("admin", "admin", "member"),
            ("owner", "owner", "member"),
            ("member", "viewer", "member"),
            ("platform_admin", "member", "admin"),
        ] {
            assert!(can_manage(actor, previous, next).is_err());
        }
        assert!(serde_json::from_str::<MemberRole>("\"owner\"").is_err());
    }
}
