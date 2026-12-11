//! 模型文本不可信：不猜代码块、不补依赖、不接受模型指定任务版本。
use crate::{
    amount::Amount,
    scheduler::{PlanRequest, PlanStep},
    service::ServiceError,
};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GeneratedPlan {
    steps: Vec<PlanStep>,
}

pub(super) fn decode(
    text: &str,
    version: &str,
    capabilities: &[String],
    available: &str,
) -> Result<PlanRequest, ServiceError> {
    // 严格解码后再查能力、依赖和预算，不替模型补全错误，也不信任其自报任务版本。
    if text.len() > 48 * 1024 {
        return Err(ServiceError::invalid("规划结果超过允许大小"));
    }
    let generated: GeneratedPlan = serde_json::from_str(text)
        .map_err(|_| ServiceError::invalid("规划结果必须是严格的 steps JSON 对象"))?;
    if generated.steps.len() > 8 {
        return Err(ServiceError::invalid("生成建议最多包含八个步骤"));
    }
    let allowed: BTreeSet<_> = capabilities.iter().map(String::as_str).collect();
    for step in &generated.steps {
        if step.description.trim().is_empty() || !allowed.contains(step.capability_key.as_str()) {
            return Err(ServiceError::invalid("规划引用了未登记的能力"));
        }
    }
    // 任务版本由后端冻结输入指定，模型只提供步骤，不能替换约定身份。
    let plan = PlanRequest {
        task_version_id: version.to_owned(),
        steps: generated.steps,
    };
    if crate::scheduler::validate_plan(&plan)? > Amount::parse(available)? {
        return Err(ServiceError::invalid("建议步骤报价超过冻结的可用预算"));
    }
    Ok(plan)
}
