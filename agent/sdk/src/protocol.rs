//! 执行输入与回执的共同编码，后端复用同一实现，避免签名字段各写一套。
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{AgentError, TaskInput, ToolPermission};

pub const RECEIPT_PROTOCOL: &str = "agent_receipt_v2";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptScope {
    pub protocol_version: String,
    pub platform_domain: String,
    pub input_sha256: String,
    pub task_id: String,
    pub task_version_id: String,
    pub step_id: String,
    pub execution_id: String,
    pub attempt: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputObject {
    pub file_id: String,
    pub filename: String,
    pub sha256: String,
}

/// 不含模型令牌、文件授权 URL 或过期时间：更新短期授权不会改变实际业务输入。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputManifest {
    pub platform_domain: String,
    pub task_id: String,
    pub task_version_id: String,
    pub step_id: String,
    pub execution_id: String,
    pub attempt: u32,
    pub goal: String,
    pub input_files: Vec<InputObject>,
    pub output_requirements: serde_json::Value,
    pub feedback: Option<String>,
    pub tool_permissions: Vec<ToolPermission>,
}

impl InputManifest {
    pub fn sha256(&self) -> Result<String, AgentError> {
        // 先按共同规则规范 JSON 再散列，后端和 Agent 不能各用一套字段顺序生成签名摘要。
        let digest = Sha256::digest(canonical_bytes(&serde_json::to_value(self)?)?);
        Ok(crate::hex(&digest))
    }

    /// 检查点只比较业务输入。签名摘要仍包含执行身份，两者不能互相替代。
    pub fn checkpoint_sha256(&self) -> Result<String, AgentError> {
        // 明列字段，防止以后增加执行控制字段时意外改变可恢复业务的范围。
        let business = serde_json::json!({
            "protocol": "agent_checkpoint_input_v1",
            "platform_domain": self.platform_domain,
            "task_id": self.task_id,
            "task_version_id": self.task_version_id,
            "step_id": self.step_id,
            "goal": self.goal,
            "input_files": self.input_files,
            "output_requirements": self.output_requirements,
            "feedback": self.feedback,
            "tool_permissions": self.tool_permissions,
        });
        Ok(crate::hex(&Sha256::digest(canonical_bytes(&business)?)))
    }
}

impl TaskInput {
    pub fn manifest(&self) -> InputManifest {
        let mut input_files: Vec<_> = self
            .input_files
            .iter()
            .map(|file| InputObject {
                file_id: file.file_id.clone(),
                filename: file.filename.clone(),
                sha256: file.sha256.clone(),
            })
            .collect();
        // 文件授权返回顺序可能变化，按 file_id 排序后让相同业务输入得到稳定摘要。
        input_files.sort_by(|left, right| left.file_id.cmp(&right.file_id));
        InputManifest {
            platform_domain: self.platform_domain.clone(),
            task_id: self.task_id.clone(),
            task_version_id: self.task_version_id.clone(),
            step_id: self.step_id.clone(),
            execution_id: self.execution_id.clone(),
            attempt: self.attempt,
            goal: self.goal.clone(),
            input_files,
            output_requirements: self.output_requirements.clone(),
            feedback: self.feedback.clone(),
            tool_permissions: self.tool_permissions.clone(),
        }
    }

    pub fn calculate_input_sha256(&self) -> Result<String, AgentError> {
        self.manifest().sha256()
    }

