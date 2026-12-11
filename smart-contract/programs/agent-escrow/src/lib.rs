use anchor_lang::prelude::*;
use anchor_lang::solana_program::{
    bpf_loader_upgradeable::{self, UpgradeableLoaderState},
    program::{invoke, invoke_signed},
};
use anchor_spl::token::{self, CloseAccount, Mint, Token, TokenAccount, TransferChecked};
use std::matches;

pub mod state;
use state::*;

// 开发地址；首次实际部署前必须与部署密钥同步，当前没有执行部署。
declare_id!("9AvUNHjxscdkiKQ8tUn12QCMXtcnbR9BVGq3ULNzFMRi");

#[program]
pub mod agent_escrow {
    use super::*;

    pub fn initialize_config(
        ctx: Context<InitializeConfig>,
        upgrade_delay_seconds: i64,
    ) -> Result<()> {
        require!(upgrade_delay_seconds >= 86400, EscrowError::UpgradeDelay);
        require!(
            ctx.accounts.mint.freeze_authority.is_none(),
            EscrowError::InvalidAsset
        );
        let config = &mut ctx.accounts.config;
        config.administrator = ctx.accounts.authority.key();
        config.allowed_mint = ctx.accounts.mint.key();
        config.paused = false;
        config.upgrade_delay_seconds = upgrade_delay_seconds;
        config.pending_upgrade_hash = [0; 32];
        config.pending_buffer = Pubkey::default();
        config.upgrade_proposed_at = 0;
        config.bump = ctx.bumps.config;
        // 初始化时把程序升级权交给配置 PDA，后续只能走延迟提议流程。
        let instruction = bpf_loader_upgradeable::set_upgrade_authority(
            &ctx.accounts.program.key(),
            &ctx.accounts.authority.key(),
            Some(&config.key()),
        );
        invoke(
            &instruction,
            &[
                ctx.accounts.program_data.to_account_info(),
                ctx.accounts.authority.to_account_info(),
                config.to_account_info(),
                ctx.accounts.loader.to_account_info(),
            ],
        )?;
        Ok(())
    }

    pub fn create_task(ctx: Context<CreateTask>, args: CreateTaskArgs) -> Result<()> {
        require!(!ctx.accounts.config.paused, EscrowError::Paused);
        require_keys_eq!(
            ctx.accounts.mint.key(),
            ctx.accounts.config.allowed_mint,
            EscrowError::InvalidAsset
        );
        let now = Clock::get()?.unix_timestamp;
        let escrow = TaskEscrow::create(
            args,
            ctx.accounts.publisher.key(),
            ctx.accounts.mint.key(),
            ctx.bumps.escrow,
            now,
        )?;
        ctx.accounts.identity.publisher = escrow.publisher;
        ctx.accounts.identity.task_hash = escrow.task_hash;
        ctx.accounts.identity.created_at = now;
        ctx.accounts.identity.bump = ctx.bumps.identity;
        ctx.accounts.escrow.set_inner(escrow);
        changed(&ctx.accounts.escrow, ctx.accounts.publisher.key(), 0);
        Ok(())
    }

    pub fn fund_task(ctx: Context<FundTask>) -> Result<()> {
        let escrow = &mut ctx.accounts.escrow;
        require!(
            escrow.status == EscrowStatus::Created,
            EscrowError::InvalidState
        );
        require!(
            Clock::get()?.unix_timestamp < escrow.deadline,
            EscrowError::Deadline
        );
        require_keys_eq!(
            escrow.publisher,
            ctx.accounts.publisher.key(),
            EscrowError::Unauthorized
        );
        token::transfer_checked(
            CpiContext::new(
                ctx.accounts.token_program.to_account_info(),
                TransferChecked {
                    from: ctx.accounts.source.to_account_info(),
                    mint: ctx.accounts.mint.to_account_info(),
                    to: ctx.accounts.vault.to_account_info(),
                    authority: ctx.accounts.publisher.to_account_info(),
                },
            ),
            escrow.total,
            ctx.accounts.mint.decimals,
        )?;
        escrow.status = EscrowStatus::Funded;
        changed(escrow, ctx.accounts.publisher.key(), escrow.total);
        Ok(())
    }

    pub fn accept_task(ctx: Context<Operate>) -> Result<()> {
        ctx.accounts
            .escrow
            .accept(ctx.accounts.actor.key(), Clock::get()?.unix_timestamp)?;
        changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
        Ok(())
    }

