//! 执行模型与草稿规划共用出站门；意图必须先落库，一个意图只尝试发送一次。
use super::{ADDRESS_TIMEOUT, UPSTREAM_TIMEOUT, ensure_sendable, mark_not_sent, mark_unknown};
use crate::service::ServiceError;
use reqwest::Url;
use serde_json::Value;

pub(crate) async fn send(
    pool: &sqlx::MySqlPool,
    call: &str,
    url: Url,
    secret: String,
    payload: Value,
) -> Result<Value, ServiceError> {
    // 意图已落库才进入这里；发送前拒绝可以释放费用，发送后不确定必须保留。
    // 解析失败发生在发送前，可以释放；地址门不因规划发生在草稿阶段而放宽。
    let http = match tokio::time::timeout(
        ADDRESS_TIMEOUT,
        crate::secure_url::client_for_public_https(&url, UPSTREAM_TIMEOUT),
    )
    .await
    {
        Ok(Ok(client)) => client,
        Ok(Err(error)) => {
            mark_not_sent(pool, call, "channel_address_rejected").await?;
            return Err(error);
        }
        Err(_) => {
            mark_not_sent(pool, call, "channel_lookup_timeout").await?;
            return Err(ServiceError::unavailable(
                "模型渠道地址解析超时，请核对调用记录",
            ));
        }
    };
    ensure_sendable(pool, call).await?;
    let response = match http
        .post(url)
        .bearer_auth(secret)
        .json(&payload)
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => response,
        _ => {
            mark_unknown(pool, call, "upstream_unconfirmed").await?;
            return Err(ServiceError::unavailable(
                "模型调用结果未确认，已保留预算并停止自动重试",
            ));
        }
    };
    match read_response(response).await {
        Ok(value) => Ok(value),
        Err(()) => {
            mark_unknown(pool, call, "invalid_upstream_response").await?;
            Err(ServiceError::unavailable(
                "模型正文不完整、过大或不是 JSON，调用待核对",
            ))
        }
    }
}

/// 只限制读取正文；测试通过本机 HTTP 注入真实截断流，出站公网限制仍由 send 执行。
async fn read_response(mut response: reqwest::Response) -> Result<Value, ()> {
    // 同时限制声明长度和实际累计长度，避免上游缺省或伪造 Content-Length 耗尽内存。
    const MAXIMUM: usize = 2 * 1024 * 1024;
    // Content-Length 不是可信承诺；缺省或谎报时仍逐块限制实际累计字节。
    if response
        .content_length()
        .is_some_and(|length| length > MAXIMUM as u64)
    {
        return Err(());
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= MAXIMUM - body.len() => {
                body.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return Err(()),
        }
    }
    serde_json::from_slice(&body).map_err(|_| ())
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
