//! 渠道模型目录：管理员声明能力，策略与调用读取同一份记录，不按名称猜能力。
use std::format;

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySql, Row, Transaction, mysql::MySqlRow};

use crate::{
    database::Database,
    idempotency::{self, RequestState},
    service::{ServiceError, id, pool},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModelDefinition {
    pub model_name: String,
    pub input_modalities: Vec<String>,
    pub output_modalities: Vec<String>,
    /// 上下文窗口仅作登记信息；没有供应商 tokenizer 时不能冒称精确输入 token 门。
    pub context_tokens: Option<i32>,
    pub max_output_tokens: i32,
    pub tool_calling: bool,
    pub structured_output: bool,
    pub status: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SaveModelRequest {
    pub definition: ModelDefinition,
    /// 新增必须为空；修改必须携带读取时的内容摘要，防止旧表单覆盖新配置。
    pub expected_revision: Option<String>,
}

#[derive(Serialize)]
pub struct ModelView {
    pub channel_model_id: String,
    pub channel_id: String,
    pub definition: ModelDefinition,
    pub revision: String,
}

struct ModelRow {
    channel_model_id: String,
    channel_id: String,
    model_name: String,
    input_modalities_text: Option<String>,
    output_modalities_text: Option<String>,
    context_tokens: Option<i32>,
    max_output_tokens: Option<i32>,
    tool_calling: i32,
    structured_output: i32,
    status: String,
}

// 显式列出数据库映射，不引入 SQLx 编译期数据库或宏依赖。
impl<'r> FromRow<'r, MySqlRow> for ModelRow {
    fn from_row(row: &'r MySqlRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            channel_model_id: row.try_get("channel_model_id")?,
            channel_id: row.try_get("channel_id")?,
            model_name: row.try_get("model_name")?,
            input_modalities_text: row.try_get("input_modalities_text")?,
            output_modalities_text: row.try_get("output_modalities_text")?,
            context_tokens: row.try_get("context_tokens")?,
            max_output_tokens: row.try_get("max_output_tokens")?,
            tool_calling: row.try_get("tool_calling")?,
            structured_output: row.try_get("structured_output")?,
            status: row.try_get("status")?,
        })
    }
}

const MODEL_COLUMNS: &str = "channel_model_id, channel_id, model_name, input_modalities_text, output_modalities_text, context_tokens, max_output_tokens, tool_calling, structured_output, status";

impl ModelRow {
    fn view(self) -> Result<ModelView, ServiceError> {
        if ![0, 1].contains(&self.tool_calling) || ![0, 1].contains(&self.structured_output) {
            return Err(ServiceError::internal("模型能力布尔字段损坏"));
        }
        let decode = |value: Option<String>| {
            value
                .as_deref()
                .and_then(|text| serde_json::from_str::<Vec<String>>(text).ok())
                .ok_or_else(|| ServiceError::internal("模型模态记录缺失或损坏，须由管理员核对"))
        };
        let definition = ModelDefinition {
            model_name: self.model_name,
            input_modalities: decode(self.input_modalities_text)?,
            output_modalities: decode(self.output_modalities_text)?,
            context_tokens: self.context_tokens,
            max_output_tokens: self
                .max_output_tokens
                .ok_or_else(|| ServiceError::conflict("模型尚未登记输出上限"))?,
            tool_calling: self.tool_calling == 1,
            structured_output: self.structured_output == 1,
            status: self.status,
        };
        validate(&definition)?;
        let revision = idempotency::fingerprint(&self.channel_id, &definition)?;
        Ok(ModelView {
            channel_model_id: self.channel_model_id,
            channel_id: self.channel_id,
            definition,
            revision,
        })
    }
}

