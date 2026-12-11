//! 读取进程环境启动通用模型 Agent；新增角色在数据库注册，不在源码按名称写分支。
use ed25519_dalek::SigningKey;
use platform_agent_runtime::{AgentRuntime, ModelAgent};
use platform_agent_sdk::{AgentClient, ToolRegistry};
use std::{env, error::Error, path::Path};

#[path = "support/word_count.rs"]
mod word_count;
use word_count::WordCountTool;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let client = AgentClient::new(
        env::var("PLATFORM_URL")?,
        env::var("AGENT_ID")?,
        env::var("AGENT_ACCESS_TOKEN")?,
        env::var("AGENT_PLATFORM_DOMAIN")?,
    )?
    .with_agent_version_id(env::var("AGENT_VERSION_ID")?)?;
    // 签名种子仅从进程环境读取；它代表 Agent 回执身份，与模型渠道 API Key 是两回事。
    let seed = env::var("AGENT_SIGNING_SEED_HEX")?;
    if seed.len() != 64 || !seed.is_ascii() {
        return Err("Agent 签名种子必须是 32 字节 hex".into());
    }
    let mut bytes = [0_u8; 32];
    for (index, output) in bytes.iter_mut().enumerate() {
        *output = u8::from_str_radix(&seed[index * 2..index * 2 + 2], 16)?;
    }
    let key = SigningKey::from_bytes(&bytes);
    // 账本路径应保持稳定；每次换成新路径会丢失本机用于防重和恢复的历史依据。
    let journal = env::var("AGENT_JOURNAL_PATH")
        .unwrap_or_else(|_| "agent/runtime/data/runtime.sqlite".to_owned());
    let mut tools = ToolRegistry::default();
    tools.register(WordCountTool)?;
    AgentRuntime::open(client, ModelAgent, key, Path::new(&journal))
        .await?
        .with_tools(tools)
        .run()
        .await?;
    Ok(())
}
