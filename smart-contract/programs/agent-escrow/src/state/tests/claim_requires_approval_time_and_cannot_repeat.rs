//! 领取必须同时满足验收通过、争议期结束和未重复领取；错误验收者不能获得批准。
use super::common::*;
use crate::state::*;
use anchor_lang::prelude::*;

#[test]
fn claim_requires_approval_time_and_cannot_repeat() {
    let mut task = executing();
    let beneficiary = task.milestones[0].beneficiary;
    assert!(task.claim(0, 301).is_err()); // 摘掉批准条件，领取必须失败。
    task.submit(0, beneficiary, [9; 32], 50).unwrap();
    assert!(task.approve(0, Pubkey::new_unique(), 100).is_err());
    task.approve(0, task.reviewer, 100).unwrap();
    // 边界时刻仍属于争议窗口；严格超过截止后才允许实际领取。
    assert!(task.claim(0, 300).is_err());
    assert_eq!(task.claim(0, 301).unwrap(), (beneficiary, 60));
    // 同一项第二次领取必须失败，累计金额保持第一次的 60。
    assert!(task.claim(0, 302).is_err());
    assert_eq!(task.claimed, 60);
}
