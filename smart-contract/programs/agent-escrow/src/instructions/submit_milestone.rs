//! 提交里程碑。
//! 受益人在交付期限内提交非空摘要；合约不保存文件正文，也不判断交付质量。
use crate::contexts::Operate;
use crate::events::changed;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Operate>, index: u8, artifact_hash: [u8; 32]) -> Result<()> {
    // 提交的是交付摘要，正文留在文件服务；状态机校验受益人、期限及首次或返工状态。
    ctx.accounts.escrow.submit(
        index,
        ctx.accounts.actor.key(),
        artifact_hash,
        Clock::get()?.unix_timestamp,
    )?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
    Ok(())
}
