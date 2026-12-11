//! MilestoneInput 的链上数据定义。字段和枚举次序是协议的一部分。
use anchor_lang::prelude::*;

#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct MilestoneInput {
    /// 创建时确定的收款受益人，不接受默认公钥。
    pub beneficiary: Pubkey,
    /// 创建时锁定的报价，必须为正的 u64 最小单位金额。
    pub amount: u64,
}
