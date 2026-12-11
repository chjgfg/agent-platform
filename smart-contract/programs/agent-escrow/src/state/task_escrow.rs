//! TaskEscrow 的链上数据定义。字段和枚举次序是协议的一部分。
use super::{EscrowStatus, Milestone};
use anchor_lang::prelude::*;

#[account]
#[derive(InitSpace)]
pub struct TaskEscrow {
    /// 任务摘要，与发布者共同确定 escrow PDA。
    pub task_hash: [u8; 32],
    /// 已签署条款的摘要；详细文字留在链下供审计。
    pub terms_hash: [u8; 32],
    /// 付款与退款的固定发布者，普通退款只能回到此人。
    pub publisher: Pubkey,
    /// 固定验收者，有权批准或要求返工。
    pub reviewer: Pubkey,
    /// 固定仲裁者，有权在冻结期逐项裁定金额。
    pub arbitrator: Pubkey,
    /// 任务锁定的传统 SPL Mint，所有出入款都校验此资产。
    pub mint: Pubkey,
    /// 条款规则版本；创建时须等于当前支持版本。
    pub rule_version: u16,
    /// 全部里程碑报价之和，一次性足额资助。
    pub total: u64,
    /// 实际已从金库领取的累计金额，不是批准金额。
    pub claimed: u64,
    /// 实际已退给发布者的累计金额。
    pub refunded: u64,
    /// 交付截止时间；接单、资助及锁计划须更早完成。
    pub deadline: i64,
    /// 验收截止时间；普通超时必须严格晚于此时间。
    pub review_deadline: i64,
    /// 争议窗口截止；无裁决时只能在此后实际领取或退款。
    pub dispute_deadline: i64,
    /// 仲裁截止时间；仲裁失联后可触发保留批准款的退出。
    pub arbitration_deadline: i64,
    /// 任务状态，与每项里程碑状态共同限制操作。
    pub status: EscrowStatus,
    /// 本任务唯一一次争议证据摘要，全零表示未发起。
    pub dispute_hash: [u8; 32],
    /// 裁决摘要；非零表示已裁决，可以提前领取裁定权益。
    pub resolution_hash: [u8; 32],
    #[max_len(8)]
    /// 最多八项的固定资金安排，次序也是领取指令的索引。
    pub milestones: Vec<Milestone>,
    /// escrow PDA 的 bump，作为金库出款签名种子。
    pub bump: u8,
}