    pub fn lock_plan(ctx: Context<Operate>) -> Result<()> {
        let escrow = &mut ctx.accounts.escrow;
        require_keys_eq!(
            ctx.accounts.actor.key(),
            escrow.publisher,
            EscrowError::Unauthorized
        );
        require!(
            escrow.status == EscrowStatus::Accepted,
            EscrowError::InvalidState
        );
        require!(
            Clock::get()?.unix_timestamp < escrow.deadline,
            EscrowError::Deadline
        );
        // 受益人与报价在创建时即锁定，此指令只在全部接单后开启执行。
        escrow.status = EscrowStatus::Executing;
        changed(escrow, ctx.accounts.actor.key(), 0);
        Ok(())
    }

    pub fn submit_milestone(
        ctx: Context<Operate>,
        index: u8,
        artifact_hash: [u8; 32],
    ) -> Result<()> {
        ctx.accounts.escrow.submit(
            index,
            ctx.accounts.actor.key(),
            artifact_hash,
            Clock::get()?.unix_timestamp,
        )?;
        changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
        Ok(())
    }

    pub fn approve_milestone(ctx: Context<Operate>, index: u8) -> Result<()> {
        ctx.accounts.escrow.approve(
            index,
            ctx.accounts.actor.key(),
            Clock::get()?.unix_timestamp,
        )?;
        changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
        Ok(())
    }

    pub fn request_revision(ctx: Context<Operate>, index: u8) -> Result<()> {
        ctx.accounts.escrow.revision(
            index,
            ctx.accounts.actor.key(),
            Clock::get()?.unix_timestamp,
        )?;
        changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
        Ok(())
    }

    pub fn open_dispute(ctx: Context<Operate>, evidence_hash: [u8; 32]) -> Result<()> {
        ctx.accounts.escrow.open_dispute(
            ctx.accounts.actor.key(),
            evidence_hash,
            Clock::get()?.unix_timestamp,
        )?;
        changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
        Ok(())
    }

    pub fn resolve_dispute(
        ctx: Context<Operate>,
        awards: Vec<u64>,
        resolution_hash: [u8; 32],
    ) -> Result<()> {
        ctx.accounts.escrow.resolve(
            ctx.accounts.actor.key(),
            awards,
            resolution_hash,
            Clock::get()?.unix_timestamp,
        )?;
        changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
        Ok(())
    }

