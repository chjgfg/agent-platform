//! 恢复新任务。
//! 只有管理员能恢复创建；不会重置既有任务的状态、期限或金额。
use crate::contexts::Admin;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Admin>) -> Result<()> {
    // 恢复开关只影响后续创建；不会重算已有条款、余额或截止时间。
    ctx.accounts.config.paused = false;
    Ok(())
}
