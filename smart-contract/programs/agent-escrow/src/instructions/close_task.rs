//! 关闭任务账户。
//! 发布者在全部权益结清或未资助取消后关闭账户；多余赠送代币和租金退回发布者。
use crate::contexts::CloseTask;
use crate::state::{EscrowError, EscrowStatus};
use anchor_lang::prelude::*;
use anchor_spl::token::{self, CloseAccount, TransferChecked};
use std::matches;

pub fn handle(ctx: Context<CloseTask>) -> Result<()> {
    let escrow = &ctx.accounts.escrow;
    // 只有取消或全部结清才能关账户；存在待领权益的任务不能提前回收租金。
    require!(
        matches!(
            escrow.status,
            EscrowStatus::Cancelled | EscrowStatus::Settled | EscrowStatus::Refunded
        ),
        EscrowError::InvalidState
    );
    // 外部账户可能向 vault 赠送多余代币，只允许把超出任务权益的剩余量退给发布者。
    if ctx.accounts.vault.amount > 0 {
        let publisher = escrow.publisher;
        let task_hash = escrow.task_hash;
        let bump = [escrow.bump];
        let seeds: &[&[u8]] = &[b"escrow", publisher.as_ref(), task_hash.as_ref(), &bump];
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
            ctx.accounts.vault.amount,
            ctx.accounts.mint.decimals,
        )?;
    }
    let publisher = escrow.publisher;
    let task_hash = escrow.task_hash;
    let bump = [escrow.bump];
    let seeds: &[&[u8]] = &[b"escrow", publisher.as_ref(), task_hash.as_ref(), &bump];
    // 金库代币清空后才关闭 Token 账户，租金回原发布者；永久任务身份继续保留。
    token::close_account(CpiContext::new_with_signer(
        ctx.accounts.token_program.to_account_info(),
        CloseAccount {
            account: ctx.accounts.vault.to_account_info(),
            destination: ctx.accounts.publisher.to_account_info(),
            authority: escrow.to_account_info(),
        },
        &[seeds],
    ))?;
    // TaskIdentity 不关闭，同一任务无法重建；任务详情与租金账户由 Anchor 在此指令末尾关闭。
    Ok(())
}