    pub fn trigger_timeout(ctx: Context<Operate>) -> Result<()> {
        ctx.accounts.escrow.timeout(Clock::get()?.unix_timestamp)?;
        changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), 0);
        Ok(())
    }

    pub fn claim_milestone(ctx: Context<Payout>, index: u8) -> Result<()> {
        let (beneficiary, amount) = ctx
            .accounts
            .escrow
            .claim(index, Clock::get()?.unix_timestamp)?;
        require_keys_eq!(
            ctx.accounts.destination.owner,
            beneficiary,
            EscrowError::Unauthorized
        );
        payout_tokens(&ctx, amount)?;
        changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), amount);
        Ok(())
    }

    pub fn request_refund(ctx: Context<Payout>) -> Result<()> {
        let amount = ctx
            .accounts
            .escrow
            .refund(ctx.accounts.actor.key(), Clock::get()?.unix_timestamp)?;
        require_keys_eq!(
            ctx.accounts.destination.owner,
            ctx.accounts.escrow.publisher,
            EscrowError::Unauthorized
        );
        payout_tokens(&ctx, amount)?;
        changed(&ctx.accounts.escrow, ctx.accounts.actor.key(), amount);
        Ok(())
    }

    pub fn cancel_before_funding(ctx: Context<Operate>) -> Result<()> {
        let escrow = &mut ctx.accounts.escrow;
        require_keys_eq!(
            escrow.publisher,
            ctx.accounts.actor.key(),
            EscrowError::Unauthorized
        );
        require!(
            escrow.status == EscrowStatus::Created,
            EscrowError::InvalidState
        );
        escrow.status = EscrowStatus::Cancelled;
        changed(escrow, ctx.accounts.actor.key(), 0);
        Ok(())
    }

    pub fn close_task(ctx: Context<CloseTask>) -> Result<()> {
        let escrow = &ctx.accounts.escrow;
        require!(
            matches!(
                escrow.status,
                EscrowStatus::Cancelled | EscrowStatus::Settled | EscrowStatus::Refunded
            ),
            EscrowError::InvalidState
        );
        // 外部账户可能向 vault 赠送多余代币，只允许把超出任务权益的剩余量退给发布者。
        if ctx.accounts.vault.amount > 0 {
            let publisher = escrow.publisher;
            let task_hash = escrow.task_hash;
            let bump = [escrow.bump];
            let seeds: &[&[u8]] = &[b"escrow", publisher.as_ref(), task_hash.as_ref(), &bump];
            token::transfer_checked(
                CpiContext::new_with_signer(
                    ctx.accounts.token_program.to_account_info(),
                    TransferChecked {
                        from: ctx.accounts.vault.to_account_info(),
                        mint: ctx.accounts.mint.to_account_info(),
                        to: ctx.accounts.destination.to_account_info(),
                        authority: escrow.to_account_info(),
                    },
                    &[seeds],
                ),
                ctx.accounts.vault.amount,
                ctx.accounts.mint.decimals,
            )?;
        }
        let publisher = escrow.publisher;
        let task_hash = escrow.task_hash;
        let bump = [escrow.bump];
        let seeds: &[&[u8]] = &[b"escrow", publisher.as_ref(), task_hash.as_ref(), &bump];
        token::close_account(CpiContext::new_with_signer(
            ctx.accounts.token_program.to_account_info(),
            CloseAccount {
                account: ctx.accounts.vault.to_account_info(),
                destination: ctx.accounts.publisher.to_account_info(),
                authority: escrow.to_account_info(),
            },
            &[seeds],
        ))?;
        // TaskIdentity 不关闭，同一任务无法重建；任务详情与租金账户由 Anchor 在此指令末尾关闭。
        Ok(())
    }

    pub fn pause_new_tasks(ctx: Context<Admin>) -> Result<()> {
        ctx.accounts.config.paused = true;
        Ok(())
    }
    pub fn resume_new_tasks(ctx: Context<Admin>) -> Result<()> {
        ctx.accounts.config.paused = false;
        Ok(())
    }

    pub fn authorize_upgrade_buffer(ctx: Context<AuthorizeUpgradeBuffer>) -> Result<()> {
        // 发布者必须先持有缓冲区权限；转交给 PDA 后再由程序锁定内容摘要。
        validate_buffer_authority(
            &ctx.accounts.buffer.to_account_info(),
            ctx.accounts.administrator.key(),
        )?;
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
        emit!(UpgradeBufferAuthorized {
            buffer: ctx.accounts.buffer.key(),
            authorized_at: Clock::get()?.unix_timestamp
        });
        Ok(())
    }

    pub fn propose_upgrade(ctx: Context<ProposeUpgrade>) -> Result<()> {
        let hash = buffer_hash(
            &ctx.accounts.buffer.to_account_info(),
            ctx.accounts.config.key(),
        )?;
        let config = &mut ctx.accounts.config;
        config.pending_upgrade_hash = hash;
        config.pending_buffer = ctx.accounts.buffer.key();
        config.upgrade_proposed_at = Clock::get()?.unix_timestamp;
        emit!(UpgradeProposed {
            buffer: config.pending_buffer,
            binary_hash: hash,
            proposed_at: config.upgrade_proposed_at
        });
        Ok(())
    }

    pub fn execute_upgrade(ctx: Context<ExecuteUpgrade>) -> Result<()> {
        let config = &ctx.accounts.config;
        require!(
            config.pending_buffer != Pubkey::default()
                && config.pending_buffer == ctx.accounts.buffer.key(),
            EscrowError::InvalidTerms
        );
        let execute_after = config
            .upgrade_proposed_at
            .checked_add(config.upgrade_delay_seconds)
            .ok_or(EscrowError::Overflow)?;
        require!(
            Clock::get()?.unix_timestamp >= execute_after,
            EscrowError::UpgradeDelay
        );
        require!(
            buffer_hash(&ctx.accounts.buffer.to_account_info(), config.key())?
                == config.pending_upgrade_hash,
            EscrowError::InvalidTerms
        );
        let instruction = bpf_loader_upgradeable::upgrade(
            &ctx.accounts.program.key(),
            &ctx.accounts.buffer.key(),
            &config.key(),
            &ctx.accounts.spill.key(),
        );
        let bump = [config.bump];
        let seeds: &[&[u8]] = &[b"config", &bump];
        invoke_signed(
            &instruction,
            &[
                ctx.accounts.program_data.to_account_info(),
                ctx.accounts.program.to_account_info(),
                ctx.accounts.buffer.to_account_info(),
                ctx.accounts.spill.to_account_info(),
                ctx.accounts.rent.to_account_info(),
                ctx.accounts.clock.to_account_info(),
                config.to_account_info(),
                ctx.accounts.loader.to_account_info(),
            ],
            &[seeds],
        )?;
        let config = &mut ctx.accounts.config;
        config.pending_buffer = Pubkey::default();
        config.pending_upgrade_hash = [0; 32];
        config.upgrade_proposed_at = 0;
        Ok(())
    }
}

