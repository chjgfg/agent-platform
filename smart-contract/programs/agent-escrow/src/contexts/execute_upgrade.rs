//! ExecuteUpgrade 指令账户约束：签名、PDA、所有权和资产在业务执行前由 Anchor 校验。
use crate::state::{EscrowError, GlobalConfig};
use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;

#[derive(Accounts)]
pub struct ExecuteUpgrade<'info> {
    /// 唯一全局配置 PDA；读取锁定资产、暂停开关或升级权限。
    #[account(mut,seeds=[b"config"],bump=config.bump)]
    pub config: Account<'info, GlobalConfig>,
    /// CHECK: 仅升级当前 executable 程序，ProgramData PDA 及升级权另行约束。
    #[account(mut,address=crate::ID, executable)]
    pub program: UncheckedAccount<'info>,
    #[account(mut,seeds=[program.key().as_ref()],bump,seeds::program=bpf_loader_upgradeable::ID, constraint=program_data.upgrade_authority_address==Some(config.key()) @ EscrowError::Unauthorized)]
    /// Anchor 解析 Loader ProgramData，并校验 PDA 与当前升级权限，防止替换别的程序。
    pub program_data: Account<'info, ProgramData>,
    /// CHECK: 与锁定提议一致，并由 buffer_hash 验证内容和权限。
    #[account(mut)]
    pub buffer: UncheckedAccount<'info>,
    /// CHECK: 只允许把关闭 buffer 的租金返回锁定的管理员。
    #[account(mut,address=config.administrator)]
    pub spill: UncheckedAccount<'info>,
    /// CHECK: 只调用系统的可升级 BPF Loader。
    #[account(address=bpf_loader_upgradeable::ID,executable)]
    pub loader: UncheckedAccount<'info>,
    /// 系统租金参数，供升级 Loader 校验。
    pub rent: Sysvar<'info, Rent>,
    /// 链上时钟；等待期不能由调用者提供本地时间绕过。
    pub clock: Sysvar<'info, Clock>,
}
