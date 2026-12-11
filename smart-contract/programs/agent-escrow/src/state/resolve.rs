//! 仲裁者一次校验全部裁定金额再写入，已领取权益保持不变。
use super::*;
use anchor_lang::prelude::*;

impl TaskEscrow {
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
        // 冻结期间只有条款锁定仲裁者能裁定；参与者自己签名不能当作裁决。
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
        // 所有金额先验完才写；已领取项不改，零额项释放权益，其余留待受益人领取。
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
        // 记录明确裁决后开放结算；裁定款仍需经出款指令，不能把状态变化当成已转账。
        self.resolution_hash = hash;
        self.status = EscrowStatus::Refundable;
        Ok(())
    }
}
