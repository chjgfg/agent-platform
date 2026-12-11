//! MilestoneStatus 的链上数据定义。字段和枚举次序是协议的一部分。
use anchor_lang::prelude::*;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum MilestoneStatus {
    /// 该项尚未提交。
    Pending,
    /// 该项已提交交付摘要，等待验收。
    Submitted,
    /// 验收者要求返工，允许重新提交。
    RevisionRequested,
    /// 该项已批准，仍须满足领取时间与任务状态。
    Approved,
    /// 该项已实际领取，禁止再次支出。
    Claimed,
    /// 该项不再保留应付权益；实际退款由任务级金额控制。
    Refunded,
}
