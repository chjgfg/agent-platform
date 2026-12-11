//! 提议程序升级。
//! 管理员锁定 Buffer 公钥、字节摘要及提议时间；新的提议重新计算等待期。
use crate::contexts::ProposeUpgrade;
use crate::{events::UpgradeProposed, upgrade_buffer::buffer_hash};
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<ProposeUpgrade>) -> Result<()> {
    let hash = buffer_hash(
        &ctx.accounts.buffer.to_account_info(),
        ctx.accounts.config.key(),
    )?;
    let config = &mut ctx.accounts.config;
    config.pending_upgrade_hash = hash;
    config.pending_buffer = ctx.accounts.buffer.key();
    config.upgrade_proposed_at = Clock::get()?.unix_timestamp;
    emit!(UpgradeProposed {
        buffer: config.pending_buffer,
        binary_hash: hash,
        proposed_at: config.upgrade_proposed_at
    });
    Ok(())
}
