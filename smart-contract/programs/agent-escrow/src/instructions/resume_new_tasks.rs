//! 恢复新任务。
//! 只有管理员能恢复创建；不会重置既有任务的状态、期限或金额。
use crate::contexts::Admin;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Admin>) -> Result<()> {
    ctx.accounts.config.paused = false;
    Ok(())
}
