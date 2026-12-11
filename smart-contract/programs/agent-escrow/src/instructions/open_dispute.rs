//! 发起争议。
//! 任务参与方在争议期内冻结未结权益；每任务仅一次仲裁，防止无限冻结。
use crate::contexts::Operate;
use crate::events::changed;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>, evidence_hash: [u8; 32]) -> Result<()> {
    ctx.accounts.escrow.open_dispute(
        ctx.accounts.actor.key(),
        evidence_hash,
        Clock::get()?.unix_timestamp,
    )?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
