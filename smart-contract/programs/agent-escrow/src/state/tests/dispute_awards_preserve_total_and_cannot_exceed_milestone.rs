//! 仲裁不得超报价或由错误角色裁定；裁决金额、实际领取和退款最终守恒。
use super::common::*;
use crate::state::*;
use anchor_lang::prelude::*;
use std::vec;

#[test]
fn dispute_awards_preserve_total_and_cannot_exceed_milestone() {
    let mut task = executing();
    task.open_dispute(task.publisher, [10; 32], 50).unwrap();
    // 先尝试超出第一项报价的裁决，再尝试错误仲裁者，两条越权路径都必须失败。
    assert!(task
        .resolve(task.arbitrator, vec![61, 0], [11; 32], 60)
        .is_err());
    assert!(task
        .resolve(Pubkey::new_unique(), vec![30, 10], [11; 32], 60)
        .is_err());
    task.resolve(task.arbitrator, vec![30, 10], [11; 32], 60)
        .unwrap();
    assert_eq!(task.refund(task.publisher, 60).unwrap(), 60);
    assert_eq!(task.claim(0, 60).unwrap().1, 30);
    assert_eq!(task.claim(1, 60).unwrap().1, 10);
    // 领取与退款相加必须等于最初托管总额；不能凭各调用成功就认定资金守恒。
    assert_eq!(task.total, task.claimed + task.refunded);
    assert!(task.refund(task.publisher, 61).is_err());
}
