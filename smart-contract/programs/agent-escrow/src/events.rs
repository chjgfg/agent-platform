//! 事件是链下投影线索；资金真相仍须核对 finalized 交易与账户。
use crate::state::{EscrowStatus, TaskEscrow};
use anchor_lang::prelude::*;

/// 记录本次操作者和累计支出；amount 表示本指令转账额，普通状态变更为零。
pub(crate) fn changed(escrow: &TaskEscrow, actor: Pubkey, amount: u64) {
    // 发出当前状态和累计支出供链下追踪；观察到日志后仍须核对交易确认和账户数据。
    emit!(EscrowChanged {
        task_hash: escrow.task_hash,
        rule_version: escrow.rule_version,
        status: escrow.status,
        amount,
        mint: escrow.mint,
        actor,
        claimed: escrow.claimed,
        refunded: escrow.refunded
    });
}

#[event]
pub struct EscrowChanged {
    pub task_hash: [u8; 32],
    pub rule_version: u16,
    pub status: EscrowStatus,
    pub amount: u64,
    pub mint: Pubkey,
    pub actor: Pubkey,
    pub claimed: u64,
    pub refunded: u64,
}
#[event]
pub struct UpgradeProposed {
    pub buffer: Pubkey,
    pub binary_hash: [u8; 32],
    pub proposed_at: i64,
}
#[event]
pub struct UpgradeBufferAuthorized {
    pub buffer: Pubkey,
    pub authorized_at: i64,
}
