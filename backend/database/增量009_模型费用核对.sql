-- MySQL：逐笔保存管理员核对的账单与计价依据摘要；不写 Key，不使用外键。
-- 旧预留额永远保留，预算表的 amount 在核对后改为实际占用额度。
CREATE TABLE model_cost_reconciliations (
    reconciliation_id VARCHAR(128) NOT NULL COMMENT '本次费用核对的唯一标识，由应用生成。',
    call_id VARCHAR(128) NOT NULL COMMENT '被核对的模型调用；每次调用只允许最终核对一次，由唯一索引保证。',
    task_id VARCHAR(128) NOT NULL COMMENT '调用和预算共同所属任务，由应用在持有任务锁时校验，不使用外键。',
    original_reserved_amount DECIMAL(38,18) NOT NULL COMMENT '核对前预留的最小计费单位金额，核对后保留用于审计。',
    actual_cost DECIMAL(38,18) NOT NULL COMMENT '管理员确认的实际费用，最小计费单位整数；允许超过原预留，零必须明确提交。',
    currency_code VARCHAR(64) NOT NULL COMMENT '核对使用的单位；当前固定为 platform_units，不代表链上付款。',
    evidence_sha256 VARCHAR(64) NOT NULL COMMENT '账单或无扣费证明的 SHA-256 小写十六进制摘要；原件由管理员保存，不写凭证正文。',
    pricing_sha256 VARCHAR(64) NOT NULL COMMENT '计价和单位换算依据的 SHA-256 摘要；本入口不自动验证供应商费用。',
    actor_id VARCHAR(128) NOT NULL COMMENT '认证后实际提交核对的管理员身份，不能由请求正文指定。',
    request_hash VARCHAR(64) NOT NULL COMMENT '调用标识与核对正文的 SHA-256 摘要，用于追溯幂等提交内容。',
    created_at TIMESTAMP NOT NULL COMMENT '费用核对成功提交的时间，按 UTC 保存。',
    -- 主键定位核对记录；关联一致性由应用事务保证。
    PRIMARY KEY (reconciliation_id)
) COMMENT='模型调用的最终人工费用核对凭据，保留原预留和证据摘要，不伪造模型执行结果。';
-- 一笔调用只允许一份最终核对记录，防止换幂等键重复改账。
CREATE UNIQUE INDEX uq_model_reconciliation_call ON model_cost_reconciliations (call_id);
-- 按任务查询审计证据。
CREATE INDEX idx_model_reconciliation_task ON model_cost_reconciliations (task_id, created_at);
