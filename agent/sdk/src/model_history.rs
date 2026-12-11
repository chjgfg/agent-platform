//! 模型账本公开视图，不含供应商 Key、地址、正文或凭证存储信息。
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCallRecord {
    pub call_id: String,
    pub request_id: String,
    pub task_id: String,
    pub task_version_id: Option<String>,
    pub step_id: Option<String>,
    pub execution_id: Option<String>,
    pub agent_id: String,
    pub channel_id: String,
    pub model_name: String,
    // 账本状态与预算状态分开；completed 说明调用收尾完成，并不等于费用已经核价。
    pub status: String,
    // token 与金额使用十进制文本，跨语言读取时不损失整数精度。
    pub input_tokens: Option<String>,
    pub output_tokens: Option<String>,
    pub estimated_cost: Option<String>,
    pub actual_cost: Option<String>,
    pub usage_status: String,
    pub error_code: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    // 保留当时渠道选择及策略依据，方便追溯该 Agent 为什么使用这条渠道，而非按当前配置猜测。
    pub selection_id: String,
    pub policy_id: Option<String>,
    pub selection_reason: Option<String>,
    pub privacy_check: Option<String>,
    pub budget_check: Option<String>,
    pub reserved_amount: Option<String>,
    /// 当前预算账面金额；核对后可能低于或高于原预留。released 状态不占用预算。
    pub accounted_amount: Option<String>,
    pub reservation_status: Option<String>,
}
