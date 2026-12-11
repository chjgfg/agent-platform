-- 目标：MySQL 8.0+；本增量中的表和字段 COMMENT 直接写在建表语句中。
-- Agent 领取时冻结业务输入；不保存模型令牌、文件授权 URL 或供应商密钥。
-- 与 execution_runs.input_hash 及 Running 状态在同一事务写入，无外键。
CREATE TABLE execution_input_snapshots (
    execution_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    platform_domain VARCHAR(255) NOT NULL COMMENT '记录平台domain，具体取值由所属业务对象及应用校验规则确定。',
    input_sha256 VARCHAR(64) NOT NULL COMMENT '执行输入内容或清单的 SHA-256 摘要，用于完整性核对。',
    manifest_text TEXT NOT NULL COMMENT '保存清单的可读说明或序列化文本，由应用负责格式校验。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (execution_id)
) COMMENT='某次执行领取时冻结的输入清单和摘要。';

-- 查询索引 idx_execution_input_hash：按 execution_input_snapshots 表的 input_sha256 查找记录。
CREATE INDEX idx_execution_input_hash ON execution_input_snapshots (input_sha256);