fn payout_tokens(ctx: &Context<Payout>, amount: u64) -> Result<()> {
    let escrow = &ctx.accounts.escrow;
    let publisher = escrow.publisher;
    let task_hash = escrow.task_hash;
    let bump = [escrow.bump];
    let seeds: &[&[u8]] = &[b"escrow", publisher.as_ref(), task_hash.as_ref(), &bump];
    token::transfer_checked(
        CpiContext::new_with_signer(
            ctx.accounts.token_program.to_account_info(),
            TransferChecked {
                from: ctx.accounts.vault.to_account_info(),
                mint: ctx.accounts.mint.to_account_info(),
                to: ctx.accounts.destination.to_account_info(),
                authority: escrow.to_account_info(),
            },
            &[seeds],
        ),
        amount,
        ctx.accounts.mint.decimals,
    )
}

fn buffer_hash(buffer: &AccountInfo, authority: Pubkey) -> Result<[u8; 32]> {
    validate_buffer_authority(buffer, authority)?;
    let data = buffer.try_borrow_data()?;
    let bytes = data
        .get(UpgradeableLoaderState::size_of_buffer_metadata()..)
        .ok_or(EscrowError::InvalidTerms)?;
    require!(!bytes.is_empty(), EscrowError::InvalidTerms);
    // 摘要锁定已转交给配置 PDA 的程序字节，提议后改写缓冲区会被拒绝。
    Ok(anchor_lang::solana_program::hash::hash(bytes).to_bytes())
}

fn validate_buffer_authority(buffer: &AccountInfo, authority: Pubkey) -> Result<()> {
    require_keys_eq!(
        *buffer.owner,
        bpf_loader_upgradeable::ID,
        EscrowError::Unauthorized
    );
    let data = buffer.try_borrow_data()?;
    let state: UpgradeableLoaderState =
        bincode::deserialize(&data).map_err(|_| error!(EscrowError::InvalidTerms))?;
    match state {
        UpgradeableLoaderState::Buffer {
            authority_address: Some(owner),
        } => require_keys_eq!(owner, authority, EscrowError::Unauthorized),
        _ => return err!(EscrowError::InvalidTerms),
    }
    Ok(())
}

fn changed(escrow: &TaskEscrow, actor: Pubkey, amount: u64) {
    emit!(EscrowChanged {
        task_hash: escrow.task_hash,
        rule_version: escrow.rule_version,
        status: escrow.status,
        amount,
        mint: escrow.mint,
        actor,
        claimed: escrow.claimed,
        refunded: escrow.refunded
    });
}

#[event]
pub struct EscrowChanged {
    pub task_hash: [u8; 32],
    pub rule_version: u16,
    pub status: EscrowStatus,
    pub amount: u64,
    pub mint: Pubkey,
    pub actor: Pubkey,
    pub claimed: u64,
    pub refunded: u64,
}
#[event]
pub struct UpgradeProposed {
    pub buffer: Pubkey,
    pub binary_hash: [u8; 32],
    pub proposed_at: i64,
}
#[event]
pub struct UpgradeBufferAuthorized {
    pub buffer: Pubkey,
    pub authorized_at: i64,
}

#[derive(Accounts)]
pub struct InitializeConfig<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(init,payer=authority,space=8+GlobalConfig::INIT_SPACE,seeds=[b"config"],bump)]
    pub config: Account<'info, GlobalConfig>,
    pub mint: Account<'info, Mint>,
    #[account(address=crate::ID, executable)]
    pub program: UncheckedAccount<'info>,
    #[account(mut,seeds=[program.key().as_ref()],bump,seeds::program=bpf_loader_upgradeable::ID, constraint=program_data.upgrade_authority_address==Some(authority.key()) @ EscrowError::Unauthorized)]
    pub program_data: Account<'info, ProgramData>,
    /// CHECK: 仅调用固定的可升级 BPF Loader。
    #[account(address=bpf_loader_upgradeable::ID,executable)]
    pub loader: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
