-- 目标：MySQL 8.0+；本增量中的表和字段 COMMENT 直接写在建表语句中。
-- 钱包登录挑战与登录限流；不修改已执行迁移，不使用外键。
-- 钱包地址区分大小写：应用通过 network + 地址的 SHA-256 派生身份 ID，
-- 再逐字核对保存的地址，不能依赖数据库默认字符串排序规则判断钱包身份。
CREATE TABLE wallet_login_challenges (
    challenge_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    network VARCHAR(64) NOT NULL COMMENT '记录网络，具体取值由所属业务对象及应用校验规则确定。',
    wallet_address VARCHAR(255) NOT NULL COMMENT '记录钱包地址，具体取值由所属业务对象及应用校验规则确定。',
    origin VARCHAR(512) NOT NULL COMMENT '记录来源，具体取值由所属业务对象及应用校验规则确定。',
    message_text TEXT NOT NULL COMMENT '保存消息的可读说明或序列化文本，由应用负责格式校验。',
    expires_at TIMESTAMP NOT NULL COMMENT '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。',
    consumed_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (challenge_id)
) COMMENT='钱包登录的一次性签名挑战。';

-- 查询索引 idx_login_challenge_expiry：按 wallet_login_challenges 表的 expires_at 查找记录。
CREATE INDEX idx_login_challenge_expiry ON wallet_login_challenges (expires_at);

CREATE TABLE authentication_rate_buckets (
    bucket_id VARCHAR(64) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    request_count INTEGER NOT NULL COMMENT '记录请求数量；由应用在更新时检查范围和并发一致性。',
    expires_at TIMESTAMP NOT NULL COMMENT '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (bucket_id)
) COMMENT='登录请求的持久化限流计数桶。';

-- 查询索引 idx_auth_bucket_expiry：按 authentication_rate_buckets 表的 expires_at 查找记录。
CREATE INDEX idx_auth_bucket_expiry ON authentication_rate_buckets (expires_at);
