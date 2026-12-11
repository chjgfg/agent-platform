//! 稳定业务错误码；顺序不能随意改变，客户端和测试依赖此顺序。
use anchor_lang::prelude::*;

#[error_code]
pub enum EscrowError {
    #[msg("无权执行此操作")]
    Unauthorized,
    #[msg("当前状态不允许此操作")]
    InvalidState,
    #[msg("金额无效或超出托管权益")]
    InvalidAmount,
    #[msg("金额累计溢出")]
    Overflow,
    #[msg("里程碑不存在")]
    InvalidMilestone,
    #[msg("该里程碑已领取或尚未批准")]
    AlreadyClaimed,
    #[msg("当前时间不满足条款")]
    Deadline,
    #[msg("时间边界排列无效")]
    InvalidTime,
    #[msg("任务摘要或参与者无效")]
    InvalidTerms,
    #[msg("里程碑数量超过限制")]
    MilestoneLimit,
    #[msg("任务规则版本不匹配")]
    RuleVersion,
    #[msg("新任务已暂停")]
    Paused,
    #[msg("资产或收款账户无效")]
    InvalidAsset,
    #[msg("升级提议尚未满足延迟")]
    UpgradeDelay,
}
