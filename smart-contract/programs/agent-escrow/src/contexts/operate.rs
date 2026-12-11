//! Operate 指令账户约束：签名、PDA、所有权和资产在业务执行前由 Anchor 校验。
use crate::state::TaskEscrow;
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct Operate<'info> {
    /// 提交本次交易的签名者；具体角色由对应业务方法检查。
    pub actor: Signer<'info>,
    /// 当前任务 PDA；种子绑定发布者和任务摘要，拒绝替换别的任务。
    #[account(mut,seeds=[b"escrow",escrow.publisher.as_ref(),escrow.task_hash.as_ref()],bump=escrow.bump)]
    pub escrow: Account<'info, TaskEscrow>,
}
