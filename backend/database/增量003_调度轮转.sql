-- 目标：MySQL 8.0+；本增量中的表和字段 COMMENT 直接写在建表语句中。
-- 调度器为暂时无法推进的任务留一个下次检查时间，避免最早任务阻塞整个队列。
-- 使用通用类型；不加外键，不改写初始迁移。
CREATE TABLE task_dispatch_state (
    task_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    next_check_at TIMESTAMP NOT NULL COMMENT '调度器下次重新检查该任务的时间。',
    last_reason VARCHAR(64) NOT NULL COMMENT '记录最近一次原因，具体取值由所属业务对象及应用校验规则确定。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_id)
) COMMENT='任务下次调度检查时间和暂缓原因。';
-- 查询索引 idx_dispatch_next_check：按 task_dispatch_state 表的 next_check_at 查找记录。
CREATE INDEX idx_dispatch_next_check ON task_dispatch_state (next_check_at);
