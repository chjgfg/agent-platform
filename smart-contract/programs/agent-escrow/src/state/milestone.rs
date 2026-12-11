//! Milestone 的链上数据定义。字段和枚举次序是协议的一部分。
use super::MilestoneStatus;
use anchor_lang::prelude::*;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, InitSpace)]
pub struct Milestone {
    /// 锁定受益人；可由别人代发领取交易，但款只能付给此人。
    pub beneficiary: Pubkey,
    /// 此项报价上限，单位为 Token 最小整数单位。
    pub maximum_amount: u64,
    /// 验收或仲裁后实际应付金额，不得超过报价上限。
    pub award_amount: u64,
    /// 该受益人是否确认接单；所有项确认后才可锁计划。
    pub accepted: bool,
    /// 里程碑业务状态，控制提交、返工、批准和重复领取。
    pub status: MilestoneStatus,
    /// 交付文件摘要；正文由文件服务保存。
    pub artifact_hash: [u8; 32],
    /// 已使用的返工次数，最多三次。
    pub revision_count: u8,
}
