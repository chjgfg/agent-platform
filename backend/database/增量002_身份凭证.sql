-- 目标：MySQL 8.0+；本增量中的表和字段 COMMENT 直接写在建表语句中。
-- 应用级 Agent API 凭证。只存 SHA-256 摘要，原令牌只在签发时返回。
-- 不使用外键，引用完整性由应用事务检查；不改写已经登记的初始迁移。
CREATE TABLE agent_api_tokens (
    token_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    token_digest VARCHAR(64) NOT NULL COMMENT '访问令牌的单向摘要；原令牌不保存在数据库。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    expires_at TIMESTAMP NOT NULL COMMENT '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。',
    revoked_at TIMESTAMP COMMENT '授权或凭证被撤销的时间；为空表示尚未撤销。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (token_id)
) COMMENT='Agent API 访问令牌摘要和有效期。';
-- 唯一索引 uq_agent_token_digest：按 agent_api_tokens 表的 token_digest 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_agent_token_digest ON agent_api_tokens (token_digest);
-- 查询索引 idx_agent_tokens_agent：按 agent_api_tokens 表的 agent_id, status 查找记录。
CREATE INDEX idx_agent_tokens_agent ON agent_api_tokens (agent_id, status);