    pub fn validate_input(&self) -> Result<(), AgentError> {
        // 同一输入不能重复引用同一 file_id；摘要、代次、平台标识和每份文件摘要一起检查。
        let ids: std::collections::BTreeSet<_> =
            self.input_files.iter().map(|file| &file.file_id).collect();
        if self.attempt == 0
            || ids.len() != self.input_files.len()
            || !valid_domain(&self.platform_domain)
            || self.input_sha256 != self.calculate_input_sha256()?
            || self
                .input_files
                .iter()
                .any(|file| !valid_sha256(&file.sha256))
        {
            return Err(AgentError::Invalid(
                "执行输入摘要、平台标识或文件摘要无效".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn receipt_scope(&self) -> ReceiptScope {
        ReceiptScope {
            protocol_version: RECEIPT_PROTOCOL.to_owned(),
            platform_domain: self.platform_domain.clone(),
            input_sha256: self.input_sha256.clone(),
            task_id: self.task_id.clone(),
            task_version_id: self.task_version_id.clone(),
            step_id: self.step_id.clone(),
            execution_id: self.execution_id.clone(),
            attempt: self.attempt,
        }
    }
}

pub fn receipt_digest(
    scope: &ReceiptScope,
    result: &serde_json::Value,
) -> Result<[u8; 32], AgentError> {
    if scope.attempt == 0
        || scope.protocol_version != RECEIPT_PROTOCOL
        || !valid_domain(&scope.platform_domain)
        || !valid_sha256(&scope.input_sha256)
    {
        return Err(AgentError::Invalid(
            "不支持的回执版本、平台标识或输入摘要".to_owned(),
        ));
    }
    // 签名把平台、任务版本、执行代次和结果绑定起来，不能跨平台或跨轮次复用。
    let payload = serde_json::json!({ "scope": scope, "result": result });
    Ok(Sha256::digest(canonical_bytes(&payload)?).into())
}

pub fn valid_domain(domain: &str) -> bool {
    !domain.is_empty()
        && domain.len() <= 255
        && domain
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._:/".contains(&byte))
}

pub fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// 对象键递归排序、数组保序，再由 serde_json 编成紧凑 UTF-8；不是 RFC 8785 声明。
pub fn canonical_bytes(value: &serde_json::Value) -> Result<Vec<u8>, AgentError> {
    fn ordered(value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(object) => {
                let mut keys: Vec<_> = object.keys().collect();
                // 对象键排序消除 JSON 对象字段顺序差异；数组保留业务顺序，不能一起排序。
                keys.sort_unstable();
                let mut sorted = serde_json::Map::new();
                for key in keys {
                    sorted.insert(key.clone(), ordered(&object[key]));
                }
                serde_json::Value::Object(sorted)
            }
            serde_json::Value::Array(items) => {
                serde_json::Value::Array(items.iter().map(ordered).collect())
            }
            value => value.clone(),
        }
    }
    Ok(serde_json::to_vec(&ordered(value))?)
}

#[cfg(test)]
mod tests {
    use crate::{AgentResult, FileGrant, ResultStatus, SignedReceipt, TaskInput, UsageSummary};
    use ed25519_dalek::SigningKey;

    fn task() -> TaskInput {
        let mut task = TaskInput {
            platform_domain: "platform.test.dev".to_owned(),
            input_sha256: String::new(),
            task_id: "task_test".to_owned(),
            task_version_id: "version_test".to_owned(),
            step_id: "step_test".to_owned(),
            execution_id: "execution_test".to_owned(),
            attempt: 1,
            goal: "检查输入并提交报告".to_owned(),
            output_requirements: serde_json::json!({"format":"text"}),
            feedback: None,
            model_access: None,
            tool_permissions: Vec::new(),
            input_files: std::vec![FileGrant {
                file_id: "file_test".to_owned(),
                filename: "input.txt".to_owned(),
                sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
                    .to_owned(),
                read_url: "https://files.example/share/test/input.txt".to_owned(),
                upload_url: None,
                expires_at: "400".to_owned()
            }],
        };
        task.input_sha256 = task.calculate_input_sha256().expect("测试清单可以编码");
        task
    }

    #[test]
    fn input_manifest_ignores_temporary_grants_but_detects_business_changes() {
        let original = task();
        assert!(original.validate_input().is_ok());
        // 只刷新短期链接不会改变业务输入；修改目标或内容摘要必须让原输入验证失败。
        let mut refreshed = original.clone();
        refreshed.input_files[0].read_url =
            "https://files.example/share/renewed/input.txt".to_owned();
        refreshed.input_files[0].expires_at = "900".to_owned();
        assert!(refreshed.validate_input().is_ok());
        let mut changed = original.clone();
        changed.goal.push_str(" changed");
        assert!(changed.validate_input().is_err());
        let mut changed = original.clone();
        changed.input_files[0].sha256 = "f".repeat(64);
        assert!(changed.validate_input().is_err());
        let mut changed = original;
        changed.feedback = Some("本轮需要新的审核".to_owned());
        assert!(changed.validate_input().is_err());
    }

    #[test]
    fn checkpoint_digest_tracks_business_changes_but_ignores_execution_identity() {
        let original = task();
        let digest = original.manifest().checkpoint_sha256().unwrap();
        let mut retry = original.clone();
        retry.execution_id.push_str("_next");
        retry.attempt += 1;
        retry.input_sha256 = retry.calculate_input_sha256().unwrap();
        retry.validate_input().unwrap();
        // 执行签名摘要随新代次变化，业务检查点摘要可保持一致；两种摘要承担不同恢复职责。
        assert_ne!(original.input_sha256, retry.input_sha256);
        assert_eq!(digest, retry.manifest().checkpoint_sha256().unwrap());
        retry.input_files[0].read_url.push_str("-renewed");
        retry.input_files[0].expires_at = "1000".to_owned();
        assert_eq!(digest, retry.manifest().checkpoint_sha256().unwrap());
        for field in 0..10 {
            let mut changed = original.clone();
            match field {
                0 => changed.platform_domain.push_str(".other"),
                1 => changed.task_id.push_str("_other"),
                2 => changed.task_version_id.push_str("_other"),
                3 => changed.step_id.push_str("_other"),
                4 => changed.goal.push_str(" changed"),
                5 => changed.input_files[0].sha256 = "f".repeat(64),
                6 => changed.input_files[0].file_id.push_str("_other"),
                7 => changed.output_requirements = serde_json::json!({"format":"pdf"}),
                8 => changed.feedback = Some("需要重新审核".to_owned()),
                _ => changed.tool_permissions.push(crate::ToolPermission {
                    tool_key: "count".to_owned(),
                    permission_level: "read".to_owned(),
                    input_schema: serde_json::json!({"type":"object"}),
                }),
            }
            assert_ne!(
                digest,
                changed.manifest().checkpoint_sha256().unwrap(),
                "业务字段 {field} 变化后不能复用进度"
            );
        }
    }

    #[test]
    fn receipt_is_bound_to_platform_input_and_execution_scope() {
        let original = task();
        let result = AgentResult {
            status: ResultStatus::Submitted,
            summary: "完成".to_owned(),
            artifacts: Vec::new(),
            usage: UsageSummary::default(),
        };
        let receipt = SignedReceipt::sign(&original, &result, &SigningKey::from_bytes(&[9_u8; 32]))
            .expect("原输入可以签名");
        assert!(receipt.verify(&original, &result).is_ok());
        for field in 0..7 {
            let mut changed = original.clone();
            match field {
                0 => changed.platform_domain.push_str(".other"),
                1 => changed.input_sha256 = "f".repeat(64),
                2 => changed.task_id.push_str("_other"),
                3 => changed.task_version_id.push_str("_other"),
                4 => changed.step_id.push_str("_other"),
                5 => changed.execution_id.push_str("_other"),
                _ => changed.attempt += 1,
            }
            assert!(
                receipt.verify(&changed, &result).is_err(),
                "任一签名作用域改变后不能复用原回执"
            );
        }
        let mut changed_result = result.clone();
        changed_result.summary.push_str(" changed");
        assert!(receipt.verify(&original, &changed_result).is_err());
        // 运行账本剥离授权链接后，已冻结的作用域仍足以重传同一签名。
        let mut redacted = original;
        redacted.input_files.clear();
        assert!(receipt.verify(&redacted, &result).is_ok());
        assert!(
            SignedReceipt::sign(&redacted, &result, &SigningKey::from_bytes(&[9_u8; 32])).is_err()
        );
    }
}
