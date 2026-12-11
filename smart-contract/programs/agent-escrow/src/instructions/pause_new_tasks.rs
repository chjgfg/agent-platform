//! 暂停新任务。
//! 只有管理员能暂停创建；既有任务的执行、领取和退出仍按原条款处理。
use crate::contexts::Admin;
use anchor_lang::prelude::*;

pub fn handle(ctx: Context<Admin>) -> Result<()> {
    // 管理员身份由 Admin 账户约束校验；这里只改创建开关，不冻结已有任务资金。
    ctx.accounts.config.paused = true;
    Ok(())
}
