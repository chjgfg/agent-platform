//! GlobalConfig 的链上数据定义。字段和枚举次序是协议的一部分。
use anchor_lang::prelude::*;

#[account]
#[derive(InitSpace)]
pub struct GlobalConfig {
    /// 管理新任务暂停与升级提议的固定管理员；没有提取任务资金的权限。
    pub administrator: Pubkey,
    /// 全平台允许托管的传统 SPL Token Mint。
    pub allowed_mint: Pubkey,
    /// 只控制新任务创建，不能阻止既有权益退出。
    pub paused: bool,
    /// 升级提议最少等待秒数，初始化要求至少一天。
    pub upgrade_delay_seconds: i64,
    /// 待升级 Buffer 字节摘要；全零表示尚无提议。
    pub pending_upgrade_hash: [u8; 32],
    /// 待升级 Buffer 公钥，执行时必须与提议一致。
    pub pending_buffer: Pubkey,
    /// 提议的链上时间，执行延迟从此刻计算。
    pub upgrade_proposed_at: i64,
    /// GlobalConfig PDA 的 bump，供签名种子复用。
    pub bump: u8,
}
