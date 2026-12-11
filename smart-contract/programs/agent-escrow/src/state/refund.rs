//! 先保留已批准未领权益，再退剩余金额，防止发布者把应付 Agent 的款退走。
use super::*;
use anchor_lang::prelude::*;

impl TaskEscrow {
    pub fn refund(&mut self, actor: Pubkey, now: i64) -> Result<u64> {
        // 只允许原发布者提出退款，时间和任务状态仍须分别满足。
        require_keys_eq!(actor, self.publisher, EscrowError::Unauthorized);
        require!(
            self.status == EscrowStatus::Refundable,
            EscrowError::InvalidState
        );
        require!(
            now > self.dispute_deadline || self.resolution_hash != [0; 32],
            EscrowError::Deadline
        );
        // 批准但尚未领取的款仍属于受益人权益，不能算作发布者可退余额。
        let mut reserved = 0_u64;
        for milestone in &self.milestones {
            if milestone.status == MilestoneStatus::Approved {
                reserved = reserved
                    .checked_add(milestone.award_amount)
                    .ok_or(EscrowError::Overflow)?;
            }
        }
        // 可退 = 总资助 − 已领取 − 已退款 − 批准待领取；任一减法异常直接拒绝。
        let amount = self
            .total
            .checked_sub(self.claimed)
            .and_then(|value| value.checked_sub(self.refunded))
            .and_then(|value| value.checked_sub(reserved))
            .ok_or(EscrowError::Overflow)?;
        require!(amount > 0, EscrowError::InvalidAmount);
        // 仅累计本次实际可退金额；已退额度从下一次余额计算中扣除，防止重复退款。
        self.refunded = self
            .refunded
            .checked_add(amount)
            .ok_or(EscrowError::Overflow)?;
        self.refresh_terminal()?;
        Ok(amount)
    }
}
