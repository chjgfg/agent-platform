//! 争议冻结后先拒绝支出和过早超时；仲裁失联退出仍保护批准款，最终金额守恒。
use super::common::*;
use crate::state::*;
use anchor_lang::prelude::*;

#[test]
fn frozen_task_rejects_claim_refund_and_premature_timeout() {
    let mut task = executing();
    task.submit(0, task.milestones[0].beneficiary, [9; 32], 50)
        .unwrap();
    task.approve(0, task.reviewer, 100).unwrap();
    task.open_dispute(task.publisher, [10; 32], 150).unwrap();
    // 即使已超过普通争议截止，Frozen 仍阻止出款，必须等仲裁结果或仲裁超时。
    assert!(task.claim(0, 301).is_err());
    assert!(task.refund(task.publisher, 301).is_err());
    assert!(task.timeout(400).is_err());
    // 仲裁期结束后只退未批准的 40，已批准的 60 仍由原受益人领取。
    task.timeout(401).unwrap();
    assert_eq!(task.refund(task.publisher, 401).unwrap(), 40);
    assert_eq!(task.claim(0, 401).unwrap().1, 60);
    assert_eq!(task.status, EscrowStatus::Settled);
    assert_eq!(task.claimed + task.refunded, task.total);
}
