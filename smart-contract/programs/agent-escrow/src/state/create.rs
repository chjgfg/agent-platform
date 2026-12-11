//! 校验条款和时间顺序，逐项累加报价；checked_add 避免金额溢出。
use super::*;
use anchor_lang::prelude::*;
use std::vec;

impl TaskEscrow {
    pub fn create(
        args: CreateTaskArgs,
        publisher: Pubkey,
        mint: Pubkey,
        bump: u8,
        now: i64,
    ) -> Result<Self> {
        // 创建者必须明确接受当前规则版本；旧客户端不能默默采用另一套资金规则。
        require!(args.rule_version == RULE_VERSION, EscrowError::RuleVersion);
        require!(
            args.task_hash != [0; 32] && args.terms_hash != [0; 32],
            EscrowError::InvalidTerms
        );
        require!(
            !args.milestones.is_empty() && args.milestones.len() <= MAX_MILESTONES,
            EscrowError::MilestoneLimit
        );
        // 四个期限严格递增，避免执行、验收、申诉和仲裁窗口互相吞掉。
        require!(
            now < args.deadline
                && args.deadline < args.review_deadline
                && args.review_deadline < args.dispute_deadline
                && args.dispute_deadline < args.arbitration_deadline,
            EscrowError::InvalidTime
        );
        require!(
            args.reviewer != Pubkey::default() && args.arbitrator != Pubkey::default(),
            EscrowError::InvalidTerms
        );
        // 先逐项检查收款人和正整数报价，再累加总额；超过 u64 范围直接拒绝。
        let mut total = 0_u64;
        let mut milestones = vec![];
        for input in args.milestones {
            require!(
                input.amount > 0 && input.beneficiary != Pubkey::default(),
                EscrowError::InvalidAmount
            );
            total = total
                .checked_add(input.amount)
                .ok_or(EscrowError::Overflow)?;
            // 创建时只有报价上限，没有已批准权益；接单、交付与付款必须分别完成。
            milestones.push(Milestone {
                beneficiary: input.beneficiary,
                maximum_amount: input.amount,
                award_amount: 0,
                accepted: false,
                status: MilestoneStatus::Pending,
                artifact_hash: [0; 32],
                revision_count: 0,
            });
        }
        // 保存条款中的角色和四个期限，后续指令都基于这份快照检查，不接受临时改收款人。
        Ok(Self {
            task_hash: args.task_hash,
            terms_hash: args.terms_hash,
            publisher,
            reviewer: args.reviewer,
            arbitrator: args.arbitrator,
            mint,
            rule_version: args.rule_version,
            total,
            claimed: 0,
            refunded: 0,
            deadline: args.deadline,
            review_deadline: args.review_deadline,
            dispute_deadline: args.dispute_deadline,
            arbitration_deadline: args.arbitration_deadline,
            status: EscrowStatus::Created,
            dispute_hash: [0; 32],
            resolution_hash: [0; 32],
            milestones,
            bump,
        })
    }
}
