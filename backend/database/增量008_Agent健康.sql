-- 目标：MySQL 8.0+；本增量用独立表保存 Agent 健康探测结果，不改写已经执行的旧迁移。
-- 一行对应一个 Agent，当前版本变化时更新 agent_version_id；不保存探测响应正文，也不使用外键。
CREATE TABLE agent_health_status (
    health_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_version_id VARCHAR(128) COMMENT '本次探测所对应的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。',
    status VARCHAR(32) NOT NULL COMMENT '最近一次探测状态；允许值为 unknown、healthy 或 unhealthy，由应用状态机定义。',
    checked_endpoint VARCHAR(2048) NOT NULL COMMENT '本次探测实际请求的 endpoint；不得包含凭证。',
    last_probe_at TIMESTAMP NOT NULL COMMENT '最近一次健康探测开始并得到结果的时间，统一按 UTC 保存。',
    last_success_at TIMESTAMP COMMENT '最近一次收到 HTTP 2xx 响应的时间；从未成功时为空。',
    latency_ms BIGINT COMMENT '最近一次探测从发起请求到收到响应头的耗时，单位为毫秒。',
    http_status INTEGER COMMENT '最近一次探测收到的 HTTP 状态码；网络失败时为空。',
    consecutive_failures INTEGER NOT NULL COMMENT '从最近一次成功后连续失败的次数，由应用在事务内递增或清零。',
    error_code VARCHAR(64) COMMENT '最近一次失败的稳定错误代码，例如 timeout、network_error 或 http_error。',
    error_message TEXT COMMENT '面向运维人员的脱敏失败说明；不保存响应正文、令牌或请求凭证。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (health_id)
) COMMENT='Agent endpoint 健康探测的最近结果和失败计数。';
-- 唯一索引 uq_agent_health_agent：每个 Agent 只保留一条当前健康状态记录。
CREATE UNIQUE INDEX uq_agent_health_agent ON agent_health_status (agent_id);
-- 查询索引 idx_agent_health_status：按健康状态筛选可调度或待处理的 Agent。
CREATE INDEX idx_agent_health_status ON agent_health_status (status, updated_at);
