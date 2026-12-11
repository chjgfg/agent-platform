//! 错误受益人不能提交，返工最多三次，交付截止后不能提交新成果。
use super::common::*;
use crate::state::*;
use anchor_lang::prelude::*;

#[test]
fn beneficiary_and_revision_limits_are_enforced() {
    let mut task = executing();
    assert!(task.submit(0, Pubkey::new_unique(), [9; 32], 50).is_err());
    // 先走满三轮合法返工，再尝试第四轮，证明限制来自业务次数而非错误测试状态。
    for _ in 0..3 {
        task.submit(0, task.milestones[0].beneficiary, [9; 32], 50)
            .unwrap();
        task.revision(0, task.reviewer, 60).unwrap();
    }
    task.submit(0, task.milestones[0].beneficiary, [9; 32], 50)
        .unwrap();
    assert!(task.revision(0, task.reviewer, 60).is_err());
    assert!(task
        .submit(1, task.milestones[1].beneficiary, [9; 32], 101)
        .is_err());
}
