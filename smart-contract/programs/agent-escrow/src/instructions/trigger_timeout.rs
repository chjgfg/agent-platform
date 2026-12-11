//! 触发超时退出。
//! 任何签名者可在规定期限后推动退出；仅变更状态，批准款保留，实际退款另发指令。
use crate::contexts::Operate;
use crate::events::changed;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>) -> Result<()> {
    // 任何签名者可推动到期退出，但不能选择退款人或改掉已批准金额。
    ctx.accounts.escrow.timeout(Clock::get()?.unix_timestamp)?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
