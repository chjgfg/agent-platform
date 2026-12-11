//! 接受任务。
//! 只有条款中列出的受益人能接单；全部受益人确认后任务才进入 Accepted。
use crate::contexts::Operate;
use crate::events::changed;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>) -> Result<()> {
    // 把签名者和链上时间交给状态机，检查其确为受益人且仍在接单期限内。
    ctx.accounts
        .escrow
        .accept(ctx.accounts.actor.key(), Clock::get()?.unix_timestamp)?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
