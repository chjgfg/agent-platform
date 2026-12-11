//! 创建任务。
//! 发布者锁定角色、金额和期限；同时创建永久任务身份，关闭后也不能重复创建。
use crate::contexts::CreateTask;
use crate::events::changed;
use crate::state::{CreateTaskArgs, EscrowError, TaskEscrow};
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<CreateTask>, args: CreateTaskArgs) -> Result<()> {
    // 暂停开关只拦创建入口；已有任务的退出不经过这个检查。
    require!(!ctx.accounts.config.paused, EscrowError::Paused);
    require_keys_eq!(
        ctx.accounts.mint.key(),
        ctx.accounts.config.allowed_mint,
        EscrowError::InvalidAsset
    );
    let now = Clock::get()?.unix_timestamp;
    let escrow = TaskEscrow::create(
        args,
        ctx.accounts.publisher.key(),
        ctx.accounts.mint.key(),
        ctx.bumps.escrow,
        now,
    )?;
    // 永久身份与托管状态同笔创建；日后关闭托管账户也保留任务曾经存在的证据。
    ctx.accounts.identity.publisher = escrow.publisher;
    ctx.accounts.identity.task_hash = escrow.task_hash;
    ctx.accounts.identity.created_at = now;
    ctx.accounts.identity.bump = ctx.bumps.identity;
    ctx.accounts.escrow.set_inner(escrow);
    changed(&ctx.accounts.escrow, ctx.accounts.publisher.key(), 0);
    Ok(())
}
