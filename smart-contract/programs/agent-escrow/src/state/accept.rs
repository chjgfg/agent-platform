//! 受益人确认自己名下所有里程碑；全部确认后才允许发布者锁计划。
use super::*;
use anchor_lang::prelude::*;
use std::matches;

impl TaskEscrow {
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
}
