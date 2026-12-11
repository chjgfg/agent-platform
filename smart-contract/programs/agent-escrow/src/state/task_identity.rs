//! TaskIdentity 的链上数据定义。字段和枚举次序是协议的一部分。
use anchor_lang::prelude::*;

/// escrow 关闭后仍保留这个任务身份，防止同一发布者重建相同任务 PDA 来重放付款。
#[account]
#[derive(InitSpace)]
pub struct TaskIdentity {
    /// 锁定原发布者，与任务摘要共同组成永久身份种子。
    pub publisher: Pubkey,
    /// 任务唯一摘要；关闭托管账户后仍保存，阻止重建付款。
    pub task_hash: [u8; 32],
    /// 首次创建任务时的链上秒级时间。
    pub created_at: i64,
    /// 永久身份 PDA 的 bump；该账户不随任务关闭。
    pub bump: u8,
}
