use std::{env, format};

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use base64::{Engine, engine::general_purpose::STANDARD};

use crate::service::ServiceError;

/// 主密钥只来自进程环境。密文含随机 nonce 与认证标签，数据库本身不能解密 API Key。
fn cipher() -> Result<Aes256Gcm, ServiceError> {
    let encoded = env::var("MODEL_MASTER_KEY_BASE64")
        .map_err(|_| ServiceError::unavailable("未配置模型凭证加密主密钥"))?;
    let key = STANDARD
        .decode(encoded)
        .map_err(|_| ServiceError::invalid("模型凭证主密钥编码无效"))?;
    Aes256Gcm::new_from_slice(&key)
        .map_err(|_| ServiceError::invalid("模型凭证主密钥必须是 32 字节"))
}

pub fn encrypt(secret: &str, context: &str) -> Result<String, ServiceError> {
    // 每次加密生成新 nonce，并将密文绑定调用方提供的渠道/凭证上下文。
    if secret.trim().is_empty() || secret.len() > 8192 {
        return Err(ServiceError::invalid("模型 Key 不能为空或超过长度限制"));
    }
    let mut nonce_bytes = [0_u8; 12];
    getrandom::fill(&mut nonce_bytes)
        .map_err(|_| ServiceError::internal("无法生成凭证加密随机数"))?;
    let encrypted = cipher()?
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: secret.as_bytes(),
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| ServiceError::internal("模型凭证加密失败"))?;
    let mut payload = nonce_bytes.to_vec();
    payload.extend(encrypted);
    Ok(format!("aes256gcm:v1:{}", STANDARD.encode(payload)))
}

pub fn decrypt(encrypted: &str, context: &str) -> Result<String, ServiceError> {
    // 解密必须带相同上下文，搬到另一凭证编号的密文会认证失败。
    let encoded = encrypted
        .strip_prefix("aes256gcm:v1:")
        .ok_or_else(|| ServiceError::internal("模型凭证密文版本不受支持"))?;
    let payload = STANDARD
        .decode(encoded)
        .map_err(|_| ServiceError::internal("模型凭证密文损坏"))?;
    if payload.len() < 28 {
        return Err(ServiceError::internal("模型凭证密文不完整"));
    }
    let plain = cipher()?
        .decrypt(
            Nonce::from_slice(&payload[..12]),
            Payload {
                msg: &payload[12..],
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| ServiceError::internal("模型凭证认证失败，请检查主密钥"))?;
    String::from_utf8(plain).map_err(|_| ServiceError::internal("模型凭证内容格式错误"))
}

pub fn from_reference(reference: &str) -> Result<String, ServiceError> {
    // 仅允许专门的模型密钥前缀，不能借接口读取数据库密码等任意环境变量。
    let name = reference
        .strip_prefix("env:MODEL_SECRET_")
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        })
        .ok_or_else(|| ServiceError::invalid("凭证引用须使用 env:MODEL_SECRET_名称"))?;
    env::var(format!("MODEL_SECRET_{name}"))
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ServiceError::unavailable("所引用的模型凭证未配置"))
}
