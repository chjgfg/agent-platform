//! 没有批准款时超时可全额退款，但只有发布者能实际收取，退完后不能再领取。
use super::common::*;
use crate::state::*;
use anchor_lang::prelude::*;

#[test]
fn timeout_returns_all_unapproved_money() {
    let mut task = executing();
    // 先检查截止时刻拒绝，再检查下一秒放行，钉住严格大于的时间边界。
    assert!(task.timeout(200).is_err());
    task.timeout(201).unwrap();
    assert!(task.refund(Pubkey::new_unique(), 301).is_err());
    assert_eq!(task.refund(task.publisher, 301).unwrap(), 100);
    assert_eq!(task.status, EscrowStatus::Refunded);
    assert!(task.claim(0, 301).is_err());
}
