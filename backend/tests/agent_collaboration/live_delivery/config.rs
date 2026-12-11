//! 专项只允许已授权的 AMD；可从本机数据库密文读取 Key，读取不修改原渠道或凭证。
use super::super::{Harness, TestAgent, json_response};
use reqwest::StatusCode;
use serde_json::json;
use sqlx::mysql::MySqlPoolOptions;
use std::{env, format};

pub(crate) struct LiveConfig {
    pub base: String,
    pub name: String,
    pub key: String,
    pub resolver: String,
}

impl LiveConfig {
    pub async fn load() -> Self {
        let base = env::var("LIVE_MODEL_BASE_URL").expect("显式设置已授权的模型地址");
        let name = env::var("LIVE_MODEL_NAME").expect("显式设置模型名称");
        let url = reqwest::Url::parse(&base).expect("模型地址格式应有效");
        assert_eq!(url.scheme(), "https");
        assert_eq!(
            url.host_str(),
            Some("developer.amd.com.cn"),
            "本专项仅调用已授权 AMD，不探测停用渠道"
        );
        let key = match env::var("MODEL_SECRET_LIVE_VALIDATION") {
            Ok(key) => key,
            Err(_) => {
                assert_eq!(
                    env::var("LIVE_MODEL_CREDENTIAL_SOURCE").as_deref(),
                    Ok("local-database"),
                    "须明确选择本机密文来源或用环境传入 Key"
                );
                Self::read_local_secret(&base, &name).await
            }
        };
        let resolver = env::var("PLATFORM_DNS_RESOLVER").unwrap_or_else(|_| "system".to_owned());
        Self {
            base,
            name,
            key,
            resolver,
        }
    }

    async fn read_local_secret(base: &str, name: &str) -> String {
        let raw = env::var("PLATFORM_TEST_MYSQL_URL").expect("需要本机数据库连接");
        let url = reqwest::Url::parse(&raw).expect("本机数据库连接格式有效");
        assert_eq!(url.scheme(), "mysql");
        assert!(["localhost", "127.0.0.1", "[::1]"].contains(&url.host_str().unwrap_or_default()));
        let pool = MySqlPoolOptions::new()
            .max_connections(1)
            .connect(&raw)
            .await
            .unwrap_or_else(|_| panic!("无法读取本机模型凭证数据库"));
        let rows: Vec<(String,String,String)> = sqlx::query_as(
            "SELECT c.channel_id, k.credential_id, k.secret_ciphertext FROM model_channels c JOIN model_credentials k ON k.channel_id = c.channel_id JOIN model_channel_models m ON m.channel_id = c.channel_id WHERE BINARY c.base_url = BINARY ? AND BINARY m.model_name = BINARY ? AND c.status = 'active' AND m.status = 'active' AND k.status = 'active' AND k.revoked_at IS NULL AND k.secret_ciphertext IS NOT NULL AND (k.valid_from IS NULL OR k.valid_from <= CURRENT_TIMESTAMP) AND (k.valid_until IS NULL OR k.valid_until > CURRENT_TIMESTAMP) ORDER BY k.created_at DESC LIMIT 2"
        ).bind(base).bind(name).fetch_all(&pool).await.expect("仅只读查询有效的目标渠道密文");
        pool.close().await;
        assert_eq!(rows.len(), 1, "本次必须唯一定位有效渠道凭证，不猜测选 Key");
        let (channel, credential, ciphertext) = &rows[0];
        platform_backend::secrets::decrypt(ciphertext, &format!("{channel}:{credential}"))
            .expect("只在内存使用 Windows 凭据注入的主密钥解密")
    }

    /// 两个数据库 Agent 共享同一渠道和密钥，各自的候选策略仍独立保存并由后端选择。
    pub async fn install(&self, test: &Harness, agents: &[&TestAgent]) {
        // 仅将已授权模型装入隔离库，各 Agent 保存独立策略，供应商密钥可共用。
        let created = json_response(test.http.post(format!("{}/api/v1/model-channels",test.base))
            .bearer_auth(&test.admin_token).json(&json!({"name":"explicit-live-delivery", "provider_name":"user-authorized",
                "base_url":self.base,"protocol_type":"openai_chat","privacy_level":"public_only","allow_private_data":false}))
            .send().await.unwrap()).await;
        let channel = created["channel_id"].as_str().unwrap();
        super::super::model_catalog::save_definition(
            test,
            channel,
            super::super::model_catalog::definition(&self.name, 4096, false),
        )
        .await;
        assert_eq!(
            test.http
                .post(format!("{}/api/v1/model-credentials", test.base))
                .bearer_auth(&test.admin_token)
                .json(&json!({"channel_id":channel,
                "secret_ref":"env:MODEL_SECRET_LIVE_VALIDATION","key_version":"live-delivery-v1"}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        for agent in agents {
            assert_eq!(test.http.put(format!("{}/api/v1/agents/{}/model-policy",test.base,agent.id))
                .bearer_auth(&test.admin_token).json(&json!({"candidates":[{"channel_id":channel,"model_name":self.name,"max_cost":"2"}]}))
                .send().await.unwrap().status(), StatusCode::NO_CONTENT);
        }
    }
}
