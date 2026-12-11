//! 验收里程碑。
//! 只有锁定的验收者能批准已提交成果；批准登记应付权益，尚不直接转账。
use crate::contexts::Operate;
use crate::events::changed;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>, index: u8) -> Result<()> {
    // 这里只登记验收应付权益；实际领取还要经过争议时间门和专门出款指令。
    ctx.accounts.escrow.approve(
        index,
        ctx.accounts.actor.key(),
        Clock::get()?.unix_timestamp,
    )?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
