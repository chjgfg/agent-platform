//! ProposeUpgrade 指令账户约束：签名、PDA、所有权和资产在业务执行前由 Anchor 校验。
use crate::state::GlobalConfig;
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct ProposeUpgrade<'info> {
    /// 已登记管理员签名，不能仅凭任意钱包调用治理指令。
    pub administrator: Signer<'info>,
    /// 唯一全局配置 PDA；读取锁定资产、暂停开关或升级权限。
    #[account(mut,seeds=[b"config"],bump=config.bump,has_one=administrator)]
    pub config: Account<'info, GlobalConfig>,
    /// CHECK: buffer_hash 校验 loader owner、Buffer 状态、公钥权限和二进制摘要。
    pub buffer: UncheckedAccount<'info>,
}
