//! 执行延迟升级。
//! 任何人可提交满足延迟的提议；程序身份、升级权、Buffer 内容和租金接收人均被锁定。
use crate::contexts::ExecuteUpgrade;
use crate::state::EscrowError;
use crate::upgrade_buffer::buffer_hash;
use anchor_lang::prelude::*;
use anchor_lang::solana_program::{bpf_loader_upgradeable, program::invoke_signed};

pub fn handle(ctx: Context<ExecuteUpgrade>) -> Result<()> {
    let config = &ctx.accounts.config;
    require!(
        config.pending_buffer != Pubkey::default()
            && config.pending_buffer == ctx.accounts.buffer.key(),
        EscrowError::InvalidTerms
    );
    // 等待期按提议时间加固定延迟计算，溢出直接拒绝，不允许绕过时间门。
    let execute_after = config
        .upgrade_proposed_at
        .checked_add(config.upgrade_delay_seconds)
        .ok_or(EscrowError::Overflow)?;
    require!(
        Clock::get()?.unix_timestamp >= execute_after,
        EscrowError::UpgradeDelay
    );
    // 执行时再次核对 Buffer 内容与权限，防止提议和执行之间换包。
    require!(
        buffer_hash(&ctx.accounts.buffer.to_account_info(), config.key())?
            == config.pending_upgrade_hash,
        EscrowError::InvalidTerms
    );
    let instruction = bpf_loader_upgradeable::upgrade(
        &ctx.accounts.program.key(),
        &ctx.accounts.buffer.key(),
        &config.key(),
        &ctx.accounts.spill.key(),
    );
    let bump = [config.bump];
    let seeds: &[&[u8]] = &[b"config", &bump];
    // 升级权由配置 PDA 持有，只有通过前述检查后才用 PDA 种子向 Loader 签名。
    invoke_signed(
        &instruction,
        &[
            ctx.accounts.program_data.to_account_info(),
            ctx.accounts.program.to_account_info(),
            ctx.accounts.buffer.to_account_info(),
            ctx.accounts.spill.to_account_info(),
            ctx.accounts.rent.to_account_info(),
            ctx.accounts.clock.to_account_info(),
            config.to_account_info(),
            ctx.accounts.loader.to_account_info(),
        ],
        &[seeds],
    )?;
    // 升级成功后清空提议，防止重复执行同一份已消费的升级计划。
    let config = &mut ctx.accounts.config;
    config.pending_buffer = Pubkey::default();
    config.pending_upgrade_hash = [0; 32];
    config.upgrade_proposed_at = 0;
    Ok(())
}
