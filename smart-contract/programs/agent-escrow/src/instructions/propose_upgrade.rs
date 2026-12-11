//! 提议程序升级。
//! 管理员锁定 Buffer 公钥、字节摘要及提议时间；新的提议重新计算等待期。
use crate::contexts::ProposeUpgrade;
use crate::{events::UpgradeProposed, upgrade_buffer::buffer_hash};
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<ProposeUpgrade>) -> Result<()> {
    // 先确认 Buffer 已归配置 PDA，并锁定程序字节摘要，不能只登记一个可被换内容的地址。
    let hash = buffer_hash(
        &ctx.accounts.buffer.to_account_info(),
        ctx.accounts.config.key(),
    )?;
    let config = &mut ctx.accounts.config;
    config.pending_upgrade_hash = hash;
    config.pending_buffer = ctx.accounts.buffer.key();
    // 每次新提议重新记链上时间，不能沿用旧提议的等待期。
    config.upgrade_proposed_at = Clock::get()?.unix_timestamp;
    emit!(UpgradeProposed {
        buffer: config.pending_buffer,
        binary_hash: hash,
        proposed_at: config.upgrade_proposed_at
    });
    Ok(())
}
