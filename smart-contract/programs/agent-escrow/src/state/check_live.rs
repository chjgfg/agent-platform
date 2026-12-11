//! 拒绝未资助、冻结和终态；各指令仍需追加自己的状态与时间条件。
use super::*;
use anchor_lang::prelude::*;
use std::matches;

impl TaskEscrow {
    pub fn check_live(&self) -> Result<()> {
        // 这里只检查通用禁止状态；各功能还必须自行校验角色、具体阶段和截止时间。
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
