//! 从任务金库付款的共用 SPL CPI。收款人已由领取或退款指令校验。
use crate::contexts::Payout;
use anchor_lang::prelude::*;
use anchor_spl::token::{self, TransferChecked};

// 只有 escrow 的 PDA 种子可授权出款；CPI 失败会连同前面的状态变更一起回滚。
pub(crate) fn payout_tokens(ctx: &Context<Payout>, amount: u64) -> Result<()> {
    let escrow = &ctx.accounts.escrow;
    let publisher = escrow.publisher;
    let task_hash = escrow.task_hash;
    let bump = [escrow.bump];
    // 金库 authority 是任务 PDA，签名种子绑定发布者和任务摘要；不能用另一任务的权限出款。
    let seeds: &[&[u8]] = &[b"escrow", publisher.as_ref(), task_hash.as_ref(), &bump];
    // 同时带上 Mint 和小数位交给 SPL 检查；amount 始终是最小单位整数。
    token::transfer_checked(
        CpiContext::new_with_signer(
            ctx.accounts.token_program.to_account_info(),
            TransferChecked {
                from: ctx.accounts.vault.to_account_info(),
                mint: ctx.accounts.mint.to_account_info(),
                to: ctx.accounts.destination.to_account_info(),
                authority: escrow.to_account_info(),
            },
            &[seeds],
        ),
        amount,
        ctx.accounts.mint.decimals,
    )
}
