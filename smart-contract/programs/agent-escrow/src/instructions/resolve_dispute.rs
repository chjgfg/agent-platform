//! 裁决争议。
//! 仅锁定仲裁者能裁决；逐项金额不得超过报价，已领取权益不得改写。
use crate::contexts::Operate;
use crate::events::changed;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>, awards: Vec<u64>, resolution_hash: [u8; 32]) -> Result<()> {
    // 完整裁决交给状态机逐项核对；这里不立即出款，受益人与发布者分别领取和退款。
    ctx.accounts.escrow.resolve(
        ctx.accounts.actor.key(),
        awards,
        resolution_hash,
        Clock::get()?.unix_timestamp,
    )?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
