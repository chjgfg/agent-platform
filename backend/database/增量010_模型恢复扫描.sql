-- MySQL：worker 按在途状态和开始时间寻找遗留调用；恢复不自动重发或释放费用。
-- 不改写旧版建表脚本。索引字段为状态、开始时间、调用标识；不增加外键。
CREATE INDEX idx_model_calls_recovery ON model_calls (status, started_at, call_id);
