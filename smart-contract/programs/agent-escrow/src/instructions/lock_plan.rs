//! 锁定执行计划。
//! 只有发布者可在截止前开启执行；前提是全部受益人已接单。
use crate::contexts::Operate;
use crate::events::changed;
use crate::state::{EscrowError, EscrowStatus};
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>) -> Result<()> {
    let escrow = &mut ctx.accounts.escrow;
    // 发布者才能开启执行，普通受益人签名不能替代该确认。
    require_keys_eq!(
        ctx.accounts.actor.key(),
        escrow.publisher,
        EscrowError::Unauthorized
    );
    require!(
        escrow.status == EscrowStatus::Accepted,
        EscrowError::InvalidState
    );
    require!(
        Clock::get()?.unix_timestamp < escrow.deadline,
        EscrowError::Deadline
    );
    // 受益人与报价在创建时即锁定，此指令只在全部接单后开启执行。
    escrow.status = EscrowStatus::Executing;
    changed(escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
