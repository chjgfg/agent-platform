//! AuthorizeUpgradeBuffer 指令账户约束：签名、PDA、所有权和资产在业务执行前由 Anchor 校验。
use crate::state::GlobalConfig;
use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;

#[derive(Accounts)]
pub struct AuthorizeUpgradeBuffer<'info> {
    /// 已登记管理员签名，不能仅凭任意钱包调用治理指令。
    pub administrator: Signer<'info>,
    /// 唯一全局配置 PDA；读取锁定资产、暂停开关或升级权限。
    #[account(seeds=[b"config"],bump=config.bump,has_one=administrator)]
    pub config: Account<'info, GlobalConfig>,
    /// CHECK: 仅接受 loader-owned Buffer，并在 CPI 前核对当前管理员权限。
    #[account(mut)]
    pub buffer: UncheckedAccount<'info>,
    /// CHECK: 仅调用固定的可升级 BPF Loader。
    #[account(address=bpf_loader_upgradeable::ID,executable)]
    pub loader: UncheckedAccount<'info>,
}
