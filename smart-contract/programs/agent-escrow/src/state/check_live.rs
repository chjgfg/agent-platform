//! 拒绝未资助、冻结和终态；各指令仍需追加自己的状态与时间条件。
use super::*;
use anchor_lang::prelude::*;
use std::matches;

impl TaskEscrow {
    pub fn check_live(&self) -> Result<()> {
        require!(
            !matches!(
                self.status,
                EscrowStatus::Created
                    | EscrowStatus::Frozen
                    | EscrowStatus::Refunded
                    | EscrowStatus::Cancelled
                    | EscrowStatus::Settled
            ),
            EscrowError::InvalidState
        );
        Ok(())
    }
}
