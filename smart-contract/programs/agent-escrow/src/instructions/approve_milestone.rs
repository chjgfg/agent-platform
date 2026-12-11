//! 验收里程碑。
//! 只有锁定的验收者能批准已提交成果；批准登记应付权益，尚不直接转账。
use crate::contexts::Operate;
use crate::events::changed;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>, index: u8) -> Result<()> {
    ctx.accounts.escrow.approve(
        index,
        ctx.accounts.actor.key(),
        Clock::get()?.unix_timestamp,
    )?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
