//! 组织生命周期验收：真实钱包消息登录、HTTP 权限门、MySQL 事务与后端重启。
use super::{Harness, json_response};
use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use std::{format, println};

struct User {
    id: String,
    token: String,
}
impl User {
    async fn login(test: &Harness) -> Self {
        let value = test.login().await;
        Self {
            id: value["user_id"].as_str().unwrap().to_owned(),
            token: value["token"].as_str().unwrap().to_owned(),
        }
    }
}

/// 所有业务变更走生产 API；只有过期时间以明确夹具注入，避免等待七天。
async fn send(
    test: &Harness,
    token: &str,
    method: Method,
    path: &str,
    key: &str,
    body: Option<Value>,
) -> Response {
    let mut request = test
        .http
        .request(method, format!("{}/api/v1{path}", test.base))
        .bearer_auth(token)
        .header("Idempotency-Key", key);
    if let Some(body) = body {
        request = request.json(&body);
    }
    request.send().await.unwrap()
}

async fn status(response: Response, expected: StatusCode) {
    let actual = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(actual, expected, "响应正文：{body}");
}

async fn detail(test: &Harness, token: &str, organization: &str) -> Value {
    json_response(
        send(
            test,
            token,
            Method::GET,
            &format!("/organizations/{organization}"),
            "read",
            None,
        )
        .await,
    )
    .await
}

async fn invite(
    test: &Harness,
    actor: &User,
    organization: &str,
    recipient: &User,
    role: &str,
    key: &str,
) -> Value {
    let current = detail(test, &actor.token, organization).await;
    json_response(send(test, &actor.token, Method::POST, &format!("/organizations/{organization}/invitations"), key,
        Some(json!({"expected_version":current["organization"]["version"],"recipient_user_id":recipient.id,"role":role}))).await).await
}

