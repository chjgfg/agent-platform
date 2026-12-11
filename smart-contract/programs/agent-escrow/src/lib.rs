//! Anchor 指令入口。每个公开指令的业务实现位于 instructions/ 同名文件。
use anchor_lang::prelude::*;

pub mod contexts;
pub mod errors;
pub mod events;
pub mod instructions;
pub mod state;
mod token_transfer;
mod upgrade_buffer;

// Anchor 生成代码在根模块查找账户上下文；在这里重导出，保持原指令和账户布局。
pub use contexts::*;
use state::*;

// 开发地址；首次部署前由虚拟机的 anchor keys sync 同步。
declare_id!("9AvUNHjxscdkiKQ8tUn12QCMXtcnbR9BVGq3ULNzFMRi");

#[program]
pub mod agent_escrow {
    use super::*;

    /// 初始化全局配置：只有当前程序升级权限持有者能初始化；锁定无冻结权限的 Mint，并把升级权交给配置 PDA。
    pub fn initialize_config(
        ctx: Context<InitializeConfig>,
        upgrade_delay_seconds: i64,
    ) -> Result<()> {
        instructions::initialize_config::handle(ctx, upgrade_delay_seconds)
    }

    /// 创建任务：发布者锁定角色、金额和期限；同时创建永久任务身份，关闭后也不能重复创建。
    pub fn create_task(ctx: Context<CreateTask>, args: CreateTaskArgs) -> Result<()> {
        instructions::create_task::handle(ctx, args)
    }

    /// 资助任务：发布者一次转入完整托管金额；只允许 Created 状态，SPL CPI 失败会回滚整笔交易。
    pub fn fund_task(ctx: Context<FundTask>) -> Result<()> {
        instructions::fund_task::handle(ctx)
    }

    /// 接受任务：只有条款中列出的受益人能接单；全部受益人确认后任务才进入 Accepted。
    pub fn accept_task(ctx: Context<Operate>) -> Result<()> {
        instructions::accept_task::handle(ctx)
    }

    /// 锁定执行计划：只有发布者可在截止前开启执行；前提是全部受益人已接单。
    pub fn lock_plan(ctx: Context<Operate>) -> Result<()> {
        instructions::lock_plan::handle(ctx)
    }

    /// 提交里程碑：受益人在交付期限内提交非空摘要；合约不保存文件正文，也不判断交付质量。
    pub fn submit_milestone(
        ctx: Context<Operate>,
        index: u8,
        artifact_hash: [u8; 32],
    ) -> Result<()> {
        instructions::submit_milestone::handle(ctx, index, artifact_hash)
    }

    /// 验收里程碑：只有锁定的验收者能批准已提交成果；批准登记应付权益，尚不直接转账。
    pub fn approve_milestone(ctx: Context<Operate>, index: u8) -> Result<()> {
        instructions::approve_milestone::handle(ctx, index)
    }

    /// 要求返工：验收者在交付截止前退回成果；每项最多返工三次。
    pub fn request_revision(ctx: Context<Operate>, index: u8) -> Result<()> {
        instructions::request_revision::handle(ctx, index)
    }

    /// 发起争议：任务参与方在争议期内冻结未结权益；每任务仅一次仲裁，防止无限冻结。
    pub fn open_dispute(ctx: Context<Operate>, evidence_hash: [u8; 32]) -> Result<()> {
        instructions::open_dispute::handle(ctx, evidence_hash)
    }

    /// 裁决争议：仅锁定仲裁者能裁决；逐项金额不得超过报价，已领取权益不得改写。
    pub fn resolve_dispute(
        ctx: Context<Operate>,
        awards: Vec<u64>,
        resolution_hash: [u8; 32],
    ) -> Result<()> {
        instructions::resolve_dispute::handle(ctx, awards, resolution_hash)
    }

    /// 触发超时退出：任何签名者可在规定期限后推动退出；仅变更状态，批准款保留，实际退款另发指令。
    pub fn trigger_timeout(ctx: Context<Operate>) -> Result<()> {
        instructions::trigger_timeout::handle(ctx)
    }

    /// 领取里程碑款：可代为提交交易，但收款 Token 账户必须属于锁定受益人；冻结和重复领取均拒绝。
    pub fn claim_milestone(ctx: Context<Payout>, index: u8) -> Result<()> {
        instructions::claim_milestone::handle(ctx, index)
    }

    /// 申请退款：只有发布者能退回未分配余额；先扣除已领、已退及仍需保留的批准权益。
    pub fn request_refund(ctx: Context<Payout>) -> Result<()> {
        instructions::request_refund::handle(ctx)
    }

    /// 取消未资助任务：仅发布者能取消 Created 任务；已资助任务必须走超时或争议退款。
    pub fn cancel_before_funding(ctx: Context<Operate>) -> Result<()> {
        instructions::cancel_before_funding::handle(ctx)
    }

    /// 关闭任务账户：发布者在全部权益结清或未资助取消后关闭账户；多余赠送代币和租金退回发布者。
    pub fn close_task(ctx: Context<CloseTask>) -> Result<()> {
        instructions::close_task::handle(ctx)
    }

    /// 暂停新任务：只有管理员能暂停创建；既有任务的执行、领取和退出仍按原条款处理。
    pub fn pause_new_tasks(ctx: Context<Admin>) -> Result<()> {
        instructions::pause_new_tasks::handle(ctx)
    }

    /// 恢复新任务：只有管理员能恢复创建；不会重置既有任务的状态、期限或金额。
    pub fn resume_new_tasks(ctx: Context<Admin>) -> Result<()> {
        instructions::resume_new_tasks::handle(ctx)
    }

    /// 移交升级缓冲区：管理员必须拥有 Loader Buffer；移交后由配置 PDA 控制，避免提议后被钱包改写。
    pub fn authorize_upgrade_buffer(ctx: Context<AuthorizeUpgradeBuffer>) -> Result<()> {
        instructions::authorize_upgrade_buffer::handle(ctx)
    }

    /// 提议程序升级：管理员锁定 Buffer 公钥、字节摘要及提议时间；新的提议重新计算等待期。
    pub fn propose_upgrade(ctx: Context<ProposeUpgrade>) -> Result<()> {
        instructions::propose_upgrade::handle(ctx)
    }

    /// 执行延迟升级：任何人可提交满足延迟的提议；程序身份、升级权、Buffer 内容和租金接收人均被锁定。
    pub fn execute_upgrade(ctx: Context<ExecuteUpgrade>) -> Result<()> {
        instructions::execute_upgrade::handle(ctx)
    }
}
