//! 只以实际已领加已退判断是否结清；存在批准权益不等于款项已经转出。
use super::*;
use anchor_lang::prelude::*;

impl TaskEscrow {
    pub(super) fn refresh_terminal(&mut self) -> Result<()> {
        // 结清依据是实际累计领取加退款；批准但未转出的款不能算支付完成。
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
        // 退款流程中仍有待领款时保留 Refundable，不能切回普通执行状态丢掉退出入口。
        } else if self.status != EscrowStatus::Refundable {
            self.status = EscrowStatus::PartiallyReleased;
        }
        Ok(())
    }
}
