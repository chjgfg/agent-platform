use std::{env, format, time::Duration};

use platform_agent_sdk::FileGrant;
use reqwest::{Client, Url};
use serde::Deserialize;

use crate::service::ServiceError;

#[cfg(test)]
mod tests;
mod upload;

/// 文件服务管理令牌只保留在后端进程中，Agent 只收到单文件限时读取令牌。
pub struct FileServiceClient {
    http: Client,
    base: Url,
    token: String,
}

#[derive(Deserialize)]
struct GrantResponse {
    url: String,
    expires_at: String,
}

#[derive(Deserialize)]
pub struct FileMetadata {
    pub file_id: String,
    pub safe_display_name: String,
    // 文件服务保留 sha256: 前缀；平台/Agent 协议统一使用 64 位小写十六进制。
    #[serde(default, deserialize_with = "deserialize_file_sha256")]
    pub sha256: Option<String>,
    pub file_state: String,
    pub object_state: String,
    pub task_id: Option<String>,
    pub owner_id: Option<String>,
}

impl FileServiceClient {
    pub async fn retain_task_input(
        &self,
        file_id: &str,
        task_version_id: &str,
        task_id: &str,
        creator: &str,
        principal: &crate::auth::Principal,
    ) -> Result<(), ServiceError> {
        validate_file_id(file_id)?;
        let metadata = self.metadata(file_id).await?;
        if metadata.file_state != "available" || metadata.object_state != "present" {
            return Err(ServiceError::conflict("输入文件尚不可用"));
        }
        // 服务令牌能读取全站文件，必须先检查用户是否有权把文件加入本任务。
        if !principal.is_administrator()
            && metadata.task_id.as_deref() != Some(task_id)
            && metadata.owner_id.as_deref() != Some(creator)
        {
            return Err(ServiceError::forbidden("输入文件不属于此任务或任务创建者"));
        }
        self.http.post(self.path(&format!("/api/v1/files/{file_id}/references"))?)
            .bearer_auth(&self.token)
            .json(&serde_json::json!({"source_type":"task","source_id":task_version_id,"reference_type":"agreement_input"}))
            .send().await.map_err(|_| ServiceError::unavailable("无法保留任务输入文件"))?
            .error_for_status().map_err(|_| ServiceError::conflict("文件服务拒绝保留任务输入"))?;
        Ok(())
    }
    pub async fn retain_delivery(
        &self,
        file_id: &str,
        execution_id: &str,
    ) -> Result<(), ServiceError> {
        // 登记持久交付引用，后续删除需先检查引用，不能让验收证据被直接移走。
        validate_file_id(file_id)?;
        self.http.post(self.path(&format!("/api/v1/files/{file_id}/references"))?)
            .bearer_auth(&self.token)
            .json(&serde_json::json!({"source_type":"execution","source_id":execution_id,"reference_type":"delivery_evidence"}))
            .send().await.map_err(|_| ServiceError::unavailable("无法保留交付文件引用"))?
            .error_for_status().map_err(|_| ServiceError::conflict("文件服务拒绝保留交付证据"))?;
        Ok(())
    }
    pub fn from_env() -> Result<Self, ServiceError> {
        let raw = env::var("FILE_SERVICE_URL")
            .map_err(|_| ServiceError::unavailable("未配置 FILE_SERVICE_URL"))?;
        let base =
            Url::parse(&raw).map_err(|_| ServiceError::invalid("FILE_SERVICE_URL 格式错误"))?;
        if !["http", "https"].contains(&base.scheme())
            || !base.username().is_empty()
            || base.password().is_some()
        {
            return Err(ServiceError::invalid(
                "文件服务地址必须是无内嵌密码的 HTTP 地址",
            ));
        }
        let token = env::var("FILE_SERVICE_ADMIN_TOKEN")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| ServiceError::unavailable("未配置文件服务连接凭证"))?;
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| ServiceError::internal("无法初始化文件服务客户端"))?;
        Ok(Self { http, base, token })
    }

    fn path(&self, suffix: &str) -> Result<Url, ServiceError> {
        self.base
            .join(suffix)
            .map_err(|_| ServiceError::internal("文件服务路径无效"))
    }

    pub async fn metadata(&self, file_id: &str) -> Result<FileMetadata, ServiceError> {
        validate_file_id(file_id)?;
        self.http
            .get(self.path(&format!("/api/v1/files/{file_id}"))?)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|_| ServiceError::unavailable("文件服务暂时不可用"))?
            .error_for_status()
            .map_err(|_| ServiceError::conflict("文件服务拒绝读取元数据"))?
            .json()
            .await
            .map_err(|_| ServiceError::internal("文件服务元数据格式错误"))
    }

    pub async fn grant(&self, file_id: &str, agent_id: &str) -> Result<FileGrant, ServiceError> {
        // 先核对对象已完成，再签发单文件限时权限；全站管理令牌不传给 Agent。
        let metadata = self.metadata(file_id).await?;
        if metadata.file_state != "available" || metadata.object_state != "present" {
            return Err(ServiceError::conflict("任务输入文件尚未完成或对象缺失"));
        }
        let grant: GrantResponse = self
            .http
            .post(self.path(&format!("/api/v1/files/{file_id}/grant"))?)
            .bearer_auth(&self.token)
            .json(
                &serde_json::json!({"action": "read", "subject_id": agent_id, "ttl_seconds": 900}),
            )
            .send()
            .await
            .map_err(|_| ServiceError::unavailable("文件授权服务暂时不可用"))?
            .error_for_status()
            .map_err(|_| ServiceError::conflict("无法为任务输入文件授权"))?
            .json()
            .await
            .map_err(|_| ServiceError::internal("文件授权返回格式错误"))?;
        if !grant.url.starts_with("/share/") {
            return Err(ServiceError::internal("文件服务返回了不受支持的授权路径"));
        }
        let read_url = self.path(&grant.url)?;
        // 限时授权必须仍属于配置的文件服务，不能让异常回包诱导 Agent 下载到外部地址。
        if read_url.origin() != self.base.origin() {
            return Err(ServiceError::internal("文件授权地址不属于配置的文件服务"));
        }
        let sha256 = metadata
            .sha256
            .filter(|value| platform_agent_sdk::protocol::valid_sha256(value))
            .ok_or_else(|| ServiceError::conflict("文件缺少有效的 SHA-256，不能下发给 Agent"))?;
        Ok(FileGrant {
            file_id: metadata.file_id,
            filename: metadata.safe_display_name,
            sha256,
            read_url: read_url.to_string(),
            upload_url: None,
            expires_at: grant.expires_at,
        })
    }
}

