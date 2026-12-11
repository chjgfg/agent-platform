//! 申请退款。
//! 只有发布者能退回未分配余额；先扣除已领、已退及仍需保留的批准权益。
use crate::contexts::Payout;
use crate::events::changed;
use crate::state::EscrowError;
use crate::token_transfer::payout_tokens;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Payout>) -> Result<()> {
    let amount = ctx
        .accounts
        .escrow
        .refund(ctx.accounts.actor.key(), Clock::get()?.unix_timestamp)?;
    require_keys_eq!(
        ctx.accounts.destination.owner,
        ctx.accounts.escrow.publisher,
        EscrowError::Unauthorized
    );
    payout_tokens(&ctx, amount)?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), amount);
    Ok(())
}
