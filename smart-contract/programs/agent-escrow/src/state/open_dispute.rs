//! 参与者在争议期内仅能发起一次仲裁；被冻结的款项不得领取或普通退款。
use super::*;
use anchor_lang::prelude::*;
use std::matches;

impl TaskEscrow {
    pub fn open_dispute(&mut self, actor: Pubkey, hash: [u8; 32], now: i64) -> Result<()> {
        // 超时会先保护已批准款并标记待退款；在争议期截止前，未结余额仍可提交仲裁。
        require!(
            matches!(
                self.status,
                EscrowStatus::Funded
                    | EscrowStatus::Accepted
                    | EscrowStatus::Executing
                    | EscrowStatus::Submitted
                    | EscrowStatus::PartiallyReleased
                    | EscrowStatus::Refundable
            ),
            EscrowError::InvalidState
        );
        // 仅发布者、验收者或里程碑受益人可申诉，任意钱包不能冻结别人的任务。
        require!(
            actor == self.publisher
                || actor == self.reviewer
                || self
                    .milestones
                    .iter()
                    .any(|milestone| milestone.beneficiary == actor),
            EscrowError::Unauthorized
        );
        require!(
            now <= self.dispute_deadline && hash != [0; 32],
            EscrowError::Deadline
        );
        // 每个任务只能进入一次仲裁，防止参与方无限重新冻结已经裁定的权益。
        require!(self.dispute_hash == [0; 32], EscrowError::InvalidState);
        // 冻结只改状态不转款；后续领取和退款必须等裁决或仲裁超时。
        self.dispute_hash = hash;
        self.status = EscrowStatus::Frozen;
        Ok(())
    }
}
