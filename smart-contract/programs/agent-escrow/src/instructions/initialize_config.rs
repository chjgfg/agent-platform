//! 初始化全局配置。
//! 只有当前程序升级权限持有者能初始化；锁定无冻结权限的 Mint，并把升级权交给配置 PDA。
use crate::contexts::InitializeConfig;
use crate::state::EscrowError;
use anchor_lang::prelude::*;
use anchor_lang::solana_program::{bpf_loader_upgradeable, program::invoke};

pub fn handle(ctx: Context<InitializeConfig>, upgrade_delay_seconds: i64) -> Result<()> {
    // 升级延迟最少一天，避免管理员提交后立即换程序，参与者来不及处理既有任务。
    require!(upgrade_delay_seconds >= 86400, EscrowError::UpgradeDelay);
    require!(
        ctx.accounts.mint.freeze_authority.is_none(),
        EscrowError::InvalidAsset
    );
    // 初始化一次锁定管理员和资产；升级提议字段清空，不能带入一份未经等待的旧提议。
    let config = &mut ctx.accounts.config;
    config.administrator = ctx.accounts.authority.key();
    config.allowed_mint = ctx.accounts.mint.key();
    config.paused = false;
    config.upgrade_delay_seconds = upgrade_delay_seconds;
    config.pending_upgrade_hash = [0; 32];
    config.pending_buffer = Pubkey::default();
    config.upgrade_proposed_at = 0;
    config.bump = ctx.bumps.config;
    // 初始化时把程序升级权交给配置 PDA，后续只能走延迟提议流程。
    let instruction = bpf_loader_upgradeable::set_upgrade_authority(
        &ctx.accounts.program.key(),
        &ctx.accounts.authority.key(),
        Some(&config.key()),
    );
    // 权限转交和配置写入属于同一交易；Loader 调用失败时配置也不会部分生效。
    invoke(
        &instruction,
        &[
            ctx.accounts.program_data.to_account_info(),
            ctx.accounts.authority.to_account_info(),
            config.to_account_info(),
            ctx.accounts.loader.to_account_info(),
        ],
    )?;
    Ok(())
}