#[instruction(args:CreateTaskArgs)]
pub struct CreateTask<'info> {
    #[account(mut)]
    pub publisher: Signer<'info>,
    #[account(seeds=[b"config"],bump=config.bump)]
    pub config: Account<'info, GlobalConfig>,
    #[account(init,payer=publisher,space=8+TaskEscrow::INIT_SPACE,seeds=[b"escrow",publisher.key().as_ref(),args.task_hash.as_ref()],bump)]
    pub escrow: Account<'info, TaskEscrow>,
    #[account(init,payer=publisher,space=8+TaskIdentity::INIT_SPACE,seeds=[b"identity",publisher.key().as_ref(),args.task_hash.as_ref()],bump)]
    pub identity: Account<'info, TaskIdentity>,
    #[account(address=config.allowed_mint)]
    pub mint: Account<'info, Mint>,
    #[account(init,payer=publisher,seeds=[b"vault",escrow.key().as_ref()],bump,token::mint=mint,token::authority=escrow)]
    pub vault: Account<'info, TokenAccount>,
    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct FundTask<'info> {
    pub publisher: Signer<'info>,
    #[account(mut,seeds=[b"escrow",escrow.publisher.as_ref(),escrow.task_hash.as_ref()],bump=escrow.bump,has_one=publisher,has_one=mint)]
    pub escrow: Account<'info, TaskEscrow>,
    pub mint: Account<'info, Mint>,
    #[account(mut,token::mint=mint,token::authority=publisher)]
    pub source: Account<'info, TokenAccount>,
    #[account(mut,seeds=[b"vault",escrow.key().as_ref()],bump,token::mint=mint,token::authority=escrow)]
    pub vault: Account<'info, TokenAccount>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct Operate<'info> {
    pub actor: Signer<'info>,
    #[account(mut,seeds=[b"escrow",escrow.publisher.as_ref(),escrow.task_hash.as_ref()],bump=escrow.bump)]
    pub escrow: Account<'info, TaskEscrow>,
}

#[derive(Accounts)]
pub struct Payout<'info> {
    pub actor: Signer<'info>,
    #[account(mut,seeds=[b"escrow",escrow.publisher.as_ref(),escrow.task_hash.as_ref()],bump=escrow.bump,has_one=mint)]
    pub escrow: Account<'info, TaskEscrow>,
    pub mint: Account<'info, Mint>,
    #[account(mut,seeds=[b"vault",escrow.key().as_ref()],bump,token::mint=mint,token::authority=escrow)]
    pub vault: Account<'info, TokenAccount>,
    #[account(mut,token::mint=mint)]
    pub destination: Account<'info, TokenAccount>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct CloseTask<'info> {
    #[account(mut)]
    pub publisher: Signer<'info>,
    #[account(mut,close=publisher,seeds=[b"escrow",escrow.publisher.as_ref(),escrow.task_hash.as_ref()],bump=escrow.bump,has_one=publisher,has_one=mint)]
    pub escrow: Account<'info, TaskEscrow>,
    pub mint: Account<'info, Mint>,
    #[account(mut,seeds=[b"vault",escrow.key().as_ref()],bump,token::mint=mint,token::authority=escrow)]
    pub vault: Account<'info, TokenAccount>,
    #[account(mut,token::mint=mint,token::authority=publisher)]
    pub destination: Account<'info, TokenAccount>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct Admin<'info> {
    pub administrator: Signer<'info>,
    #[account(mut,seeds=[b"config"],bump=config.bump,has_one=administrator)]
    pub config: Account<'info, GlobalConfig>,
}

#[derive(Accounts)]
pub struct AuthorizeUpgradeBuffer<'info> {
    pub administrator: Signer<'info>,
    #[account(seeds=[b"config"],bump=config.bump,has_one=administrator)]
    pub config: Account<'info, GlobalConfig>,
    /// CHECK: 仅接受 loader-owned Buffer，并在 CPI 前核对当前管理员权限。
    #[account(mut)]
    pub buffer: UncheckedAccount<'info>,
    /// CHECK: 仅调用固定的可升级 BPF Loader。
    #[account(address=bpf_loader_upgradeable::ID,executable)]
    pub loader: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct ProposeUpgrade<'info> {
    pub administrator: Signer<'info>,
    #[account(mut,seeds=[b"config"],bump=config.bump,has_one=administrator)]
    pub config: Account<'info, GlobalConfig>,
    /// CHECK: buffer_hash 校验 loader owner、Buffer 状态、公钥权限和二进制摘要。
    pub buffer: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct ExecuteUpgrade<'info> {
    #[account(mut,seeds=[b"config"],bump=config.bump)]
    pub config: Account<'info, GlobalConfig>,
    #[account(mut,address=crate::ID, executable)]
    pub program: UncheckedAccount<'info>,
    #[account(mut,seeds=[program.key().as_ref()],bump,seeds::program=bpf_loader_upgradeable::ID, constraint=program_data.upgrade_authority_address==Some(config.key()) @ EscrowError::Unauthorized)]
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
    pub rent: Sysvar<'info, Rent>,
    pub clock: Sysvar<'info, Clock>,
}