/// 首版适配器只处理文本；不能登记图片可用而在真正调用时静默丢弃图片。
fn validate(model: &ModelDefinition) -> Result<(), ServiceError> {
    // 当前适配器只支持文本，能力登记不能宣称实际无法处理的输入类型。
    if model.model_name.is_empty()
        || model.model_name.len() > 255
        || !model.model_name.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(ServiceError::invalid(
            "模型名须为 1–255 字节的非空白 ASCII，且与上游精确一致",
        ));
    }
    for modalities in [&model.input_modalities, &model.output_modalities] {
        if modalities.len() != 1 || modalities[0] != "text" {
            return Err(ServiceError::invalid(
                "当前适配器只支持 text 输入和 text 输出",
            ));
        }
    }
    if model.max_output_tokens <= 0
        || model.max_output_tokens > 65536
        || model
            .context_tokens
            .is_some_and(|context| context <= 0 || context < model.max_output_tokens)
        || !["active", "disabled"].contains(&model.status.as_str())
    {
        return Err(ServiceError::invalid(
            "模型输出上限须为 1–65536、上下文不得小于输出上限、状态须为 active/disabled",
        ));
    }
    Ok(())
}

pub async fn list(database: &Database, channel_id: &str) -> Result<Vec<ModelView>, ServiceError> {
    let pool = pool(database)?;
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM model_channels WHERE channel_id = ? AND status = 'active'",
    )
    .bind(channel_id)
    .fetch_one(pool)
    .await
    .map_err(|_| ServiceError::internal("无法读取目录所属渠道"))?;
    if exists != 1 {
        return Err(ServiceError::not_found("渠道不存在或已停用"));
    }
    let rows = sqlx::query_as::<_, ModelRow>(&format!("SELECT {MODEL_COLUMNS} FROM model_channel_models WHERE channel_id = ? ORDER BY model_name, channel_model_id"))
        .bind(channel_id).fetch_all(pool).await.map_err(|_| ServiceError::internal("无法读取模型目录"))?;
    rows.into_iter().map(ModelRow::view).collect()
}

/// 锁渠道后核对内容版本，目录、审计及幂等结果同事务提交；重试不会产生第二条模型。
pub async fn save(
    database: &Database,
    channel_id: &str,
    actor: &str,
    key: &str,
    request: SaveModelRequest,
) -> Result<(), ServiceError> {
    // 目录以精确模型名和内容版本核对，旧表单不能覆盖刚修改的能力。
    validate(&request.definition)?;
    let hash = idempotency::fingerprint(channel_id, &request)?;
    let mut transaction = pool(database)?
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始模型目录事务"))?;
    let channel: Option<String> = sqlx::query_scalar("SELECT channel_id FROM model_channels WHERE channel_id = ? AND status = 'active' FOR UPDATE")
        .bind(channel_id).fetch_optional(&mut *transaction).await.map_err(|_| ServiceError::internal("无法锁定目录渠道"))?;
    if channel.is_none() {
        return Err(ServiceError::not_found("渠道不存在或已停用"));
    }
    if let RequestState::Replayed =
        idempotency::inspect(&mut transaction, actor, key, "save_channel_model", &hash).await?
    {
        transaction
            .commit()
            .await
            .map_err(|_| ServiceError::internal("无法结束目录重试"))?;
        return Ok(());
    }
    let current = sqlx::query_as::<_, ModelRow>(&format!("SELECT {MODEL_COLUMNS} FROM model_channel_models WHERE channel_id = ? AND model_name = ? FOR UPDATE"))
        .bind(channel_id).bind(&request.definition.model_name).fetch_optional(&mut *transaction).await
        .map_err(|_| ServiceError::internal("无法核对当前模型"))?.map(ModelRow::view).transpose()?;
    let model_id = match current {
        Some(current) => {
            if current.definition.model_name != request.definition.model_name
                || request.expected_revision.as_deref() != Some(&current.revision)
            {
                return Err(ServiceError::conflict(
                    "模型名称冲突或目录已变化，请重新读取后修改",
                ));
            }
            current.channel_model_id
        }
        None => {
            if request.expected_revision.is_some() {
                return Err(ServiceError::conflict("待修改模型已不存在"));
            }
            id("channel_model")
        }
    };
    let model = &request.definition;
    // 只更新这次声明的业务字段；已有计价元数据不会因能力修改而清空。
    sqlx::query("INSERT INTO model_channel_models (channel_model_id, channel_id, model_name, input_modalities_text, output_modalities_text, context_tokens, max_output_tokens, tool_calling, structured_output, status, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP) ON DUPLICATE KEY UPDATE input_modalities_text = VALUES(input_modalities_text), output_modalities_text = VALUES(output_modalities_text), context_tokens = VALUES(context_tokens), max_output_tokens = VALUES(max_output_tokens), tool_calling = VALUES(tool_calling), structured_output = VALUES(structured_output), status = VALUES(status), updated_at = CURRENT_TIMESTAMP")
        .bind(&model_id).bind(channel_id).bind(&model.model_name)
        .bind(serde_json::to_string(&model.input_modalities).map_err(|_| ServiceError::invalid("输入模态无法保存"))?)
        .bind(serde_json::to_string(&model.output_modalities).map_err(|_| ServiceError::invalid("输出模态无法保存"))?)
        .bind(model.context_tokens).bind(model.max_output_tokens).bind(i32::from(model.tool_calling)).bind(i32::from(model.structured_output)).bind(&model.status)
        .execute(&mut *transaction).await.map_err(|_| ServiceError::conflict("模型目录写入失败"))?;
    sqlx::query("INSERT INTO audit_events (audit_event_id, actor_id, actor_type, action_code, resource_type, resource_id, details_text, created_at) VALUES (?, ?, 'user', 'channel_model_saved', 'channel_model', ?, ?, CURRENT_TIMESTAMP)")
        .bind(id("audit")).bind(actor).bind(&model_id)
        .bind(serde_json::json!({"channel_id":channel_id,"definition":model}).to_string())
        .execute(&mut *transaction).await.map_err(|_| ServiceError::internal("无法保存模型目录审计"))?;
    idempotency::remember(&mut transaction, actor, key, "save_channel_model", &hash).await?;
    transaction
        .commit()
        .await
        .map_err(|_| ServiceError::internal("无法提交模型目录"))?;
    Ok(())
}

