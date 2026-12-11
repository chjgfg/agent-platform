//! 构造可重复的链上时间与金额夹具；不发 RPC，不代表部署验收。
use super::super::*;
use anchor_lang::prelude::*;
use std::vec;

pub(super) fn task() -> TaskEscrow {
    TaskEscrow::create(
        CreateTaskArgs {
            task_hash: [1; 32],
            terms_hash: [2; 32],
            rule_version: RULE_VERSION,
            reviewer: Pubkey::new_from_array([3; 32]),
            arbitrator: Pubkey::new_from_array([4; 32]),
            deadline: 100,
            review_deadline: 200,
            dispute_deadline: 300,
            arbitration_deadline: 400,
            milestones: vec![
                MilestoneInput {
                    beneficiary: Pubkey::new_from_array([5; 32]),
                    amount: 60,
                },
                MilestoneInput {
                    beneficiary: Pubkey::new_from_array([6; 32]),
                    amount: 40,
                },
            ],
        },
        Pubkey::new_from_array([7; 32]),
        Pubkey::new_from_array([8; 32]),
        1,
        0,
    )
    .unwrap()
}

pub(super) fn executing() -> TaskEscrow {
    let mut task = task();
    // 此夹具直接设置已资助状态，只测试状态方法；它没有执行 SPL 转账或 Anchor 账户约束。
    task.status = EscrowStatus::Funded;
    task.accept(task.milestones[0].beneficiary, 10).unwrap();
    task.accept(task.milestones[1].beneficiary, 10).unwrap();
    assert_eq!(task.status, EscrowStatus::Accepted);
    task.status = EscrowStatus::Executing;
    task
}
