//! CreateTaskArgs 的链上数据定义。字段和枚举次序是协议的一部分。
use super::MilestoneInput;
use anchor_lang::prelude::*;

#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct CreateTaskArgs {
    /// 调用者提供的非零任务摘要。
    pub task_hash: [u8; 32],
    /// 调用者签署的非零条款摘要。
    pub terms_hash: [u8; 32],
    /// 显式声明理解当前资金规则。
    pub rule_version: u16,
    /// 任务条款确定的验收者。
    pub reviewer: Pubkey,
    /// 任务条款确定的仲裁者。
    pub arbitrator: Pubkey,
    /// 未来的交付截止时间。
    pub deadline: i64,
    /// 必须晚于交付截止的验收截止时间。
    pub review_deadline: i64,
    /// 必须晚于验收截止的争议截止时间。
    pub dispute_deadline: i64,
    /// 必须晚于争议截止的仲裁截止时间。
    pub arbitration_deadline: i64,
    /// 一至八项收款人与报价，创建后不允许随意更换。
    pub milestones: Vec<MilestoneInput>,
}
