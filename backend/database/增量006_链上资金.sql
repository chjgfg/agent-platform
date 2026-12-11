-- 目标：MySQL 8.0+；本增量中的表和字段 COMMENT 直接写在建表语句中。
-- 已发布约定的资金条款只写一次。平台预算与 Token 最小单位金额分别记账。
-- 不含外键；业务事务负责检查任务、步骤、Agent 版本和已验证钱包的关联。
CREATE TABLE task_chain_bindings (
    task_version_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    binding_sha256 VARCHAR(64) NOT NULL COMMENT '不可变链上资金条款的摘要。',
    binding_text TEXT NOT NULL COMMENT '保存绑定的可读说明或序列化文本，由应用负责格式校验。',
    next_sync_at TIMESTAMP NOT NULL COMMENT '后端下次从链上同步并核验该条款的时间。',
    last_sync_error VARCHAR(128) COMMENT '记录最近一次sync错误，具体取值由所属业务对象及应用校验规则确定。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_version_id)
) COMMENT='任务版本不可变的链上资金条款和同步状态。';
-- 查询索引 idx_chain_binding_task：按 task_chain_bindings 表的 task_id 查找记录。
CREATE INDEX idx_chain_binding_task ON task_chain_bindings (task_id);
-- 查询索引 idx_chain_binding_sync：按 task_chain_bindings 表的 next_sync_at 查找记录。
CREATE INDEX idx_chain_binding_sync ON task_chain_bindings (next_sync_at);

-- 一个里程碑可以对应多个步骤，步骤的执行身份与收款主体随条款冻结。
CREATE TABLE chain_step_bindings (
    step_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    milestone_index INTEGER NOT NULL COMMENT '记录里程碑索引，用于排序或定位，不代表数据库自增主键。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_version_id VARCHAR(128) NOT NULL COMMENT '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。',
    beneficiary VARCHAR(255) NOT NULL COMMENT '链上里程碑款项的收款钱包地址。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (step_id)
) COMMENT='任务步骤到链上里程碑、Agent 版本及收款人的绑定。';
-- 查询索引 idx_chain_step_version：按 chain_step_bindings 表的 task_version_id 查找记录。
CREATE INDEX idx_chain_step_version ON chain_step_bindings (task_version_id);

-- 这里只是可重建投影，不能把链下任务完成当成已付款。
CREATE TABLE chain_projections (
    task_version_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    chain_slot BIGINT NOT NULL COMMENT '核验链上账户或交易时记录的 slot。',
    chain_status VARCHAR(32) NOT NULL COMMENT '记录链上状态，具体取值由所属业务对象及应用校验规则确定。',
    execution_allowed INTEGER NOT NULL COMMENT '经核验的链上投影是否允许继续执行，使用 0/1 表示。',
    execution_deadline BIGINT NOT NULL COMMENT '链上授权执行的截止时间或区块高度。',
    evidence_text TEXT NOT NULL COMMENT '保存证据的可读说明或序列化文本，由应用负责格式校验。',
    verified_at TIMESTAMP NOT NULL COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_version_id)
) COMMENT='经链上证据核验后可重建的资金和执行权限投影。';
-- 查询索引 idx_chain_projection_time：按 chain_projections 表的 verified_at 查找记录。
CREATE INDEX idx_chain_projection_time ON chain_projections (verified_at);

-- 每个交易意图固定完整消息，不允许钱包替换收款人、程序或 blockhash。
-- 签名提交后即使 RPC 超时也不能丢掉签名，后续只能查询同一交易。
CREATE TABLE chain_intent_messages (
    settlement_transaction_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    actor_id VARCHAR(128) NOT NULL COMMENT '关联的操作者标识；本项目不使用外键，由应用事务校验关联关系。',
    idempotency_key VARCHAR(255) NOT NULL COMMENT '由调用方提供的幂等标识，用于安全重试同一操作。',
    request_sha256 VARCHAR(64) NOT NULL COMMENT '固定交易请求内容的摘要，用于幂等冲突核验。',
    signer_address VARCHAR(255) NOT NULL COMMENT '必须为该交易签名的钱包地址。',
    message_base64 TEXT NOT NULL COMMENT '固定待签交易消息的 Base64 编码。',
    unsigned_transaction_base64 TEXT NOT NULL COMMENT '尚未签名的完整交易 Base64 编码。',
    last_valid_block_height VARCHAR(64) NOT NULL COMMENT '交易仍可被接受的最后区块高度。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (settlement_transaction_id)
) COMMENT='钱包签名前固定的链上交易消息及幂等信息。';
-- 唯一索引 uq_chain_intent_request：按 chain_intent_messages 表的 actor_id, idempotency_key 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_chain_intent_request ON chain_intent_messages (actor_id, idempotency_key);
-- 查询索引 idx_chain_intent_version：按 chain_intent_messages 表的 task_version_id 查找记录。
CREATE INDEX idx_chain_intent_version ON chain_intent_messages (task_version_id);
