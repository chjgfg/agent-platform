//! CreateTask 指令账户约束：签名、PDA、所有权和资产在业务执行前由 Anchor 校验。
use crate::state::{CreateTaskArgs, GlobalConfig, TaskEscrow, TaskIdentity};
use anchor_lang::prelude::*;
use anchor_spl::token::{Mint, Token, TokenAccount};

#[derive(Accounts)]
#[instruction(args:CreateTaskArgs)]
pub struct CreateTask<'info> {
    /// 发布者签名；PDA、has_one 和 Token authority 继续约束为条款锁定地址。
    #[account(mut)]
    pub publisher: Signer<'info>,
    /// 唯一全局配置 PDA；读取锁定资产、暂停开关或升级权限。
    #[account(seeds=[b"config"],bump=config.bump)]
    pub config: Account<'info, GlobalConfig>,
    /// 当前任务 PDA；种子绑定发布者和任务摘要，拒绝替换别的任务。
    #[account(init,payer=publisher,space=8+TaskEscrow::INIT_SPACE,seeds=[b"escrow",publisher.key().as_ref(),args.task_hash.as_ref()],bump)]
    pub escrow: Account<'info, TaskEscrow>,
    /// 永久任务身份 PDA；只初始化一次，任务关闭时不删除。
    #[account(init,payer=publisher,space=8+TaskIdentity::INIT_SPACE,seeds=[b"identity",publisher.key().as_ref(),args.task_hash.as_ref()],bump)]
    pub identity: Account<'info, TaskIdentity>,
    /// 当前托管资产；Anchor 的地址和 token::mint 约束拒绝错误 Mint。
    #[account(address=config.allowed_mint)]
    pub mint: Account<'info, Mint>,
    /// 任务专用 Token 金库 PDA；资产和转账授权者都被约束。
    #[account(init,payer=publisher,seeds=[b"vault",escrow.key().as_ref()],bump,token::mint=mint,token::authority=escrow)]
    pub vault: Account<'info, TokenAccount>,
    /// 固定传统 SPL Token 程序，拒绝替换为任意可执行程序。
    pub token_program: Program<'info, Token>,
    /// 固定 System Program，用于支付租金和创建链上账户。
    pub system_program: Program<'info, System>,
}
