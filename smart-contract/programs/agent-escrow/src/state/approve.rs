//! 验收者批准已提交成果并登记整项报价；争议期结束前仍不能直接领取。
use super::*;
use anchor_lang::prelude::*;

impl TaskEscrow {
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
}
