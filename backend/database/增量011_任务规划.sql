-- 草稿规划建议独立保存，模型调用/预算账本复用既有表，不创建伪执行。
-- 不使用外键：关联与权限由后端在同一任务事务内校验。
CREATE TABLE plan_proposals (
    proposal_id VARCHAR(128) NOT NULL COMMENT '规划提案标识，由用户和幂等键摘要生成，重试保持不变。',
    task_id VARCHAR(128) NOT NULL COMMENT '所属任务标识；查询和生成均校验任务权限。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '生成时冻结的任务约定版本；新版本不能直接采用旧建议。',
    actor_id VARCHAR(128) NOT NULL COMMENT '明确授权本次规划费用的用户身份。',
    planner_agent_id VARCHAR(128) NOT NULL COMMENT '用户选择的规划 Agent，使用其数据库模型策略。',
    planner_agent_version_id VARCHAR(128) NOT NULL COMMENT '调用意图提交时有效的规划 Agent 版本。',
    request_hash VARCHAR(128) NOT NULL COMMENT '任务与请求正文的摘要，用于拒绝原幂等键改正文。',
    input_hash VARCHAR(128) NOT NULL COMMENT '冻结的目标、要求、能力及可用预算正文摘要。',
    input_text TEXT NOT NULL COMMENT '本次发送的冻结业务输入，不包含渠道 URL 或凭证。',
    capabilities_text TEXT NOT NULL COMMENT '生成时可用能力标识的 JSON 数组，用于验证模型建议。',
    available_budget_text VARCHAR(64) NOT NULL COMMENT '扣除本次模型预留及历史占用后可用于步骤的整数额度。',
    call_id VARCHAR(128) NOT NULL COMMENT '对应的模型调用标识，费用和未知结果从原账本查询。',
    status VARCHAR(32) NOT NULL COMMENT '提案结果：pending、ready 或 invalid；发送失败与未知由调用账本合并展示。',
    plan_text TEXT COMMENT '校验通过的正式计划请求 JSON，仅为建议，尚未保存任务步骤。',
    error_code VARCHAR(128) COMMENT '固定业务错误码，不存上游错误正文或凭证。',
    created_at TIMESTAMP NOT NULL COMMENT '提案意图提交时间，统一使用 UTC。',
    finished_at TIMESTAMP COMMENT '建议和模型完成结果原子入库时间，未确认时为空。',
    -- 主键保证相同身份与请求键只登记一次；不设外键级联。
    PRIMARY KEY (proposal_id)
) COMMENT='草稿任务的模型规划建议与冻结输入，不自动执行或发布。';

-- 每次模型费用只能对应一份提案，避免重复挂接调用。
CREATE UNIQUE INDEX uq_plan_proposal_call ON plan_proposals (call_id);
-- 按任务倒序读取最近提案；旧版本保留供核对。
CREATE INDEX idx_plan_proposal_task ON plan_proposals (task_id, created_at, proposal_id);
