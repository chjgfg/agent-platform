//! 发起争议。
//! 任务参与方在争议期内冻结未结权益；每任务仅一次仲裁，防止无限冻结。
use crate::contexts::Operate;
use crate::events::changed;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>, evidence_hash: [u8; 32]) -> Result<()> {
    // 争议只冻结尚未结清的权益；状态机限制发起者、期限及每任务一次的仲裁机会。
    ctx.accounts.escrow.open_dispute(
        ctx.accounts.actor.key(),
        evidence_hash,
        Clock::get()?.unix_timestamp,
    )?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
