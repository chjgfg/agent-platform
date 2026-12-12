-- 独立配置行同时协调各进程调用登记；不使用外键或修改旧迁移摘要。
CREATE TABLE model_channel_limits (
    channel_id VARCHAR(128) NOT NULL COMMENT '所属模型渠道标识，也是调用登记的事务锁键；后端核对渠道存在。',
    max_in_flight INTEGER NOT NULL COMMENT '本地未结束 pending 调用意图上限，取值 1 至 128；默认 4。',
    requests_per_minute INTEGER NOT NULL COMMENT '滚动六十秒调用意图登记上限，取值 1 至 100000；默认 60。',
    revision VARCHAR(128) NOT NULL COMMENT '配置版本；首次物化为 default，管理员保存生成新版本以拒绝旧表单。',
    updated_at TIMESTAMP NOT NULL COMMENT '配置物化或成功修改时间，统一使用 UTC。',
    PRIMARY KEY (channel_id)
) COMMENT='模型渠道共享并发与速率配置，任务执行和草稿规划共用额度。';

-- 当前在途检查按渠道、状态和结束时间定位，不扫描全账本。
CREATE INDEX idx_model_call_channel_pending ON model_calls (channel_id, status, finished_at, call_id);
-- 滚动窗口按渠道与创建时间定位，失败意图仍计入窗口。
CREATE INDEX idx_model_call_channel_window ON model_calls (channel_id, created_at, call_id);
