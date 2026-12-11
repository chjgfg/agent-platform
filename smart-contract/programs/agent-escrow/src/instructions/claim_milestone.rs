//! 领取里程碑款。
//! 可代为提交交易，但收款 Token 账户必须属于锁定受益人；冻结和重复领取均拒绝。
use crate::contexts::Payout;
use crate::events::changed;
use crate::state::EscrowError;
use crate::token_transfer::payout_tokens;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Payout>, index: u8) -> Result<()> {
    let (beneficiary, amount) = ctx
        .accounts
        .escrow
        .claim(index, Clock::get()?.unix_timestamp)?;
    // 允许别人代发交易，但收款 Token 账户的 owner 必须是该项受益人，防止代领变成盗领。
    require_keys_eq!(
        ctx.accounts.destination.owner,
        beneficiary,
        EscrowError::Unauthorized
    );
    // 状态方法先记领取再转账；若转账失败，链上交易同时回滚前面的领取记录。
    payout_tokens(&ctx, amount)?;
    changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), amount);
    Ok(())
}
