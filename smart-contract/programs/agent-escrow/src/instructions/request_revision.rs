//! 要求返工。
//! 验收者在交付截止前退回成果；每项最多返工三次。
use crate::contexts::Operate;
use crate::events::changed;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>, index: u8) -> Result<()> {
    ctx.accounts.escrow.revision(
        index,
        ctx.accounts.actor.key(),
        Clock::get()?.unix_timestamp,
    )?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
