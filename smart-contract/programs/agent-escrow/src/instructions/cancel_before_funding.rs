//! 取消未资助任务。
//! 仅发布者能取消 Created 任务；已资助任务必须走超时或争议退款。
use crate::contexts::Operate;
use crate::events::changed;
use crate::state::{EscrowError, EscrowStatus};
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>) -> Result<()> {
    let escrow = &mut ctx.accounts.escrow;
    require_keys_eq!(
        escrow.publisher,
        ctx.accounts.actor.key(),
        EscrowError::Unauthorized
    );
    // 只取消尚未资助的任务；这里不转账，资助后的余额必须走已约定的退出规则。
    require!(
        escrow.status == EscrowStatus::Created,
        EscrowError::InvalidState
    );
    escrow.status = EscrowStatus::Cancelled;
    changed(escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