pub async fn grant_inputs(
    file_ids: &[String],
    agent_id: &str,
) -> Result<Vec<FileGrant>, ServiceError> {
    // 没有输入文件时直接返回空列表，不要求无用的文件服务网络调用。
    if file_ids.is_empty() {
        return Ok(Vec::new());
    }
    let client = FileServiceClient::from_env()?;
    let mut grants = Vec::with_capacity(file_ids.len());
    for file_id in file_ids {
        grants.push(client.grant(file_id, agent_id).await?);
    }
    Ok(grants)
}

fn validate_file_id(value: &str) -> Result<(), ServiceError> {
    if value.strip_prefix("file_").is_some_and(|suffix| {
        suffix.len() == 32 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
    }) {
        Ok(())
    } else {
        Err(ServiceError::invalid("文件 ID 格式无效"))
    }
}

/// 只接受已知的两种文件服务表示，其他算法、大小写和重复前缀均不能默默兼容。
fn canonical_file_sha256(value: &str) -> Result<&str, &'static str> {
    let digest = value.strip_prefix("sha256:").unwrap_or(value);
    if platform_agent_sdk::protocol::valid_sha256(digest) {
        Ok(digest)
    } else {
        Err("文件服务 SHA-256 格式无效")
    }
}

fn deserialize_file_sha256<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    value
        .map(|text| {
            canonical_file_sha256(&text)
                .map(str::to_owned)
                .map_err(serde::de::Error::custom)
        })
        .transpose()
}
