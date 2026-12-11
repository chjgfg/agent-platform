//! EscrowStatus 的链上数据定义。字段和枚举次序是协议的一部分。
use anchor_lang::prelude::*;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum EscrowStatus {
    /// 任务已创建但尚未资助。
    Created,
    /// 已足额资助，等待受益人接单。
    Funded,
    /// 所有受益人均已接单，等待发布者锁计划。
    Accepted,
    /// 计划已锁定，允许交付或返工。
    Executing,
    /// 已有交付，等待逐项验收。
    Submitted,
    /// 已有实际领取，但资金尚未全部结清。
    PartiallyReleased,
    /// 争议冻结，不能普通领取或退款。
    Frozen,
    /// 允许按规则退出，仍须保留已批准未领金额。
    Refundable,
    /// 资金全部结清且存在实际领取。
    Settled,
    /// 资金全部退回，没有实际领取。
    Refunded,
    /// 未资助任务被发布者取消。
    Cancelled,
}