/// 支出意图前重新锁定目录记录；能力修改提交后，新请求不能按旧能力继续登记。
pub(crate) async fn require_for_call(
    transaction: &mut Transaction<'_, MySql>,
    channel: &str,
    model: &str,
    output: u32,
    tools: bool,
) -> Result<(), ServiceError> {
    // 选中候选不代表现在仍可用；登记费用前再锁模型能力检查停用和输出限制。
    let row = sqlx::query_as::<_, ModelRow>(&format!("SELECT {MODEL_COLUMNS} FROM model_channel_models WHERE channel_id = ? AND BINARY model_name = BINARY ? FOR SHARE"))
        .bind(channel).bind(model).fetch_optional(&mut **transaction).await
        .map_err(|_| ServiceError::internal("无法复核模型能力"))?.ok_or_else(|| ServiceError::conflict("模型未登记"))?.view()?;
    let definition = row.definition;
    if definition.status != "active"
        || definition.max_output_tokens < output as i32
        || (tools && !definition.tool_calling)
    {
        return Err(ServiceError::conflict(
            "模型已停用或不满足本次输出/工具要求",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ModelDefinition, validate};
    use std::vec;

    #[test]
    fn capabilities_do_not_allow_unknown_modalities_or_impossible_limits() {
        let base = ModelDefinition {
            model_name: "model/exact-v1".to_owned(),
            input_modalities: vec!["text".to_owned()],
            output_modalities: vec!["text".to_owned()],
            context_tokens: Some(8192),
            max_output_tokens: 4096,
            tool_calling: false,
            structured_output: false,
            status: "active".to_owned(),
        };
        assert!(validate(&base).is_ok());
        let mut invalid = base.clone();
        invalid.input_modalities.push("image".to_owned());
        assert!(validate(&invalid).is_err());
        let mut invalid = base.clone();
        invalid.max_output_tokens = 0;
        assert!(validate(&invalid).is_err());
        let mut invalid = base.clone();
        invalid.context_tokens = Some(1);
        assert!(validate(&invalid).is_err());
        let mut invalid = base.clone();
        invalid.model_name.push(' ');
        assert!(validate(&invalid).is_err());
        let mut invalid = base;
        invalid.status = "unknown".to_owned();
        assert!(validate(&invalid).is_err());
    }
}
