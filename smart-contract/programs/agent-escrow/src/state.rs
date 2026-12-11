use anchor_lang::prelude::*;
use std::{matches, vec};

pub const MAX_MILESTONES: usize = 8;
pub const RULE_VERSION: u16 = 1;

#[account]
#[derive(InitSpace)]
pub struct GlobalConfig {
    pub administrator: Pubkey,
    pub allowed_mint: Pubkey,
    pub paused: bool,
    pub upgrade_delay_seconds: i64,
    pub pending_upgrade_hash: [u8; 32],
    pub pending_buffer: Pubkey,
    pub upgrade_proposed_at: i64,
    pub bump: u8,
}

/// escrow 关闭后仍保留这个任务身份，防止同一发布者重建相同任务 PDA 来重放付款。
#[account]
#[derive(InitSpace)]
pub struct TaskIdentity {
    pub publisher: Pubkey,
    pub task_hash: [u8; 32],
    pub created_at: i64,
    pub bump: u8,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum EscrowStatus {
    Created,
    Funded,
    Accepted,
    Executing,
    Submitted,
    PartiallyReleased,
    Frozen,
    Refundable,
    Settled,
    Refunded,
    Cancelled,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum MilestoneStatus {
    Pending,
    Submitted,
    RevisionRequested,
    Approved,
    Claimed,
    Refunded,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, InitSpace)]
pub struct Milestone {
    pub beneficiary: Pubkey,
    pub maximum_amount: u64,
    pub award_amount: u64,
    pub accepted: bool,
    pub status: MilestoneStatus,
    pub artifact_hash: [u8; 32],
    pub revision_count: u8,
}

#[account]
#[derive(InitSpace)]
pub struct TaskEscrow {
    pub task_hash: [u8; 32],
    pub terms_hash: [u8; 32],
    pub publisher: Pubkey,
    pub reviewer: Pubkey,
    pub arbitrator: Pubkey,
    pub mint: Pubkey,
    pub rule_version: u16,
    pub total: u64,
    pub claimed: u64,
    pub refunded: u64,
    pub deadline: i64,
    pub review_deadline: i64,
    pub dispute_deadline: i64,
    pub arbitration_deadline: i64,
    pub status: EscrowStatus,
    pub dispute_hash: [u8; 32],
    pub resolution_hash: [u8; 32],
    #[max_len(8)]
    pub milestones: Vec<Milestone>,
    pub bump: u8,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct MilestoneInput {
    pub beneficiary: Pubkey,
    pub amount: u64,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct CreateTaskArgs {
    pub task_hash: [u8; 32],
    pub terms_hash: [u8; 32],
    pub rule_version: u16,
    pub reviewer: Pubkey,
    pub arbitrator: Pubkey,
    pub deadline: i64,
    pub review_deadline: i64,
    pub dispute_deadline: i64,
    pub arbitration_deadline: i64,
    pub milestones: Vec<MilestoneInput>,
}

impl TaskEscrow {
    pub fn create(
        args: CreateTaskArgs,
        publisher: Pubkey,
        mint: Pubkey,
        bump: u8,
        now: i64,
    ) -> Result<Self> {
        require!(args.rule_version == RULE_VERSION, EscrowError::RuleVersion);
        require!(
            args.task_hash != [0; 32] && args.terms_hash != [0; 32],
            EscrowError::InvalidTerms
        );
        require!(
            !args.milestones.is_empty() && args.milestones.len() <= MAX_MILESTONES,
            EscrowError::MilestoneLimit
        );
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

    pub fn check_live(&self) -> Result<()> {
        require!(
            !matches!(
                self.status,
                EscrowStatus::Created
                    | EscrowStatus::Frozen
                    | EscrowStatus::Refunded
                    | EscrowStatus::Cancelled
                    | EscrowStatus::Settled
            ),
            EscrowError::InvalidState
        );
        Ok(())
    }

    pub fn accept(&mut self, actor: Pubkey, now: i64) -> Result<()> {
        require!(
            matches!(self.status, EscrowStatus::Funded | EscrowStatus::Accepted),
            EscrowError::InvalidState
        );
        require!(now < self.deadline, EscrowError::Deadline);
        let mut found = false;
        for milestone in &mut self.milestones {
            if milestone.beneficiary == actor {
                milestone.accepted = true;
                found = true;
            }
        }
        require!(found, EscrowError::Unauthorized);
        if self.milestones.iter().all(|milestone| milestone.accepted) {
            self.status = EscrowStatus::Accepted;
        }
        Ok(())
    }

    pub fn submit(&mut self, index: u8, actor: Pubkey, hash: [u8; 32], now: i64) -> Result<()> {
        self.check_live()?;
        require!(
            matches!(
                self.status,
                EscrowStatus::Executing | EscrowStatus::Submitted | EscrowStatus::PartiallyReleased
            ),
            EscrowError::InvalidState
        );
        require!(
            self.milestones.iter().all(|milestone| milestone.accepted),
            EscrowError::InvalidState
        );
        require!(now <= self.deadline, EscrowError::Deadline);
        require!(hash != [0; 32], EscrowError::InvalidTerms);
        let milestone = self
            .milestones
            .get_mut(index as usize)
            .ok_or(EscrowError::InvalidMilestone)?;
        require_keys_eq!(milestone.beneficiary, actor, EscrowError::Unauthorized);
        require!(
            matches!(
                milestone.status,
                MilestoneStatus::Pending | MilestoneStatus::RevisionRequested
            ),
            EscrowError::InvalidState
        );
        milestone.artifact_hash = hash;
        milestone.status = MilestoneStatus::Submitted;
        self.status = EscrowStatus::Submitted;
        Ok(())
    }

    pub fn approve(&mut self, index: u8, actor: Pubkey, now: i64) -> Result<()> {
        self.check_live()?;
        require_keys_eq!(self.reviewer, actor, EscrowError::Unauthorized);
        require!(now <= self.review_deadline, EscrowError::Deadline);
        let milestone = self
            .milestones
            .get_mut(index as usize)
            .ok_or(EscrowError::InvalidMilestone)?;
        require!(
            milestone.status == MilestoneStatus::Submitted,
            EscrowError::InvalidState
        );
        milestone.status = MilestoneStatus::Approved;
        milestone.award_amount = milestone.maximum_amount;
        Ok(())
    }

    pub fn revision(&mut self, index: u8, actor: Pubkey, now: i64) -> Result<()> {
        self.check_live()?;
        require_keys_eq!(self.reviewer, actor, EscrowError::Unauthorized);
        require!(now < self.deadline, EscrowError::Deadline);
        let milestone = self
            .milestones
            .get_mut(index as usize)
            .ok_or(EscrowError::InvalidMilestone)?;
        require!(
            milestone.status == MilestoneStatus::Submitted && milestone.revision_count < 3,
            EscrowError::InvalidState
        );
        milestone.revision_count += 1;
        milestone.status = MilestoneStatus::RevisionRequested;
        self.status = EscrowStatus::Executing;
        Ok(())
    }

    pub fn open_dispute(&mut self, actor: Pubkey, hash: [u8; 32], now: i64) -> Result<()> {
        // 超时会先保护已批准款并标记待退款；在争议期截止前，未结余额仍可提交仲裁。
        require!(
            matches!(
                self.status,
                EscrowStatus::Funded
                    | EscrowStatus::Accepted
                    | EscrowStatus::Executing
                    | EscrowStatus::Submitted
                    | EscrowStatus::PartiallyReleased
                    | EscrowStatus::Refundable
            ),
            EscrowError::InvalidState
        );
        require!(
            actor == self.publisher
                || actor == self.reviewer
                || self
                    .milestones
                    .iter()
                    .any(|milestone| milestone.beneficiary == actor),
            EscrowError::Unauthorized
        );
        require!(
            now <= self.dispute_deadline && hash != [0; 32],
            EscrowError::Deadline
        );
        // 每个任务只能进入一次仲裁，防止参与方无限重新冻结已经裁定的权益。
        require!(self.dispute_hash == [0; 32], EscrowError::InvalidState);
        self.dispute_hash = hash;
        self.status = EscrowStatus::Frozen;
        Ok(())
    }

    pub fn resolve(
        &mut self,
        actor: Pubkey,
        awards: Vec<u64>,
        hash: [u8; 32],
        now: i64,
    ) -> Result<()> {
        require!(
            self.status == EscrowStatus::Frozen,
            EscrowError::InvalidState
        );
        require_keys_eq!(self.arbitrator, actor, EscrowError::Unauthorized);
        require!(
            now <= self.arbitration_deadline && awards.len() == self.milestones.len(),
            EscrowError::InvalidTime
        );
        require!(hash != [0; 32], EscrowError::InvalidTerms);
        // 先完整校验，再写各个权益；错误裁决不会只改前半部分里程碑。
        for (milestone, amount) in self.milestones.iter().zip(&awards) {
            require!(
                *amount <= milestone.maximum_amount,
                EscrowError::InvalidAmount
            );
            require!(
                milestone.status != MilestoneStatus::Claimed || *amount == milestone.award_amount,
                EscrowError::InvalidAmount
            );
        }
        for (milestone, amount) in self.milestones.iter_mut().zip(awards) {
            if milestone.status != MilestoneStatus::Claimed {
                milestone.award_amount = amount;
                milestone.status = if amount == 0 {
                    MilestoneStatus::Refunded
                } else {
                    MilestoneStatus::Approved
                };
            }
        }
        self.resolution_hash = hash;
        self.status = EscrowStatus::Refundable;
        Ok(())
    }

    pub fn timeout(&mut self, now: i64) -> Result<()> {
        if self.status == EscrowStatus::Frozen {
            require!(now > self.arbitration_deadline, EscrowError::Deadline);
            // 仲裁失联：保留已批准权益，未批准部分退款。该规则在接单条款里固定。
        } else {
            self.check_live()?;
            require!(now > self.review_deadline, EscrowError::Deadline);
        }
        for milestone in &mut self.milestones {
            if !matches!(
                milestone.status,
                MilestoneStatus::Claimed | MilestoneStatus::Approved
            ) {
                milestone.award_amount = 0;
                milestone.status = MilestoneStatus::Refunded;
            }
        }
        self.status = EscrowStatus::Refundable;
        Ok(())
    }

    pub fn claim(&mut self, index: u8, now: i64) -> Result<(Pubkey, u64)> {
        // 裁决或超时会把任务标为 Refundable，但已批准的里程碑仍须允许收款。
        require!(
            matches!(
                self.status,
                EscrowStatus::Executing
                    | EscrowStatus::Submitted
                    | EscrowStatus::PartiallyReleased
                    | EscrowStatus::Refundable
            ),
            EscrowError::InvalidState
        );
        require!(
            now > self.dispute_deadline || self.resolution_hash != [0; 32],
            EscrowError::Deadline
        );
        let milestone = self
            .milestones
            .get_mut(index as usize)
            .ok_or(EscrowError::InvalidMilestone)?;
        require!(
            milestone.status == MilestoneStatus::Approved,
            EscrowError::AlreadyClaimed
        );
        let amount = milestone.award_amount;
        let beneficiary = milestone.beneficiary;
        require!(amount > 0, EscrowError::InvalidAmount);
        self.claimed = self
            .claimed
            .checked_add(amount)
            .ok_or(EscrowError::Overflow)?;
        milestone.status = MilestoneStatus::Claimed;
        self.refresh_terminal()?;
        Ok((beneficiary, amount))
    }

    pub fn refund(&mut self, actor: Pubkey, now: i64) -> Result<u64> {
        require_keys_eq!(actor, self.publisher, EscrowError::Unauthorized);
        require!(
            self.status == EscrowStatus::Refundable,
            EscrowError::InvalidState
        );
        require!(
            now > self.dispute_deadline || self.resolution_hash != [0; 32],
            EscrowError::Deadline
        );
        let mut reserved = 0_u64;
        for milestone in &self.milestones {
            if milestone.status == MilestoneStatus::Approved {
                reserved = reserved
                    .checked_add(milestone.award_amount)
                    .ok_or(EscrowError::Overflow)?;
            }
        }
        let amount = self
            .total
            .checked_sub(self.claimed)
            .and_then(|value| value.checked_sub(self.refunded))
            .and_then(|value| value.checked_sub(reserved))
            .ok_or(EscrowError::Overflow)?;
        require!(amount > 0, EscrowError::InvalidAmount);
        self.refunded = self
            .refunded
            .checked_add(amount)
            .ok_or(EscrowError::Overflow)?;
        self.refresh_terminal()?;
        Ok(amount)
    }

    fn refresh_terminal(&mut self) -> Result<()> {
        let paid = self
            .claimed
            .checked_add(self.refunded)
            .ok_or(EscrowError::Overflow)?;
        require!(paid <= self.total, EscrowError::InvalidAmount);
        if paid == self.total {
            self.status = if self.claimed == 0 {
                EscrowStatus::Refunded
            } else {
                EscrowStatus::Settled
            };
        } else if self.status != EscrowStatus::Refundable {
            self.status = EscrowStatus::PartiallyReleased;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    fn task() -> TaskEscrow {
        TaskEscrow::create(
            CreateTaskArgs {
                task_hash: [1; 32],
                terms_hash: [2; 32],
                rule_version: RULE_VERSION,
                reviewer: Pubkey::new_from_array([3; 32]),
                arbitrator: Pubkey::new_from_array([4; 32]),
                deadline: 100,
                review_deadline: 200,
                dispute_deadline: 300,
                arbitration_deadline: 400,
                milestones: vec![
                    MilestoneInput {
                        beneficiary: Pubkey::new_from_array([5; 32]),
                        amount: 60,
                    },
                    MilestoneInput {
                        beneficiary: Pubkey::new_from_array([6; 32]),
                        amount: 40,
                    },
                ],
            },
            Pubkey::new_from_array([7; 32]),
            Pubkey::new_from_array([8; 32]),
            1,
            0,
        )
        .unwrap()
    }

    fn executing() -> TaskEscrow {
        let mut task = task();
        task.status = EscrowStatus::Funded;
        task.accept(task.milestones[0].beneficiary, 10).unwrap();
        task.accept(task.milestones[1].beneficiary, 10).unwrap();
        assert_eq!(task.status, EscrowStatus::Accepted);
        task.status = EscrowStatus::Executing;
        task
    }

    #[test]
    fn claim_requires_approval_time_and_cannot_repeat() {
        let mut task = executing();
        let beneficiary = task.milestones[0].beneficiary;
        assert!(task.claim(0, 301).is_err()); // 摘掉批准条件，领取必须失败。
        task.submit(0, beneficiary, [9; 32], 50).unwrap();
        assert!(task.approve(0, Pubkey::new_unique(), 100).is_err());
        task.approve(0, task.reviewer, 100).unwrap();
        assert!(task.claim(0, 300).is_err());
        assert_eq!(task.claim(0, 301).unwrap(), (beneficiary, 60));
        assert!(task.claim(0, 302).is_err());
        assert_eq!(task.claimed, 60);
    }

    #[test]
    fn frozen_task_rejects_claim_refund_and_premature_timeout() {
        let mut task = executing();
        task.submit(0, task.milestones[0].beneficiary, [9; 32], 50)
            .unwrap();
        task.approve(0, task.reviewer, 100).unwrap();
        task.open_dispute(task.publisher, [10; 32], 150).unwrap();
        assert!(task.claim(0, 301).is_err());
        assert!(task.refund(task.publisher, 301).is_err());
        assert!(task.timeout(400).is_err());
        task.timeout(401).unwrap();
        assert_eq!(task.refund(task.publisher, 401).unwrap(), 40);
        assert_eq!(task.claim(0, 401).unwrap().1, 60);
        assert_eq!(task.status, EscrowStatus::Settled);
        assert_eq!(task.claimed + task.refunded, task.total);
    }

    #[test]
    fn dispute_awards_preserve_total_and_cannot_exceed_milestone() {
        let mut task = executing();
        task.open_dispute(task.publisher, [10; 32], 50).unwrap();
        assert!(task
            .resolve(task.arbitrator, vec![61, 0], [11; 32], 60)
            .is_err());
        assert!(task
            .resolve(Pubkey::new_unique(), vec![30, 10], [11; 32], 60)
            .is_err());
        task.resolve(task.arbitrator, vec![30, 10], [11; 32], 60)
            .unwrap();
        assert_eq!(task.refund(task.publisher, 60).unwrap(), 60);
        assert_eq!(task.claim(0, 60).unwrap().1, 30);
        assert_eq!(task.claim(1, 60).unwrap().1, 10);
        assert_eq!(task.total, task.claimed + task.refunded);
        assert!(task.refund(task.publisher, 61).is_err());
    }

    #[test]
    fn timeout_returns_all_unapproved_money() {
        let mut task = executing();
        assert!(task.timeout(200).is_err());
        task.timeout(201).unwrap();
        assert!(task.refund(Pubkey::new_unique(), 301).is_err());
        assert_eq!(task.refund(task.publisher, 301).unwrap(), 100);
        assert_eq!(task.status, EscrowStatus::Refunded);
        assert!(task.claim(0, 301).is_err());
    }

    // 超时不能吞掉仍在争议期内的未结权益，仲裁后已批准部分可领取、余额仍须守恒。
    #[test]
    fn timeout_keeps_dispute_window_open_for_unclaimed_money() {
        let mut task = executing();
        task.submit(0, task.milestones[0].beneficiary, [9; 32], 50)
            .unwrap();
        task.approve(0, task.reviewer, 100).unwrap();
        task.timeout(201).unwrap();
        assert_eq!(task.status, EscrowStatus::Refundable);
        task.open_dispute(task.publisher, [10; 32], 250).unwrap();
        assert_eq!(task.status, EscrowStatus::Frozen);
        task.resolve(task.arbitrator, vec![50, 20], [11; 32], 260)
            .unwrap();
        assert_eq!(task.claim(0, 260).unwrap().1, 50);
        assert_eq!(task.claim(1, 260).unwrap().1, 20);
        assert_eq!(task.refund(task.publisher, 260).unwrap(), 30);
        assert_eq!(task.claimed + task.refunded, task.total);
    }

    #[test]
    fn beneficiary_and_revision_limits_are_enforced() {
        let mut task = executing();
        assert!(task.submit(0, Pubkey::new_unique(), [9; 32], 50).is_err());
        for _ in 0..3 {
            task.submit(0, task.milestones[0].beneficiary, [9; 32], 50)
                .unwrap();
            task.revision(0, task.reviewer, 60).unwrap();
        }
        task.submit(0, task.milestones[0].beneficiary, [9; 32], 50)
            .unwrap();
        assert!(task.revision(0, task.reviewer, 60).is_err());
        assert!(task
            .submit(1, task.milestones[1].beneficiary, [9; 32], 101)
            .is_err());
    }
}

#[error_code]
pub enum EscrowError {
    #[msg("无权执行此操作")]
    Unauthorized,
    #[msg("当前状态不允许此操作")]
    InvalidState,
    #[msg("金额无效或超出托管权益")]
    InvalidAmount,
    #[msg("金额累计溢出")]
    Overflow,
    #[msg("里程碑不存在")]
    InvalidMilestone,
    #[msg("该里程碑已领取或尚未批准")]
    AlreadyClaimed,
    #[msg("当前时间不满足条款")]
    Deadline,
    #[msg("时间边界排列无效")]
    InvalidTime,
    #[msg("任务摘要或参与者无效")]
    InvalidTerms,
    #[msg("里程碑数量超过限制")]
    MilestoneLimit,
    #[msg("任务规则版本不匹配")]
    RuleVersion,
    #[msg("新任务已暂停")]
    Paused,
    #[msg("资产或收款账户无效")]
    InvalidAsset,
    #[msg("升级提议尚未满足延迟")]
    UpgradeDelay,
}
