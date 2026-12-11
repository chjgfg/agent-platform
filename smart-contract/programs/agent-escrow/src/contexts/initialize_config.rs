//! InitializeConfig 指令账户约束：签名、PDA、所有权和资产在业务执行前由 Anchor 校验。
use crate::state::{EscrowError, GlobalConfig};
use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;
use anchor_spl::token::Mint;

#[derive(Accounts)]
pub struct InitializeConfig<'info> {
    /// 首次初始化的程序升级权限持有者，同时支付配置账户租金。
    #[account(mut)]
    pub authority: Signer<'info>,
    /// 唯一全局配置 PDA；读取锁定资产、暂停开关或升级权限。
    #[account(init,payer=authority,space=8+GlobalConfig::INIT_SPACE,seeds=[b"config"],bump)]
    pub config: Account<'info, GlobalConfig>,
    /// 当前托管资产；Anchor 的地址和 token::mint 约束拒绝错误 Mint。
    pub mint: Account<'info, Mint>,
    /// CHECK: 固定当前程序 ID 且必须 executable；升级权另由 ProgramData 校验。
    #[account(address=crate::ID, executable)]
    pub program: UncheckedAccount<'info>,
    #[account(mut,seeds=[program.key().as_ref()],bump,seeds::program=bpf_loader_upgradeable::ID, constraint=program_data.upgrade_authority_address==Some(authority.key()) @ EscrowError::Unauthorized)]
    /// Anchor 解析 Loader ProgramData，并校验 PDA 与当前升级权限，防止替换别的程序。
    pub program_data: Account<'info, ProgramData>,
    /// CHECK: 仅调用固定的可升级 BPF Loader。
    #[account(address=bpf_loader_upgradeable::ID,executable)]
    pub loader: UncheckedAccount<'info>,
    /// 固定 System Program，用于支付租金和创建链上账户。
    pub system_program: Program<'info, System>,
}
