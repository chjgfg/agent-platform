//! 只统计文本词数；平台数据库仍须给当前 Agent 版本和任务授予同名、同 schema 的工具权限。
use platform_agent_sdk::{AgentError, AgentTool, ToolDefinition, async_trait};
use serde_json::{Value, json};

pub struct WordCountTool;

#[async_trait]
impl AgentTool for WordCountTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            tool_key: "word_count".to_owned(),
            description: "统计给定文本的空白分隔词数".to_owned(),
            permission_level: "read".to_owned(),
            input_schema: json!({
                "type":"object", "properties":{"text":{"type":"string","maxLength":4096}},
                "required":["text"], "additionalProperties":false
            }),
        }
    }

    async fn execute(&self, input: Value) -> Result<Value, AgentError> {
        // SDK 会先做任务授权和结构检查；实现仍检查自身所需文本字段，避免直接索引造成 panic。
        let text = input
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| AgentError::Invalid("缺少待统计文本".to_owned()))?;
        Ok(json!({"word_count":text.split_whitespace().count()}))
    }
}
