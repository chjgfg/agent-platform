//! 资助任务。
//! 发布者一次转入完整托管金额；只允许 Created 状态，SPL CPI 失败会回滚整笔交易。
use crate::contexts::FundTask;
use crate::events::changed;
use crate::state::{EscrowError, EscrowStatus};
use anchor_lang::prelude::*;
use anchor_spl::token::{self, TransferChecked};

pub fn handle(ctx: Context<FundTask>) -> Result<()> {
    let escrow = &mut ctx.accounts.escrow;
    // 只接受首次足额资助，重复资助不能使同一任务再次进入付款流程。
    require!(
        escrow.status == EscrowStatus::Created,
        EscrowError::InvalidState
    );
    // 截止时刻本身不再允许资助；使用链上时钟，不能由客户端提供时间。
    require!(
        Clock::get()?.unix_timestamp < escrow.deadline,
        EscrowError::Deadline
    );
    require_keys_eq!(
        escrow.publisher,
        ctx.accounts.publisher.key(),
        EscrowError::Unauthorized
    );
    // 直接采用条款中的总报价；不接受调用者另传金额，杜绝少资助后启动任务。
    token::transfer_checked(
        CpiContext::new(
            ctx.accounts.token_program.to_account_info(),
            TransferChecked {
                from: ctx.accounts.source.to_account_info(),
                mint: ctx.accounts.mint.to_account_info(),
                to: ctx.accounts.vault.to_account_info(),
                authority: ctx.accounts.publisher.to_account_info(),
            },
        ),
        escrow.total,
        ctx.accounts.mint.decimals,
    )?;
    // 只有 Token CPI 成功才标记已资助，失败由 Solana 原子交易整体回滚。
    escrow.status = EscrowStatus::Funded;
    changed(escrow, ctx.accounts.publisher.key(), escrow.total);
    Ok(())
}
