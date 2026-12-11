//! 移交升级缓冲区。
//! 管理员必须拥有 Loader Buffer；移交后由配置 PDA 控制，避免提议后被钱包改写。
use crate::contexts::AuthorizeUpgradeBuffer;
use crate::{events::UpgradeBufferAuthorized, upgrade_buffer::validate_buffer_authority};
use anchor_lang::prelude::*;
use anchor_lang::solana_program::{bpf_loader_upgradeable, program::invoke};

pub fn handle(ctx: Context<AuthorizeUpgradeBuffer>) -> Result<()> {
    // 发布者必须先持有缓冲区权限；转交给 PDA 后再由程序锁定内容摘要。
    validate_buffer_authority(
        &ctx.accounts.buffer.to_account_info(),
        ctx.accounts.administrator.key(),
    )?;
    // 把 Buffer 写权限交给配置 PDA，后续管理员钱包不能直接改写已提议的程序字节。
    let instruction = bpf_loader_upgradeable::set_buffer_authority(
        &ctx.accounts.buffer.key(),
        &ctx.accounts.administrator.key(),
        &ctx.accounts.config.key(),
    );
    invoke(
        &instruction,
        &[
            ctx.accounts.buffer.to_account_info(),
            ctx.accounts.administrator.to_account_info(),
            ctx.accounts.config.to_account_info(),
            ctx.accounts.loader.to_account_info(),
        ],
    )?;
    // 只有权限移交成功才发事件；事件不替代 Loader 账户本身的权限检查。
    emit!(UpgradeBufferAuthorized {
        buffer: ctx.accounts.buffer.key(),
        authorized_at: Clock::get()?.unix_timestamp
    });
    Ok(())
}
