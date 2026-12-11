//! 钱包只签登录消息。服务器验证签名并签发会话，不请求转账、不读取钱包私钥。
use std::{
    env, format,
    net::IpAddr,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::{
    auth::hex_digest,
    database::Database,
    service::{ServiceError, id, pool},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    pub wallet_address: String,
}

#[derive(Serialize)]
pub struct ChallengeResponse {
    pub challenge_id: String,
    pub message: String,
    pub network: String,
    pub expires_at_unix: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    pub challenge_id: String,
    pub signature_base64: String,
}

#[derive(Serialize)]
pub struct LoginResponse {
    pub token: String,
    pub user_id: String,
    pub expires_in_seconds: u32,
}

struct LoginConfig {
    origin: String,
    network: String,
}

impl LoginConfig {
    fn from_env() -> Result<Self, ServiceError> {
        let origin = env::var("PLATFORM_PUBLIC_ORIGIN").unwrap_or_default();
        let parsed = reqwest::Url::parse(&origin).map_err(|_| configuration())?;
        let local =
            ["localhost", "127.0.0.1", "[::1]"].contains(&parsed.host_str().unwrap_or_default());
        // 生产环境必须 HTTPS；开发环境仅允许回环 HTTP。配置必须是纯 origin。
        if !(parsed.scheme() == "https" || (parsed.scheme() == "http" && local))
            || parsed.origin().ascii_serialization() != origin
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.path() != "/"
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(configuration());
        }
        let network =
            env::var("PLATFORM_WALLET_NETWORK").unwrap_or_else(|_| "solana-devnet".to_owned());
        if !["solana-devnet", "solana-testnet", "solana-mainnet"].contains(&network.as_str()) {
            return Err(configuration());
        }
        Ok(Self { origin, network })
    }

    fn require_origin(&self, origin: &str) -> Result<(), ServiceError> {
        if origin != self.origin {
            return Err(ServiceError::forbidden("登录请求来源与平台地址不一致"));
        }
        Ok(())
    }
}

pub async fn challenge(
    database: &Database,
    ip: IpAddr,
    origin: &str,
    request: ChallengeRequest,
) -> Result<ChallengeResponse, ServiceError> {
    // 服务端生成带域、网络和期限的原始消息；签名只用于登录，不产生转账。
    let config = LoginConfig::from_env()?;
    config.require_origin(origin)?;
    rate_limit(database, ip, "challenge", 20).await?;
    parse_public_key(&request.wallet_address)?;
    let challenge_id = id("login");
    let nonce = random_token("nonce")?;
    let issued = now()?;
    let expires = issued.checked_add(300).ok_or_else(failed)?;
    let message = login_message(
        &config.origin,
        &config.network,
        &request.wallet_address,
        &challenge_id,
        &nonce,
        issued,
        expires,
    );
    let database_pool = pool(database)?;
    // 每次只做有上限的过期维护，既不需要系统定时任务，也不让单次登录清理整张表。
    sqlx::query("DELETE FROM wallet_login_challenges WHERE expires_at < DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 1 DAY) LIMIT 200")
        .execute(database_pool).await.map_err(|_| failed())?;
    sqlx::query("DELETE FROM user_sessions WHERE expires_at < DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 7 DAY) LIMIT 200")
        .execute(database_pool).await.map_err(|_| failed())?;
    sqlx::query("INSERT INTO wallet_login_challenges (challenge_id, network, wallet_address, origin, message_text, expires_at, created_at) VALUES (?, ?, ?, ?, ?, FROM_UNIXTIME(?), CURRENT_TIMESTAMP)")
        .bind(&challenge_id).bind(&config.network).bind(&request.wallet_address).bind(&config.origin).bind(&message).bind(expires as i64)
        .execute(database_pool).await.map_err(|_| failed())?;
    Ok(ChallengeResponse {
        challenge_id,
        message,
        network: config.network,
        expires_at_unix: expires.to_string(),
    })
}

