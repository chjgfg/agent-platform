//! 领取先登记累计金额和终态，再由指令校验目的账户并调用 SPL；失败整笔交易回滚。
use super::*;
use anchor_lang::prelude::*;
use std::matches;

impl TaskEscrow {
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
        // 正常验收保留完整争议窗口；已有明确裁决时按裁决直接结算。
        require!(
            now > self.dispute_deadline || self.resolution_hash != [0; 32],
            EscrowError::Deadline
        );
        // 按固定里程碑索引定位权益，越界拒绝；后续只允许 Approved，挡住重复领取。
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
        // 把实际应付金额计入累计领取并消费 Approved 状态，然后重新计算是否全部结清。
        self.claimed = self
            .claimed
            .checked_add(amount)
            .ok_or(EscrowError::Overflow)?;
        milestone.status = MilestoneStatus::Claimed;
        self.refresh_terminal()?;
        Ok((beneficiary, amount))
    }
}
