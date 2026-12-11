//! CloseTask 指令账户约束：签名、PDA、所有权和资产在业务执行前由 Anchor 校验。
use crate::state::TaskEscrow;
use anchor_lang::prelude::*;
use anchor_spl::token::{Mint, Token, TokenAccount};

#[derive(Accounts)]
pub struct CloseTask<'info> {
    /// 发布者签名；PDA、has_one 和 Token authority 继续约束为条款锁定地址。
    #[account(mut)]
    pub publisher: Signer<'info>,
    /// 当前任务 PDA；种子绑定发布者和任务摘要，拒绝替换别的任务。
    #[account(mut,close=publisher,seeds=[b"escrow",escrow.publisher.as_ref(),escrow.task_hash.as_ref()],bump=escrow.bump,has_one=publisher,has_one=mint)]
    pub escrow: Account<'info, TaskEscrow>,
    /// 当前托管资产；Anchor 的地址和 token::mint 约束拒绝错误 Mint。
    pub mint: Account<'info, Mint>,
    /// 任务专用 Token 金库 PDA；资产和转账授权者都被约束。
    #[account(mut,seeds=[b"vault",escrow.key().as_ref()],bump,token::mint=mint,token::authority=escrow)]
    pub vault: Account<'info, TokenAccount>,
    /// 收款 Token 账户先校验资产；实际受益人或发布者在指令中校验。
    #[account(mut,token::mint=mint,token::authority=publisher)]
    pub destination: Account<'info, TokenAccount>,
    /// 固定传统 SPL Token 程序，拒绝替换为任意可执行程序。
    pub token_program: Program<'info, Token>,
}