/// 消费挑战、创建/核对钱包归属、保存会话摘要在一个事务内完成。
pub async fn login(
    database: &Database,
    ip: IpAddr,
    origin: &str,
    request: LoginRequest,
) -> Result<LoginResponse, ServiceError> {
    // 锁住未消费挑战，验签后才签发会话；同一挑战不能重复建立会话。
    let config = LoginConfig::from_env()?;
    config.require_origin(origin)?;
    rate_limit(database, ip, "verify", 60).await?;
    if request.challenge_id.is_empty()
        || request.challenge_id.len() > 128
        || request.signature_base64.len() > 128
    {
        return Err(ServiceError::invalid("登录请求长度无效"));
    }
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let challenge = sqlx::query("SELECT network, wallet_address, origin, message_text FROM wallet_login_challenges WHERE challenge_id = ? AND consumed_at IS NULL AND expires_at > CURRENT_TIMESTAMP FOR UPDATE")
        .bind(&request.challenge_id).fetch_optional(&mut *transaction).await.map_err(|_| failed())?
        .ok_or_else(|| ServiceError::unauthorized("登录挑战不存在、已使用或已过期，请重新发起登录"))?;
    let address: String = challenge.try_get("wallet_address").map_err(|_| failed())?;
    let network: String = challenge.try_get("network").map_err(|_| failed())?;
    let stored_origin: String = challenge.try_get("origin").map_err(|_| failed())?;
    if network != config.network || stored_origin != config.origin {
        return Err(bad_signature());
    }
    let message: String = challenge.try_get("message_text").map_err(|_| failed())?;
    // 仅验证数据库原始消息，客户端不能替换 message、钱包、网络或过期时间。
    verify_message(&address, &message, &request.signature_base64)?;
    let wallet_id = format!("wallet_{}", hex_digest(&format!("{network}:{address}")));
    let existing = sqlx::query("SELECT user_id, wallet_address, network, status FROM wallet_identities WHERE wallet_identity_id = ? FOR UPDATE")
        .bind(&wallet_id).fetch_optional(&mut *transaction).await.map_err(|_| failed())?;
    let user_id = if let Some(wallet) = existing {
        let saved_address: String = wallet.try_get("wallet_address").map_err(|_| failed())?;
        let saved_network: String = wallet.try_get("network").map_err(|_| failed())?;
        let status: String = wallet.try_get("status").map_err(|_| failed())?;
        if saved_address != address || saved_network != network || status != "active" {
            return Err(bad_signature());
        }
        let user_id: String = wallet.try_get("user_id").map_err(|_| failed())?;
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM users WHERE user_id = ? FOR UPDATE")
                .bind(&user_id)
                .fetch_optional(&mut *transaction)
                .await
                .map_err(|_| failed())?;
        if status.as_deref() != Some("active") {
            return Err(ServiceError::forbidden("账户已停用"));
        }
        user_id
    } else {
        let user_id = id("user");
        sqlx::query("INSERT INTO users (user_id, display_name, status, created_at, updated_at, version_no) VALUES (?, ?, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '1')")
            .bind(&user_id).bind(&address).execute(&mut *transaction).await.map_err(|_| failed())?;
        // 默认排序规则可能忽略 Base58 大小写。唯一冲突会回滚并拒绝登录，绝不绑定到另一个地址。
        sqlx::query("INSERT INTO wallet_identities (wallet_identity_id, user_id, network, wallet_address, status, verified_at, created_at, updated_at) VALUES (?, ?, ?, ?, 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(&wallet_id).bind(&user_id).bind(&network).bind(&address).execute(&mut *transaction).await
            .map_err(|_| ServiceError::conflict("钱包身份正在注册或存在排序规则冲突，请核对后重试"))?;
        user_id
    };
    let token = random_token("usr")?;
    sqlx::query("INSERT INTO user_sessions (session_id, user_id, session_hash, expires_at, created_at, last_seen_at, metadata_text) VALUES (?, ?, ?, DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 12 HOUR), CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, ?)")
        .bind(id("session")).bind(&user_id).bind(hex_digest(&token))
        .bind(serde_json::json!({"network":network,"wallet_address":address}).to_string())
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    let consumed = sqlx::query("UPDATE wallet_login_challenges SET consumed_at = CURRENT_TIMESTAMP WHERE challenge_id = ? AND consumed_at IS NULL AND expires_at > CURRENT_TIMESTAMP")
        .bind(&request.challenge_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    // 挑战消费与会话写入在同一事务，最后到期检查失败时不能留下可用会话。
    if consumed.rows_affected() != 1 {
        return Err(ServiceError::unauthorized("挑战在登录过程中已过期"));
    }
    transaction.commit().await.map_err(|_| failed())?;
    Ok(LoginResponse {
        token,
        user_id,
        expires_in_seconds: 43200,
    })
}

/// 限流根据 TCP 对端 IP，忽略浏览器可伪造的转发头；反向代理下会合并为代理 IP。
async fn rate_limit(
    database: &Database,
    ip: IpAddr,
    operation: &str,
    maximum: i32,
) -> Result<(), ServiceError> {
    let window = now()? / 300;
    let bucket_id = hex_digest(&format!("{operation}:{ip}:{window}"));
    let database_pool = pool(database)?;
    sqlx::query(
        "DELETE FROM authentication_rate_buckets WHERE expires_at < CURRENT_TIMESTAMP LIMIT 200",
    )
    .execute(database_pool)
    .await
    .map_err(|_| failed())?;
    let mut transaction = database_pool.begin().await.map_err(|_| failed())?;
    let inserted = sqlx::query("INSERT INTO authentication_rate_buckets (bucket_id, request_count, expires_at) VALUES (?, 0, DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 1 HOUR))")
        .bind(&bucket_id).execute(&mut *transaction).await;
    if let Err(error) = inserted
        && !error
            .as_database_error()
            .is_some_and(|error| error.is_unique_violation())
    {
        return Err(failed());
    }
    let count: i32 = sqlx::query_scalar(
        "SELECT request_count FROM authentication_rate_buckets WHERE bucket_id = ? FOR UPDATE",
    )
    .bind(&bucket_id)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|_| failed())?;
    // 五分钟窗口满额就停止新增挑战/登录尝试，不能靠伪造浏览器转发头换身份。
    if count >= maximum {
        return Err(ServiceError {
            code: "rate_limited",
            message: "登录请求过于频繁，请在五分钟窗口结束后重试".to_owned(),
        });
    }
    sqlx::query("UPDATE authentication_rate_buckets SET request_count = request_count + 1 WHERE bucket_id = ?")
        .bind(&bucket_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(())
}

fn login_message(
    origin: &str,
    network: &str,
    address: &str,
    challenge_id: &str,
    nonce: &str,
    issued: u64,
    expires: u64,
) -> String {
    format!(
        "Agent Platform Login v1\nOrigin: {origin}\nNetwork: {network}\nWallet: {address}\nChallenge: {challenge_id}\nNonce: {nonce}\nIssued-At-Unix: {issued}\nExpires-At-Unix: {expires}\nPurpose: Sign in to Agent Platform. No transaction or asset transfer is authorized."
    )
}

fn parse_public_key(address: &str) -> Result<VerifyingKey, ServiceError> {
    // 校验公钥长度和规范编码，不能把大小写不同的钱包地址合并为同一身份。
    if address.len() < 32 || address.len() > 44 {
        return Err(ServiceError::invalid("钱包地址长度无效"));
    }
    let bytes = bs58::decode(address)
        .into_vec()
        .map_err(|_| ServiceError::invalid("钱包地址不是 Base58"))?;
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| ServiceError::invalid("钱包公钥必须为 32 字节"))?;
    let key =
        VerifyingKey::from_bytes(&bytes).map_err(|_| ServiceError::invalid("钱包公钥无效"))?;
    // 拒绝弱公钥和非规范地址表示，避免多个文本值指向同一钱包身份。
    if key.is_weak() || bs58::encode(bytes).into_string() != address {
        return Err(ServiceError::invalid("钱包公钥不符合登录要求"));
    }
    Ok(key)
}

fn verify_message(address: &str, message: &str, encoded: &str) -> Result<(), ServiceError> {
    let signature_bytes = STANDARD.decode(encoded).map_err(|_| bad_signature())?;
    let signature = Signature::from_slice(&signature_bytes).map_err(|_| bad_signature())?;
    parse_public_key(address)?
        .verify_strict(message.as_bytes(), &signature)
        .map_err(|_| bad_signature())
}

fn random_token(prefix: &str) -> Result<String, ServiceError> {
    // 会话明文只交给当前登录者，数据库存摘要，避免读库直接取得登录能力。
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| failed())?;
    let encoded: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{prefix}_{encoded}"))
}

