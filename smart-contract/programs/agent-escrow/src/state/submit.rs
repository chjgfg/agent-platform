//! 仅受益人可在交付期限内提交；只允许首次提交或返工后重新提交。
use super::*;
use anchor_lang::prelude::*;
use std::matches;

impl TaskEscrow {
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
        // 索引找到的这项受益人才有权提交，其他 Agent 不能覆盖其交付摘要。
        require_keys_eq!(milestone.beneficiary, actor, EscrowError::Unauthorized);
        require!(
            matches!(
                milestone.status,
                MilestoneStatus::Pending | MilestoneStatus::RevisionRequested
            ),
            EscrowError::InvalidState
        );
        // 写入成果摘要并标记待验收；重复提交须先由验收者发起返工。
        milestone.artifact_hash = hash;
        milestone.status = MilestoneStatus::Submitted;
        self.status = EscrowStatus::Submitted;
        Ok(())
    }
}
