//! 只以实际已领加已退判断是否结清；存在批准权益不等于款项已经转出。
use super::*;
use anchor_lang::prelude::*;

impl TaskEscrow {
    pub(super) fn refresh_terminal(&mut self) -> Result<()> {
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
