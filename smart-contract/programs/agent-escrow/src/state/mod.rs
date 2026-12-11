//! 链上账户定义与业务方法分别命名，业务方法按功能命名；此层不执行 Token CPI。
pub use crate::errors::EscrowError;
mod accept;
mod approve;
mod check_live;
mod claim;
mod create;
mod open_dispute;
mod refresh_terminal;
mod refund;
mod resolve;
mod revision;
mod submit;
mod timeout;

#[cfg(test)]
mod tests;

pub const MAX_MILESTONES: usize = 8;
pub const RULE_VERSION: u16 = 1;

mod global_config;
pub use global_config::*;
mod task_identity;
pub use task_identity::*;
mod escrow_status;
pub use escrow_status::*;
mod milestone_status;
pub use milestone_status::*;
mod milestone;
pub use milestone::*;
mod task_escrow;
pub use task_escrow::*;
mod milestone_input;
pub use milestone_input::*;
mod create_task_args;
pub use create_task_args::*;
