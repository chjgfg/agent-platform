use std::{fmt, matches, write};

/// 任务在链下执行时使用的业务状态。
///
/// 这些值与公共协议中的状态名保持一致，写入数据库时也使用同一拼写，
/// 这样日志、API 和数据库记录可以直接互相核对。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskStatus {
    Draft,
    Published,
    Funded,
    Assigned,
    Running,
    WaitingInput,
    Submitted,
    RevisionRequested,
    UnderReview,
    Completed,
    Cancelled,
    Expired,
    Disputed,
    Failed,
}

impl TaskStatus {
    /// 返回数据库和跨模块协议共同使用的稳定状态值。
    pub const fn as_db_value(self) -> &'static str {
        match self {
            Self::Draft => "Draft",
            Self::Published => "Published",
            Self::Funded => "Funded",
            Self::Assigned => "Assigned",
            Self::Running => "Running",
            Self::WaitingInput => "WaitingInput",
            Self::Submitted => "Submitted",
            Self::RevisionRequested => "RevisionRequested",
            Self::UnderReview => "UnderReview",
            Self::Completed => "Completed",
            Self::Cancelled => "Cancelled",
            Self::Expired => "Expired",
            Self::Disputed => "Disputed",
            Self::Failed => "Failed",
        }
    }

    /// 检查任务是否还允许继续执行 Agent 工作。
    ///
    /// Completed 仍可进入 Disputed，所以它不代表资金争议也已经结束；
    /// 但执行工作本身已经结束，不能再派发新的步骤。
    pub const fn execution_is_finished(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Cancelled | Self::Expired | Self::Disputed | Self::Failed
        )
    }

    /// 按任务流程表判断一次状态变化是否合法。
    ///
    /// 状态门放在业务层，后续数据库更新必须先通过这里，不能直接覆盖状态字段。
    pub const fn can_transition_to(self, next: Self) -> bool {
        // 这里只描述合法业务迁移；实际写入口还须核对权限、版本和资金等专用前提。
        use TaskStatus::*;

        matches!(
            (self, next),
            (Draft, Published | Cancelled)
                | (Published, Funded | Cancelled | Expired)
                | (Funded, Assigned | Cancelled | Expired | Disputed)
                | (Assigned, Running | Cancelled | Expired | Disputed | Failed)
                | (
                    Running,
                    WaitingInput | Submitted | Cancelled | Expired | Disputed | Failed
                )
                | (
                    WaitingInput,
                    Running | Cancelled | Expired | Disputed | Failed
                )
                | (Submitted, UnderReview | Disputed)
                | (
                    RevisionRequested,
                    Running | Cancelled | Expired | Disputed | Failed
                )
                | (UnderReview, Completed | RevisionRequested | Disputed)
                | (Completed, Disputed)
                | (Disputed, Completed | Cancelled | Failed)
        )
    }

    /// 返回新的状态；非法跳转会带上起点和目标，供 API 映射为稳定错误码。
    pub fn transition_to(self, next: Self) -> Result<Self, InvalidTaskTransition> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(InvalidTaskTransition {
                from: self,
                to: next,
            })
        }
    }
}

/// 非法状态变化的业务错误，不包含数据库连接或驱动细节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidTaskTransition {
    pub from: TaskStatus,
    pub to: TaskStatus,
}

impl fmt::Display for InvalidTaskTransition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "任务不能从 {} 变更为 {}",
            self.from.as_db_value(),
            self.to.as_db_value()
        )
    }
}

impl std::error::Error for InvalidTaskTransition {}

#[cfg(test)]
mod tests {
    use super::TaskStatus;

    #[test]
    fn accepts_the_normal_publish_execute_and_review_flow() {
        let flow = [
            TaskStatus::Draft,
            TaskStatus::Published,
            TaskStatus::Funded,
            TaskStatus::Assigned,
            TaskStatus::Running,
            TaskStatus::Submitted,
            TaskStatus::UnderReview,
            TaskStatus::Completed,
        ];

        for pair in flow.windows(2) {
            assert!(pair[0].can_transition_to(pair[1]));
        }
    }

    #[test]
    fn rejects_skipping_funding_and_review_gates() {
        assert!(!TaskStatus::Published.can_transition_to(TaskStatus::Running));
        assert!(!TaskStatus::Submitted.can_transition_to(TaskStatus::Completed));
    }

    #[test]
    fn allows_revision_to_return_to_execution() {
        assert!(TaskStatus::UnderReview.can_transition_to(TaskStatus::RevisionRequested));
        assert!(TaskStatus::RevisionRequested.can_transition_to(TaskStatus::Running));
    }

    #[test]
    fn completed_work_can_be_disputed_but_cannot_run_again() {
        // 已完成工作仍可进入资金争议，但不能再恢复成 Running 或重新派发。
        assert!(TaskStatus::Completed.can_transition_to(TaskStatus::Disputed));
        assert!(!TaskStatus::Completed.can_transition_to(TaskStatus::Running));
        assert!(TaskStatus::Completed.execution_is_finished());
    }

    #[test]
    fn closed_failure_cannot_be_reopened_by_a_late_callback() {
        // 终止状态不能被迟到回调改回执行态，避免旧进程重新开启已退出任务。
        assert!(!TaskStatus::Failed.can_transition_to(TaskStatus::Running));
        assert!(!TaskStatus::Cancelled.can_transition_to(TaskStatus::Funded));
        assert!(!TaskStatus::Expired.can_transition_to(TaskStatus::Assigned));
    }

    #[test]
    fn transition_error_names_the_rejected_business_change() {
        let error = TaskStatus::Published
            .transition_to(TaskStatus::Completed)
            .expect_err("未执行的任务不能直接完成");

        assert_eq!(error.from, TaskStatus::Published);
        assert_eq!(error.to, TaskStatus::Completed);
        assert_eq!(error.to_string(), "任务不能从 Published 变更为 Completed");
    }

    #[test]
    fn database_value_matches_the_public_protocol_spelling() {
        assert_eq!(TaskStatus::WaitingInput.as_db_value(), "WaitingInput");
        assert_eq!(
            TaskStatus::RevisionRequested.as_db_value(),
            "RevisionRequested"
        );
    }
}
