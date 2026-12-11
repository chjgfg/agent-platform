//! 普通超时不能剥夺尚在期限内的申诉权，裁决后按新权益结算。
use super::common::*;
use crate::state::*;
use anchor_lang::prelude::*;
use std::vec;

#[test]
fn timeout_keeps_dispute_window_open_for_unclaimed_money() {
    let mut task = executing();
    task.submit(0, task.milestones[0].beneficiary, [9; 32], 50)
        .unwrap();
    task.approve(0, task.reviewer, 100).unwrap();
    task.timeout(201).unwrap();
    assert_eq!(task.status, EscrowStatus::Refundable);
    // 普通超时退出仍在争议期内时必须保留申诉入口，不能以 Refundable 剥夺申诉。
    task.open_dispute(task.publisher, [10; 32], 250).unwrap();
    assert_eq!(task.status, EscrowStatus::Frozen);
    task.resolve(task.arbitrator, vec![50, 20], [11; 32], 260)
        .unwrap();
    assert_eq!(task.claim(0, 260).unwrap().1, 50);
    assert_eq!(task.claim(1, 260).unwrap().1, 20);
    assert_eq!(task.refund(task.publisher, 260).unwrap(), 30);
    assert_eq!(task.claimed + task.refunded, task.total);
}