fn now() -> Result<u64, ServiceError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| failed())
}
fn failed() -> ServiceError {
    ServiceError::internal("钱包登录暂时无法完成")
}
fn bad_signature() -> ServiceError {
    ServiceError::unauthorized("钱包签名或身份无效")
}
fn configuration() -> ServiceError {
    ServiceError::unavailable("请正确配置 PLATFORM_PUBLIC_ORIGIN 和 PLATFORM_WALLET_NETWORK")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn login_signature_rejects_every_changed_scope_field() {
        // 固定的纯测试种子，不对应部署钱包。先验证原消息，再逐项改变作用域作为对照。
        let signer = SigningKey::from_bytes(&[7_u8; 32]);
        let address = bs58::encode(signer.verifying_key().as_bytes()).into_string();
        let message = login_message(
            "https://platform.example",
            "solana-devnet",
            &address,
            "login_test",
            "test_nonce",
            100,
            400,
        );
        let signature = STANDARD.encode(signer.sign(message.as_bytes()).to_bytes());
        assert!(verify_message(&address, &message, &signature).is_ok());
        for (before, after) in [
            ("https://platform.example", "https://other.example"),
            ("solana-devnet", "solana-mainnet"),
            ("login_test", "login_other"),
            ("test_nonce", "other_nonce"),
            ("Unix: 100", "Unix: 101"),
            ("Unix: 400", "Unix: 401"),
        ] {
            let changed = message.replace(before, after);
            assert_ne!(changed, message, "反例必须实际修改消息");
            assert!(
                verify_message(&address, &changed, &signature).is_err(),
                "修改登录作用域后不能复用原签名"
            );
        }
        let another = SigningKey::from_bytes(&[8_u8; 32]);
        let another_address = bs58::encode(another.verifying_key().as_bytes()).into_string();
        assert!(verify_message(&another_address, &message, &signature).is_err());
        assert!(verify_message(&address, &message, "invalid_base64").is_err());
    }
}