async fn accept(test: &Harness, user: &User, invitation: &Value, key: &str) {
    status(
        send(
            test,
            &user.token,
            Method::POST,
            &format!(
                "/organization-invitations/{}/accept",
                invitation["invitation_id"].as_str().unwrap()
            ),
            key,
            None,
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
}

async fn change(
    test: &Harness,
    actor: &User,
    organization: &str,
    target: &User,
    role: &str,
    active: bool,
    key: &str,
) {
    let current = detail(test, &actor.token, organization).await;
    status(send(test, &actor.token, Method::PUT, &format!("/organizations/{organization}/members/{}",target.id), key,
        Some(json!({"expected_version":current["organization"]["version"],"role":role,"active":active}))).await, StatusCode::NO_CONTENT).await;
}

async fn audit_count(test: &Harness, organization: &str, action: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE resource_type = 'organization' AND resource_id = ? AND action_code = ?")
        .bind(organization).bind(action).fetch_one(&test.pool).await.unwrap()
}

async fn rename(
    test: &Harness,
    actor: &User,
    organization: &str,
    key: &str,
    request: Value,
) -> Response {
    send(
        test,
        &actor.token,
        Method::PUT,
        &format!("/organizations/{organization}"),
        key,
        Some(request),
    )
    .await
}

#[tokio::test]
#[ignore = "显式配置本机 PLATFORM_TEST_MYSQL_URL；保留隔离库，不连接链或模型"]
async fn organization_lifecycle_permissions_concurrency_and_restart() {
    // 通过不同钱包身份走邀请、接受、降权和转移，验证旧会话不能绕过组织新权限。
    let test = Harness::new().await;
    let backend = test.start_backend().await;
    let owner = User::login(&test).await;
    let admin = User::login(&test).await;
    let viewer = User::login(&test).await;
    let outsider = User::login(&test).await;
    let guest = User::login(&test).await;

    // 并发同键只创建一个组织；改正文不能借同键生成第二个组织。
    let create = || {
        send(
            &test,
            &owner.token,
            Method::POST,
            "/organizations",
            "org-create",
            Some(json!({"name":"组织生命周期验收"})),
        )
    };
    let (first, second) = tokio::join!(create(), create());
    // 创建前尚无组织聚合锁，并发者可先收到 409；保留原键重试必须返回已创建组织。
    let (success, competing) = if first.status().is_success() {
        (first, second)
    } else {
        (second, first)
    };
    let first = json_response(success).await;
    if competing.status().is_success() {
        assert_eq!(first, json_response(competing).await);
    } else {
        status(competing, StatusCode::CONFLICT).await;
    }
    assert_eq!(first, json_response(create().await).await);
    let organization = first["organization_id"].as_str().unwrap();
    let path = format!("/organizations/{organization}");
    let created_detail = detail(&test, &owner.token, organization).await;
    let rename_request = json!({
        "expected_version":created_detail["organization"]["version"],
        "name":"组织改名验收"
    });
    let renamed_detail = detail(&test, &owner.token, organization).await;
    let current_version = &renamed_detail["organization"]["version"];
    status(
        rename(
            &test,
            &owner,
            organization,
            "organization-rename",
            rename_request.clone(),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    status(
        rename(
            &test,
            &owner,
            organization,
            "organization-rename",
            rename_request,
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    status(
        rename(
            &test,
            &owner,
            organization,
            "organization-rename",
            json!({"expected_version":created_detail["organization"]["version"],"name":"同键改正文"}),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    status(
        rename(
            &test,
            &owner,
            organization,
            "organization-rename-stale",
            json!({"expected_version":created_detail["organization"]["version"],"name":"旧版本名称"}),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    status(
        rename(
            &test,
            &owner,
            organization,
            "organization-rename-empty",
            json!({"expected_version":current_version,"name":"   "}),
        )
        .await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    status(
        rename(
            &test,
            &owner,
            organization,
            "organization-rename-too-long",
            json!({"expected_version":current_version,"name":"x".repeat(256)}),
        )
        .await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    status(
        send(
            &test,
            &test.admin_token,
            Method::PUT,
            &path,
            "platform-admin-cannot-rename",
            Some(json!({"expected_version":current_version,"name":"管理令牌越权改名"})),
        )
        .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(
        detail(&test, &owner.token, organization).await["organization"]["name"],
        "组织改名验收"
    );
    assert_eq!(
        audit_count(&test, organization, "organization_renamed").await,
        1
    );
    assert_eq!(
        audit_count(&test, organization, "organization_created").await,
        1
    );
    status(
        send(
            &test,
            &owner.token,
            Method::POST,
            "/organizations",
            "org-create",
            Some(json!({"name":"不能重用正文"})),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    status(
        send(&test, &outsider.token, Method::GET, &path, "read", None).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(
        detail(&test, &test.admin_token, organization).await["organization"]["my_role"],
        "platform_admin"
    );
    status(
        send(
            &test,
            &test.admin_token,
            Method::POST,
            "/organizations",
            "admin-create",
            Some(json!({"name":"管理令牌不能冒充所有者"})),
        )
        .await,
        StatusCode::FORBIDDEN,
    )
    .await;

    let admin_invitation =
        invite(&test, &owner, organization, &admin, "admin", "invite-admin").await;
    let accept_path = format!(
        "/organization-invitations/{}/accept",
        admin_invitation["invitation_id"].as_str().unwrap()
    );
    status(
        send(
            &test,
            &outsider.token,
            Method::POST,
            &accept_path,
            "wrong-recipient",
            None,
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let accepting = || {
        send(
            &test,
            &admin.token,
            Method::POST,
            &accept_path,
            "accept-admin",
            None,
        )
    };
    let (a, b) = tokio::join!(accepting(), accepting());
    status(a, StatusCode::NO_CONTENT).await;
    status(b, StatusCode::NO_CONTENT).await;
    assert_eq!(
        audit_count(&test, organization, "organization_invite_accepted").await,
        1
    );
    let admin_detail = detail(&test, &admin.token, organization).await;
    status(
        rename(
            &test,
            &admin,
            organization,
            "admin-cannot-rename",
            json!({"expected_version":admin_detail["organization"]["version"],"name":"越权改名"}),
        )
        .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    let viewer_invitation = invite(
        &test,
        &admin,
        organization,
        &viewer,
        "viewer",
        "invite-viewer",
    )
    .await;
    accept(&test, &viewer, &viewer_invitation, "accept-viewer").await;
    let current = detail(&test, &admin.token, organization).await;
    let version = &current["organization"]["version"];
    for (key, target, role, expected) in [
        (
            "admin-promote-peer",
            &viewer,
            "admin",
            StatusCode::FORBIDDEN,
        ),
        ("admin-change-owner", &owner, "member", StatusCode::CONFLICT),
    ] {
        status(
            send(
                &test,
                &admin.token,
                Method::PUT,
                &format!("{path}/members/{}", target.id),
                key,
                Some(json!({"expected_version":version,"role":role,"active":true})),
            )
            .await,
            expected,
        )
        .await;
    }

    async fn leave(
        test: &Harness,
        user: &User,
        organization: &str,
        key: &str,
        request: Value,
    ) -> Response {
        send(
            test,
            &user.token,
            Method::POST,
            &format!("/organizations/{organization}/leave"),
            key,
            Some(request),
        )
        .await
    }
    status(
        send(
            &test,
            &owner.token,
            Method::PUT,
            &format!("{path}/members/{}", owner.id),
            "owner-remove-self",
            Some(json!({"expected_version":version,"role":"member","active":false})),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    status(
        send(
            &test,
            &test.admin_token,
            Method::PUT,
            &format!("{path}/members/{}", viewer.id),
            "platform-change-member",
            Some(json!({"expected_version":version,"role":"member","active":true})),
        )
        .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert!(
        detail(&test, &viewer.token, organization).await["invitations"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 同一版本的两项合法写操作只有一项生效，另一项必须刷新版本后重试。
    let left = json!({"expected_version":version,"recipient_user_id":outsider.id,"role":"member"});
    let right = json!({"expected_version":version,"recipient_user_id":guest.id,"role":"viewer"});
    let invitation_path = format!("{path}/invitations");
    let (left, right) = tokio::join!(
        send(
            &test,
            &owner.token,
            Method::POST,
            &invitation_path,
            "competing-left",
            Some(left)
        ),
        send(
            &test,
            &owner.token,
            Method::POST,
            &invitation_path,
            "competing-right",
            Some(right)
        )
    );
    assert!(
        (left.status().is_success() && right.status() == StatusCode::CONFLICT)
            || (right.status().is_success() && left.status() == StatusCode::CONFLICT),
        "并发版本竞争：{} / {}",
        left.status(),
        right.status()
    );
    let winner = if left.status().is_success() {
        json_response(left).await
    } else {
        json_response(right).await
    };
    let latest = detail(&test, &owner.token, organization).await;
    let revoke = format!(
        "{invitation_path}/{}",
        winner["invitation_id"].as_str().unwrap()
    );
    let revoke_body = json!({"expected_version":latest["organization"]["version"]});
    status(
        send(
            &test,
            &owner.token,
            Method::DELETE,
            &revoke,
            "revoke-winner",
            Some(revoke_body.clone()),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    status(
        send(
            &test,
            &owner.token,
            Method::DELETE,
            &revoke,
            "revoke-winner",
            Some(revoke_body),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    let recipient = if winner["recipient_user_id"] == outsider.id {
        &outsider
    } else {
        &guest
    };
    status(
        send(
            &test,
            &recipient.token,
            Method::POST,
            &format!(
                "/organization-invitations/{}/accept",
                winner["invitation_id"].as_str().unwrap()
            ),
            "revoked-accept",
            None,
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;

    // 降权会撤销该邀请者遗留的邀请，不能把管理员旧授权延续给新成员。
    let stale = invite(
        &test,
        &admin,
        organization,
        &outsider,
        "member",
        "admin-pending",
    )
    .await;
    change(
        &test,
        &owner,
        organization,
        &admin,
        "member",
        true,
        "demote-admin",
    )
    .await;
    status(
        send(
            &test,
            &outsider.token,
            Method::POST,
            &format!(
                "/organization-invitations/{}/accept",
                stale["invitation_id"].as_str().unwrap()
            ),
            "stale-inviter",
            None,
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    let latest = detail(&test, &owner.token, organization).await;
    status(send(&test, &admin.token, Method::POST, &invitation_path, "member-invite",
        Some(json!({"expected_version":latest["organization"]["version"],"recipient_user_id":guest.id,"role":"viewer"}))).await, StatusCode::FORBIDDEN).await;

    // 组织任务撤权前可读、不能写；撤权后原列表和原详情都不可读。
    let task = json_response(send(&test, &owner.token, Method::POST, "/tasks", "org-task",
        Some(json!({"organization_id":organization,"title":"组织权限任务","goal":"验证撤权","budget_total":"0","input_file_ids":[],"output_requirements":{}}))).await).await;
    let task_path = format!("/tasks/{}", task["task_id"].as_str().unwrap());
    status(
        send(
            &test,
            &viewer.token,
            Method::GET,
            &task_path,
            "read-task",
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    status(send(&test, &viewer.token, Method::POST, "/tasks", "viewer-create",
        Some(json!({"organization_id":organization,"title":"无权任务","goal":"应被拒绝","budget_total":"0","input_file_ids":[],"output_requirements":{}}))).await, StatusCode::FORBIDDEN).await;
    change(
        &test,
        &owner,
        organization,
        &viewer,
        "viewer",
        false,
        "remove-viewer",
    )
    .await;
    status(
        send(
            &test,
            &viewer.token,
            Method::GET,
            &task_path,
            "read-task",
            None,
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    status(
        send(&test, &viewer.token, Method::GET, &path, "read-org", None).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let tasks =
        json_response(send(&test, &viewer.token, Method::GET, "/tasks", "read", None).await).await;
    assert!(
        tasks
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["task_id"] != task["task_id"])
    );
    let organizations = json_response(
        send(
            &test,
            &viewer.token,
            Method::GET,
            "/organizations",
            "read",
            None,
        )
        .await,
    )
    .await;
    assert!(organizations.as_array().unwrap().is_empty());
    let reinvite = invite(
        &test,
        &owner,
        organization,
        &viewer,
        "viewer",
        "reinvite-viewer",
    )
    .await;
    accept(&test, &viewer, &reinvite, "reaccept-viewer").await;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM organization_members WHERE organization_id = ? AND user_id = ?",
    )
    .bind(organization)
    .bind(&viewer.id)
    .fetch_one(&test.pool)
    .await
    .unwrap();
    assert_eq!(count, 1, "恢复成员复用原关系，不能新增重复成员");

    // 所有者不得主动离开；普通成员退出后可用原幂等键重试且只记一次审计。
    let current = detail(&test, &owner.token, organization).await;
    status(
        send(
            &test,
            &owner.token,
            Method::POST,
            &format!("/organizations/{organization}/leave"),
            "owner-leave",
            Some(json!({"expected_version":current["organization"]["version"]})),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    let outsider_invitation = invite(
        &test,
        &owner,
        organization,
        &outsider,
        "member",
        "invite-self-leave",
    )
    .await;
    accept(&test, &outsider, &outsider_invitation, "accept-self-leave").await;
    let outsider_detail = detail(&test, &outsider.token, organization).await;
    let leave_request = json!({"expected_version":outsider_detail["organization"]["version"]});
    // 两个同键请求真正并发提交，组织行锁让后到者重放已提交结果，而不是重复写成员和审计。
    let (first_leave, second_leave) = tokio::join!(
        leave(
            &test,
            &outsider,
            organization,
            "member-leave",
            leave_request.clone(),
        ),
        leave(
            &test,
            &outsider,
            organization,
            "member-leave",
            leave_request,
        ),
    );
    status(first_leave, StatusCode::NO_CONTENT).await;
    status(second_leave, StatusCode::NO_CONTENT).await;
    assert_eq!(
        audit_count(&test, organization, "organization_member_left").await,
        1
    );
    status(
        send(
            &test,
            &outsider.token,
            Method::GET,
            &path,
            "read-after-leave",
            None,
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;

    let expired = invite(
        &test,
        &owner,
        organization,
        &guest,
        "viewer",
        "expires-fixture",
    )
    .await;
    sqlx::query("UPDATE organization_invitations SET expires_at = DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 1 SECOND) WHERE invitation_id = ?")
        .bind(expired["invitation_id"].as_str().unwrap()).execute(&test.pool).await.unwrap();
    let incoming = json_response(
        send(
            &test,
            &guest.token,
            Method::GET,
            "/organizations/invitations",
            "read",
            None,
        )
        .await,
    )
    .await;
    assert_eq!(
        incoming
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["invitation_id"] == expired["invitation_id"])
            .unwrap()["status"],
        "expired"
    );
    status(
        send(
            &test,
            &guest.token,
            Method::POST,
            &format!(
                "/organization-invitations/{}/accept",
                expired["invitation_id"].as_str().unwrap()
            ),
            "expired-accept",
            None,
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;

    // 转移原子改变唯一所有者、旧所有者降为管理员并撤销其待确认邀请。
    let pending = invite(
        &test,
        &owner,
        organization,
        &outsider,
        "admin",
        "before-transfer",
    )
    .await;
    let latest = detail(&test, &owner.token, organization).await;
    let transfer_body =
        json!({"expected_version":latest["organization"]["version"],"new_owner_user_id":admin.id});
    let transfer_path = format!("{path}/owner");
    let transferring = || {
        send(
            &test,
            &owner.token,
            Method::POST,
            &transfer_path,
            "transfer-owner",
            Some(transfer_body.clone()),
        )
    };
    let (a, b) = tokio::join!(transferring(), transferring());
    status(a, StatusCode::NO_CONTENT).await;
    status(b, StatusCode::NO_CONTENT).await;
    let after = detail(&test, &admin.token, organization).await;
    assert_eq!(after["organization"]["owner_user_id"], admin.id);
    assert_eq!(after["organization"]["my_role"], "owner");
    let members = after["members"].as_array().unwrap();
    assert_eq!(
        members
            .iter()
            .filter(|row| row["role"] == "owner" && row["status"] == "active")
            .count(),
        1
    );
    assert_eq!(
        members
            .iter()
            .find(|row| row["user_id"] == owner.id)
            .unwrap()["role"],
        "admin"
    );
    assert_eq!(
        audit_count(&test, organization, "organization_owner_transferred").await,
        1
    );
    status(
        send(
            &test,
            &outsider.token,
            Method::POST,
            &format!(
                "/organization-invitations/{}/accept",
                pending["invitation_id"].as_str().unwrap()
            ),
            "old-owner-invite",
            None,
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    status(send(&test, &owner.token, Method::POST, &transfer_path, "old-owner-transfer",
        Some(json!({"expected_version":after["organization"]["version"],"new_owner_user_id":viewer.id}))).await, StatusCode::FORBIDDEN).await;

    drop(backend);
    let _restarted = test.start_backend().await;
    assert_eq!(detail(&test, &admin.token, organization).await, after);
    status(
        send(
            &test,
            &owner.token,
            Method::POST,
            &transfer_path,
            "transfer-owner",
            Some(transfer_body),
        )
        .await,
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(
        audit_count(&test, organization, "organization_owner_transferred").await,
        1
    );
    let database_hex: String = sqlx::query_scalar("SELECT HEX(DATABASE())")
        .fetch_one(&test.pool)
        .await
        .unwrap();
    let expected_hex: String = test
        .database_name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert_eq!(database_hex, expected_hex);
    println!(
        "organization lifecycle database={} hex={}",
        test.database_name, database_hex
    );
}
