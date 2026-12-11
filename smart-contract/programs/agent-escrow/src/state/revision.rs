//! 验收者最多要求三次返工，且必须留在交付期内。
use super::*;
use anchor_lang::prelude::*;

impl TaskEscrow {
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
}
