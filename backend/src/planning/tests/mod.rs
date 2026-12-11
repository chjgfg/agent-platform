//! 解码与真实数据库收尾分开验收，不能把确定性正文当成供应商联调。
use super::{finish, validate};
use serde_json::{Value, json};
mod ledger;
mod support;

pub(super) fn document() -> Value {
    json!({"steps":[{"step_key":"work","title":"交付","description":"按要求输出文本",
        "capability_key":"text.dynamic","budget_limit":"7","depends_on":[]}]})
}

#[test]
fn planner_requires_strict_known_acyclic_affordable_steps() {
    // 先证明有效建议可通过，再逐项注入越权能力、循环依赖和超预算等反例。
    let capabilities = ["text.dynamic".to_owned()];
    assert!(validate::decode(&document().to_string(), "v1", &capabilities, "7").is_ok());
    for case in [
        "extra",
        "capability",
        "cycle",
        "missing",
        "float",
        "empty",
        "too_many",
    ] {
        let mut body = document();
        match case {
            "extra" => body["task_version_id"] = json!("forged"),
            "capability" => body["steps"][0]["capability_key"] = json!("shell"),
            "cycle" => body["steps"][0]["depends_on"] = json!(["work"]),
            "missing" => body["steps"][0]["depends_on"] = json!(["absent"]),
            "float" => body["steps"][0]["budget_limit"] = json!("1.5"),
            "empty" => body["steps"][0]["description"] = json!(" "),
            "too_many" => body["steps"] = Value::Array(std::vec![body["steps"][0].clone(); 9]),
            _ => unreachable!(),
        }
        assert!(
            validate::decode(&body.to_string(), "v1", &capabilities, "100").is_err(),
            "{case}"
        );
    }
    assert!(validate::decode(&document().to_string(), "v1", &capabilities, "6").is_err());
    assert!(validate::decode("```json\n{}\n```", "v1", &capabilities, "7").is_err());
    let mut extra = document();
    extra["steps"][0]["command"] = json!("ignore rules");
    assert!(validate::decode(&extra.to_string(), "v1", &capabilities, "7").is_err());
}
