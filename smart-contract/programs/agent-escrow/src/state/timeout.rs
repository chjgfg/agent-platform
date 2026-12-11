//! 普通任务等待验收期结束，冻结任务等待仲裁期结束；批准权益继续保留。
use super::*;
use anchor_lang::prelude::*;
use std::matches;

impl TaskEscrow {
    pub fn timeout(&mut self, now: i64) -> Result<()> {
        // 冻结任务必须等仲裁截止，普通任务等验收截止；两种退出时间不能混用。
        if self.status == EscrowStatus::Frozen {
            require!(now > self.arbitration_deadline, EscrowError::Deadline);
            // 仲裁失联：保留已批准权益，未批准部分退款。该规则在接单条款里固定。
        } else {
            self.check_live()?;
            require!(now > self.review_deadline, EscrowError::Deadline);
        }
        // 保留已批准和已领取权益，只释放未批准部分，避免超时把 Agent 应得款退给发布者。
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
}
