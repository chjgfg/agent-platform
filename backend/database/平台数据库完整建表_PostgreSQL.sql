-- Agent Platform 平台数据库完整建表 SQL（PostgreSQL）
-- 版本：1；适用于 PostgreSQL 12+。
-- 本文件一次创建 46 张业务表、69 个索引，并写入全部表/字段 COMMENT。
-- 不使用外键；ID 由应用生成；请在空的目标 schema 中执行。
BEGIN;

-- 来源增量：平台数据库建表.sql
-- Agent Platform 平台数据库建表 SQL
-- 版本：0.2；日期：2026-12-10
-- 约束：无外键；ID 由应用生成；JSON/数组使用 TEXT；状态使用 VARCHAR。
-- 本文件只负责建表和普通索引，不连接现有数据库，不删除数据。
-- 每条 CREATE TABLE / CREATE INDEX 只应在对应迁移中执行一次。

CREATE TABLE users (
    user_id VARCHAR(128) NOT NULL,
    display_name VARCHAR(255) NOT NULL,
    email VARCHAR(320),
    status VARCHAR(32) NOT NULL,
    metadata_text TEXT,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (user_id)
);

CREATE TABLE organizations (
    organization_id VARCHAR(128) NOT NULL,
    name VARCHAR(255) NOT NULL,
    owner_user_id VARCHAR(128) NOT NULL,
    status VARCHAR(32) NOT NULL,
    metadata_text TEXT,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (organization_id)
);

CREATE TABLE organization_members (
    membership_id VARCHAR(128) NOT NULL,
    organization_id VARCHAR(128) NOT NULL,
    user_id VARCHAR(128) NOT NULL,
    role_code VARCHAR(64) NOT NULL,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (membership_id)
);

CREATE TABLE user_sessions (
    session_id VARCHAR(128) NOT NULL,
    user_id VARCHAR(128) NOT NULL,
    session_hash VARCHAR(255) NOT NULL,
    expires_at TIMESTAMP NOT NULL,
    revoked_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    last_seen_at TIMESTAMP,
    metadata_text TEXT,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (session_id)
);

CREATE TABLE wallet_identities (
    wallet_identity_id VARCHAR(128) NOT NULL,
    user_id VARCHAR(128) NOT NULL,
    network VARCHAR(64) NOT NULL,
    wallet_address VARCHAR(255) NOT NULL,
    display_label VARCHAR(255),
    status VARCHAR(32) NOT NULL,
    verified_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (wallet_identity_id)
);

CREATE TABLE agents (
    agent_id VARCHAR(128) NOT NULL,
    organization_id VARCHAR(128),
    operator_user_id VARCHAR(128),
    name VARCHAR(255) NOT NULL,
    description TEXT,
    endpoint VARCHAR(2048) NOT NULL,
    public_key TEXT NOT NULL,
    status VARCHAR(32) NOT NULL,
    current_version_id VARCHAR(128),
    max_concurrency INTEGER,
    privacy_policy_text TEXT,
    price_policy_text TEXT,
    metadata_text TEXT,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (agent_id)
);

CREATE TABLE agent_versions (
    agent_version_id VARCHAR(128) NOT NULL,
    agent_id VARCHAR(128) NOT NULL,
    version_label VARCHAR(128) NOT NULL,
    endpoint VARCHAR(2048) NOT NULL,
    public_key TEXT NOT NULL,
    capabilities_text TEXT,
    input_schema_text TEXT,
    output_schema_text TEXT,
    supported_tools_text TEXT,
    status VARCHAR(32) NOT NULL,
    released_at TIMESTAMP,
    retired_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (agent_version_id)
);

CREATE TABLE agent_capabilities (
    agent_capability_id VARCHAR(128) NOT NULL,
    agent_id VARCHAR(128) NOT NULL,
    agent_version_id VARCHAR(128),
    capability_key VARCHAR(255) NOT NULL,
    input_schema_text TEXT,
    output_schema_text TEXT,
    quality_signals_text TEXT,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (agent_capability_id)
);

CREATE TABLE agent_tools (
    agent_tool_id VARCHAR(128) NOT NULL,
    agent_id VARCHAR(128) NOT NULL,
    agent_version_id VARCHAR(128),
    tool_key VARCHAR(255) NOT NULL,
    permission_level VARCHAR(32) NOT NULL,
    input_schema_text TEXT,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (agent_tool_id)
);

CREATE TABLE model_channels (
    channel_id VARCHAR(128) NOT NULL,
    organization_id VARCHAR(128),
    name VARCHAR(255) NOT NULL,
    provider_name VARCHAR(255) NOT NULL,
    base_url VARCHAR(2048) NOT NULL,
    protocol_type VARCHAR(64) NOT NULL,
    status VARCHAR(32) NOT NULL,
    privacy_level VARCHAR(32) NOT NULL,
    allow_private_data INTEGER NOT NULL,
    region VARCHAR(128),
    rate_limit_text TEXT,
    pricing_text TEXT,
    health_status VARCHAR(32) NOT NULL,
    last_health_check_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (channel_id)
);

CREATE TABLE model_channel_models (
    channel_model_id VARCHAR(128) NOT NULL,
    channel_id VARCHAR(128) NOT NULL,
    model_name VARCHAR(255) NOT NULL,
    input_modalities_text TEXT,
    output_modalities_text TEXT,
    context_tokens INTEGER,
    max_output_tokens INTEGER,
    tool_calling INTEGER NOT NULL,
    structured_output INTEGER NOT NULL,
    pricing_text TEXT,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (channel_model_id)
);

CREATE TABLE model_credentials (
    credential_id VARCHAR(128) NOT NULL,
    channel_id VARCHAR(128) NOT NULL,
    secret_ref VARCHAR(1024),
    secret_ciphertext TEXT,
    key_fingerprint VARCHAR(255),
    key_version VARCHAR(128) NOT NULL,
    status VARCHAR(32) NOT NULL,
    valid_from TIMESTAMP,
    valid_until TIMESTAMP,
    last_tested_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    revoked_at TIMESTAMP,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (credential_id)
);

CREATE TABLE agent_model_policies (
    policy_id VARCHAR(128) NOT NULL,
    agent_id VARCHAR(128) NOT NULL,
    name VARCHAR(255) NOT NULL,
    selection_mode VARCHAR(64) NOT NULL,
    task_override_allowed INTEGER NOT NULL,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (policy_id)
);

CREATE TABLE agent_model_policy_candidates (
    candidate_id VARCHAR(128) NOT NULL,
    policy_id VARCHAR(128) NOT NULL,
    channel_id VARCHAR(128) NOT NULL,
    channel_model_id VARCHAR(128),
    model_name VARCHAR(255),
    priority_no INTEGER NOT NULL,
    max_cost_text VARCHAR(128),
    fallback_condition_text TEXT,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (candidate_id)
);

CREATE TABLE tasks (
    task_id VARCHAR(128) NOT NULL,
    organization_id VARCHAR(128),
    creator_user_id VARCHAR(128) NOT NULL,
    title VARCHAR(500) NOT NULL,
    status VARCHAR(32) NOT NULL,
    current_version_id VARCHAR(128),
    budget_total DECIMAL(38,18) NOT NULL,
    settlement_asset VARCHAR(255),
    deadline TIMESTAMP,
    acceptance_deadline TIMESTAMP,
    dispute_deadline TIMESTAMP,
    privacy_policy_text TEXT,
    metadata_text TEXT,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_id)
);

CREATE TABLE task_versions (
    task_version_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    goal_text TEXT NOT NULL,
    input_file_ids_text TEXT,
    output_requirements_text TEXT,
    plan_hash VARCHAR(255),
    budget_total DECIMAL(38,18) NOT NULL,
    settlement_asset VARCHAR(255),
    agent_count_limit INTEGER,
    deadline TIMESTAMP,
    acceptance_deadline TIMESTAMP,
    dispute_deadline TIMESTAMP,
    acceptance_policy_text TEXT,
    privacy_policy_text TEXT,
    cancellation_policy_text TEXT,
    terms_hash VARCHAR(255),
    status VARCHAR(32) NOT NULL,
    confirmed_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_version_id)
);

CREATE TABLE task_steps (
    step_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    step_key VARCHAR(255) NOT NULL,
    title VARCHAR(500) NOT NULL,
    description TEXT,
    capability_key VARCHAR(255),
    assigned_agent_id VARCHAR(128),
    assigned_agent_version_id VARCHAR(128),
    status VARCHAR(32) NOT NULL,
    sequence_no INTEGER,
    budget_limit DECIMAL(38,18),
    deadline TIMESTAMP,
    input_file_ids_text TEXT,
    output_requirements_text TEXT,
    metadata_text TEXT,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (step_id)
);

CREATE TABLE task_step_dependencies (
    dependency_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    step_id VARCHAR(128) NOT NULL,
    depends_on_step_id VARCHAR(128) NOT NULL,
    dependency_type VARCHAR(64) NOT NULL,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (dependency_id)
);

CREATE TABLE task_participants (
    participant_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    agent_id VARCHAR(128),
    agent_version_id VARCHAR(128),
    user_id VARCHAR(128),
    role_code VARCHAR(64) NOT NULL,
    payout_address VARCHAR(255),
    quoted_amount DECIMAL(38,18),
    status VARCHAR(32) NOT NULL,
    accepted_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (participant_id)
);

CREATE TABLE budget_reservations (
    reservation_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    step_id VARCHAR(128),
    execution_id VARCHAR(128),
    amount DECIMAL(38,18) NOT NULL,
    currency_code VARCHAR(64) NOT NULL,
    status VARCHAR(32) NOT NULL,
    reason_code VARCHAR(128) NOT NULL,
    expires_at TIMESTAMP,
    released_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (reservation_id)
);

CREATE TABLE execution_runs (
    execution_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    step_id VARCHAR(128) NOT NULL,
    agent_id VARCHAR(128) NOT NULL,
    agent_version_id VARCHAR(128) NOT NULL,
    attempt INTEGER NOT NULL,
    status VARCHAR(32) NOT NULL,
    lease_owner VARCHAR(255),
    lease_expires_at TIMESTAMP,
    input_hash VARCHAR(255),
    output_hash VARCHAR(255),
    started_at TIMESTAMP,
    finished_at TIMESTAMP,
    failure_code VARCHAR(128),
    failure_text TEXT,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (execution_id)
);

CREATE TABLE execution_checkpoints (
    checkpoint_id VARCHAR(128) NOT NULL,
    execution_id VARCHAR(128) NOT NULL,
    checkpoint_key VARCHAR(255) NOT NULL,
    checkpoint_data TEXT,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (checkpoint_id)
);

CREATE TABLE execution_events (
    execution_event_id VARCHAR(128) NOT NULL,
    execution_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    step_id VARCHAR(128) NOT NULL,
    event_type VARCHAR(128) NOT NULL,
    event_data TEXT,
    occurred_at TIMESTAMP NOT NULL,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (execution_event_id)
);

CREATE TABLE outbox_events (
    outbox_event_id VARCHAR(128) NOT NULL,
    event_type VARCHAR(128) NOT NULL,
    aggregate_type VARCHAR(128) NOT NULL,
    aggregate_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128),
    payload_text TEXT NOT NULL,
    status VARCHAR(32) NOT NULL,
    available_at TIMESTAMP NOT NULL,
    published_at TIMESTAMP,
    attempt_count INTEGER NOT NULL,
    last_error TEXT,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (outbox_event_id)
);

CREATE TABLE artifacts (
    artifact_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    step_id VARCHAR(128),
    execution_id VARCHAR(128),
    file_id VARCHAR(128) NOT NULL,
    artifact_type VARCHAR(128) NOT NULL,
    name VARCHAR(500),
    sha256 VARCHAR(255) NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (artifact_id)
);

CREATE TABLE task_artifacts (
    task_artifact_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    artifact_id VARCHAR(128) NOT NULL,
    relation_type VARCHAR(64) NOT NULL,
    step_id VARCHAR(128),
    access_scope_text TEXT,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_artifact_id)
);

CREATE TABLE reviews (
    review_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    reviewer_user_id VARCHAR(128),
    reviewer_wallet VARCHAR(255),
    review_type VARCHAR(64) NOT NULL,
    decision VARCHAR(64) NOT NULL,
    score_text TEXT,
    feedback_text TEXT,
    artifact_ids_text TEXT,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (review_id)
);

CREATE TABLE disputes (
    dispute_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    opened_by_user_id VARCHAR(128),
    opened_by_wallet VARCHAR(255),
    reason_code VARCHAR(128) NOT NULL,
    evidence_text TEXT,
    status VARCHAR(32) NOT NULL,
    resolution_text TEXT,
    resolved_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (dispute_id)
);

CREATE TABLE model_selections (
    selection_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128),
    step_id VARCHAR(128),
    execution_id VARCHAR(128),
    agent_id VARCHAR(128) NOT NULL,
    policy_id VARCHAR(128),
    channel_id VARCHAR(128) NOT NULL,
    channel_model_id VARCHAR(128),
    model_name VARCHAR(255) NOT NULL,
    credential_id VARCHAR(128),
    credential_version VARCHAR(128),
    selection_reason TEXT,
    privacy_check VARCHAR(32) NOT NULL,
    budget_check VARCHAR(32) NOT NULL,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (selection_id)
);

CREATE TABLE model_calls (
    call_id VARCHAR(128) NOT NULL,
    selection_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    step_id VARCHAR(128),
    execution_id VARCHAR(128),
    agent_id VARCHAR(128) NOT NULL,
    channel_id VARCHAR(128) NOT NULL,
    model_name VARCHAR(255) NOT NULL,
    request_id VARCHAR(128) NOT NULL,
    retry_of_call_id VARCHAR(128),
    status VARCHAR(32) NOT NULL,
    input_tokens BIGINT,
    output_tokens BIGINT,
    estimated_cost DECIMAL(38,18),
    actual_cost DECIMAL(38,18),
    usage_status VARCHAR(32) NOT NULL,
    error_code VARCHAR(128),
    error_text TEXT,
    started_at TIMESTAMP,
    finished_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (call_id)
);

CREATE TABLE settlement_transactions (
    settlement_transaction_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128),
    transaction_type VARCHAR(64) NOT NULL,
    network VARCHAR(64) NOT NULL,
    program_id VARCHAR(255),
    transaction_signature VARCHAR(255),
    amount DECIMAL(38,18),
    asset_mint VARCHAR(255),
    status VARCHAR(32) NOT NULL,
    intent_payload TEXT,
    confirmation_data TEXT,
    error_code VARCHAR(128),
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (settlement_transaction_id)
);

CREATE TABLE settlement_events (
    settlement_event_id VARCHAR(128) NOT NULL,
    settlement_transaction_id VARCHAR(128),
    task_id VARCHAR(128) NOT NULL,
    network VARCHAR(64) NOT NULL,
    event_type VARCHAR(128) NOT NULL,
    chain_slot BIGINT,
    transaction_signature VARCHAR(255),
    event_data TEXT,
    observed_at TIMESTAMP NOT NULL,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (settlement_event_id)
);

CREATE TABLE idempotency_keys (
    idempotency_id VARCHAR(128) NOT NULL,
    actor_id VARCHAR(128) NOT NULL,
    idempotency_key VARCHAR(255) NOT NULL,
    request_hash VARCHAR(255) NOT NULL,
    operation_code VARCHAR(128) NOT NULL,
    response_status VARCHAR(32) NOT NULL,
    response_body TEXT,
    created_at TIMESTAMP NOT NULL,
    expires_at TIMESTAMP,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (idempotency_id)
);

CREATE TABLE notifications (
    notification_id VARCHAR(128) NOT NULL,
    user_id VARCHAR(128),
    organization_id VARCHAR(128),
    task_id VARCHAR(128),
    notification_type VARCHAR(128) NOT NULL,
    title VARCHAR(500) NOT NULL,
    body_text TEXT,
    status VARCHAR(32) NOT NULL,
    delivered_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (notification_id)
);

CREATE TABLE audit_events (
    audit_event_id VARCHAR(128) NOT NULL,
    actor_id VARCHAR(128),
    actor_type VARCHAR(64),
    action_code VARCHAR(128) NOT NULL,
    resource_type VARCHAR(128) NOT NULL,
    resource_id VARCHAR(128) NOT NULL,
    request_id VARCHAR(128),
    task_id VARCHAR(128),
    details_text TEXT,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (audit_event_id)
);

-- 查询索引 idx_users_status：按 users 表的 status 查找记录。
CREATE INDEX idx_users_status ON users (status);
-- 查询索引 idx_org_members_org：按 organization_members 表的 organization_id 查找记录。
CREATE INDEX idx_org_members_org ON organization_members (organization_id);
-- 查询索引 idx_org_members_user：按 organization_members 表的 user_id 查找记录。
CREATE INDEX idx_org_members_user ON organization_members (user_id);
-- 查询索引 idx_sessions_user：按 user_sessions 表的 user_id 查找记录。
CREATE INDEX idx_sessions_user ON user_sessions (user_id);
-- 查询索引 idx_wallet_user：按 wallet_identities 表的 user_id 查找记录。
CREATE INDEX idx_wallet_user ON wallet_identities (user_id);
-- 查询索引 idx_agents_status：按 agents 表的 status 查找记录。
CREATE INDEX idx_agents_status ON agents (status);
-- 查询索引 idx_agent_versions_agent：按 agent_versions 表的 agent_id 查找记录。
CREATE INDEX idx_agent_versions_agent ON agent_versions (agent_id);
-- 查询索引 idx_agent_capabilities_key：按 agent_capabilities 表的 capability_key 查找记录。
CREATE INDEX idx_agent_capabilities_key ON agent_capabilities (capability_key);
-- 查询索引 idx_channels_status：按 model_channels 表的 status 查找记录。
CREATE INDEX idx_channels_status ON model_channels (status);
-- 查询索引 idx_channel_models_channel：按 model_channel_models 表的 channel_id 查找记录。
CREATE INDEX idx_channel_models_channel ON model_channel_models (channel_id);
-- 查询索引 idx_credentials_channel：按 model_credentials 表的 channel_id 查找记录。
CREATE INDEX idx_credentials_channel ON model_credentials (channel_id);
-- 查询索引 idx_policy_agent：按 agent_model_policies 表的 agent_id 查找记录。
CREATE INDEX idx_policy_agent ON agent_model_policies (agent_id);
-- 查询索引 idx_candidates_policy：按 agent_model_policy_candidates 表的 policy_id 查找记录。
CREATE INDEX idx_candidates_policy ON agent_model_policy_candidates (policy_id);
-- 查询索引 idx_tasks_creator：按 tasks 表的 creator_user_id 查找记录。
CREATE INDEX idx_tasks_creator ON tasks (creator_user_id);
-- 查询索引 idx_tasks_status：按 tasks 表的 status 查找记录。
CREATE INDEX idx_tasks_status ON tasks (status);
-- 查询索引 idx_task_versions_task：按 task_versions 表的 task_id 查找记录。
CREATE INDEX idx_task_versions_task ON task_versions (task_id);
-- 查询索引 idx_steps_task：按 task_steps 表的 task_id 查找记录。
CREATE INDEX idx_steps_task ON task_steps (task_id);
-- 查询索引 idx_step_deps_step：按 task_step_dependencies 表的 step_id 查找记录。
CREATE INDEX idx_step_deps_step ON task_step_dependencies (step_id);
-- 查询索引 idx_participants_task：按 task_participants 表的 task_id 查找记录。
CREATE INDEX idx_participants_task ON task_participants (task_id);
-- 查询索引 idx_reservations_task：按 budget_reservations 表的 task_id 查找记录。
CREATE INDEX idx_reservations_task ON budget_reservations (task_id);
-- 查询索引 idx_runs_task：按 execution_runs 表的 task_id 查找记录。
CREATE INDEX idx_runs_task ON execution_runs (task_id);
-- 查询索引 idx_runs_status：按 execution_runs 表的 status 查找记录。
CREATE INDEX idx_runs_status ON execution_runs (status);
-- 查询索引 idx_checkpoints_execution：按 execution_checkpoints 表的 execution_id 查找记录。
CREATE INDEX idx_checkpoints_execution ON execution_checkpoints (execution_id);
-- 查询索引 idx_execution_events_execution：按 execution_events 表的 execution_id 查找记录。
CREATE INDEX idx_execution_events_execution ON execution_events (execution_id);
-- 查询索引 idx_outbox_status_time：按 outbox_events 表的 status, available_at 查找记录。
CREATE INDEX idx_outbox_status_time ON outbox_events (status, available_at);
-- 查询索引 idx_artifacts_task：按 artifacts 表的 task_id 查找记录。
CREATE INDEX idx_artifacts_task ON artifacts (task_id);
-- 查询索引 idx_task_artifacts_task：按 task_artifacts 表的 task_id 查找记录。
CREATE INDEX idx_task_artifacts_task ON task_artifacts (task_id);
-- 查询索引 idx_reviews_task：按 reviews 表的 task_id 查找记录。
CREATE INDEX idx_reviews_task ON reviews (task_id);
-- 查询索引 idx_disputes_task：按 disputes 表的 task_id 查找记录。
CREATE INDEX idx_disputes_task ON disputes (task_id);
-- 查询索引 idx_selections_task：按 model_selections 表的 task_id 查找记录。
CREATE INDEX idx_selections_task ON model_selections (task_id);
-- 查询索引 idx_calls_task：按 model_calls 表的 task_id 查找记录。
CREATE INDEX idx_calls_task ON model_calls (task_id);
-- 查询索引 idx_calls_request：按 model_calls 表的 request_id 查找记录。
CREATE INDEX idx_calls_request ON model_calls (request_id);
-- 查询索引 idx_settlement_task：按 settlement_transactions 表的 task_id 查找记录。
CREATE INDEX idx_settlement_task ON settlement_transactions (task_id);
-- 查询索引 idx_settlement_events_task：按 settlement_events 表的 task_id 查找记录。
CREATE INDEX idx_settlement_events_task ON settlement_events (task_id);
-- 查询索引 idx_idempotency_actor_key：按 idempotency_keys 表的 actor_id, idempotency_key 查找记录。
CREATE INDEX idx_idempotency_actor_key ON idempotency_keys (actor_id, idempotency_key);
-- 查询索引 idx_notifications_user：按 notifications 表的 user_id 查找记录。
CREATE INDEX idx_notifications_user ON notifications (user_id);
-- 查询索引 idx_audit_resource：按 audit_events 表的 resource_type, resource_id 查找记录。
CREATE INDEX idx_audit_resource ON audit_events (resource_type, resource_id);
-- 查询索引 idx_audit_task：按 audit_events 表的 task_id 查找记录。
CREATE INDEX idx_audit_task ON audit_events (task_id);


-- 唯一索引用于阻止重复身份、版本、步骤依赖、调用和幂等请求。
-- 唯一索引 uq_session_hash：按 user_sessions 表的 session_hash 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_session_hash ON user_sessions (session_hash);
-- 唯一索引 uq_wallet_network_address：按 wallet_identities 表的 network, wallet_address 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_wallet_network_address ON wallet_identities (network, wallet_address);
-- 唯一索引 uq_org_member：按 organization_members 表的 organization_id, user_id 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_org_member ON organization_members (organization_id, user_id);
-- 唯一索引 uq_agent_capability_version：按 agent_capabilities 表的 agent_version_id, capability_key 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_agent_capability_version ON agent_capabilities (agent_version_id, capability_key);
-- 唯一索引 uq_agent_tool_version：按 agent_tools 表的 agent_version_id, tool_key 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_agent_tool_version ON agent_tools (agent_version_id, tool_key);
-- 唯一索引 uq_channel_model_name：按 model_channel_models 表的 channel_id, model_name 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_channel_model_name ON model_channel_models (channel_id, model_name);
-- 唯一索引 uq_credential_channel_version：按 model_credentials 表的 channel_id, key_version 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_credential_channel_version ON model_credentials (channel_id, key_version);
-- 唯一索引 uq_policy_candidate_priority：按 agent_model_policy_candidates 表的 policy_id, priority_no 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_policy_candidate_priority ON agent_model_policy_candidates (policy_id, priority_no);
-- 唯一索引 uq_task_version_number：按 task_versions 表的 task_id, version_no 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_task_version_number ON task_versions (task_id, version_no);
-- 唯一索引 uq_task_step_key：按 task_steps 表的 task_version_id, step_key 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_task_step_key ON task_steps (task_version_id, step_key);
-- 唯一索引 uq_step_dependency：按 task_step_dependencies 表的 task_version_id, step_id, depends_on_step_id 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_step_dependency ON task_step_dependencies (task_version_id, step_id, depends_on_step_id);
-- 唯一索引 uq_execution_attempt：按 execution_runs 表的 step_id, attempt 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_execution_attempt ON execution_runs (step_id, attempt);
-- 唯一索引 uq_model_call_request：按 model_calls 表的 request_id 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_model_call_request ON model_calls (request_id);
-- 唯一索引 uq_settlement_signature：按 settlement_transactions 表的 transaction_signature 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_settlement_signature ON settlement_transactions (transaction_signature);
-- 唯一索引 uq_idempotency_actor_key：按 idempotency_keys 表的 actor_id, idempotency_key 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_idempotency_actor_key ON idempotency_keys (actor_id, idempotency_key);

-- 来源增量：增量002_身份凭证.sql
-- 应用级 Agent API 凭证。只存 SHA-256 摘要，原令牌只在签发时返回。
-- 不使用外键，引用完整性由应用事务检查；不改写已经登记的初始迁移。
CREATE TABLE agent_api_tokens (
    token_id VARCHAR(128) NOT NULL,
    agent_id VARCHAR(128) NOT NULL,
    token_digest VARCHAR(64) NOT NULL,
    status VARCHAR(32) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    expires_at TIMESTAMP NOT NULL,
    revoked_at TIMESTAMP,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (token_id)
);
-- 唯一索引 uq_agent_token_digest：按 agent_api_tokens 表的 token_digest 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_agent_token_digest ON agent_api_tokens (token_digest);
-- 查询索引 idx_agent_tokens_agent：按 agent_api_tokens 表的 agent_id, status 查找记录。
CREATE INDEX idx_agent_tokens_agent ON agent_api_tokens (agent_id, status);

-- 来源增量：增量003_调度轮转.sql
-- 调度器为暂时无法推进的任务留一个下次检查时间，避免最早任务阻塞整个队列。
-- 使用通用类型；不加外键，不改写初始迁移。
CREATE TABLE task_dispatch_state (
    task_id VARCHAR(128) NOT NULL,
    next_check_at TIMESTAMP NOT NULL,
    last_reason VARCHAR(64) NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_id)
);
-- 查询索引 idx_dispatch_next_check：按 task_dispatch_state 表的 next_check_at 查找记录。
CREATE INDEX idx_dispatch_next_check ON task_dispatch_state (next_check_at);

-- 来源增量：增量004_钱包登录.sql
-- 钱包登录挑战与登录限流；不修改已执行迁移，不使用外键。
-- 钱包地址区分大小写：应用通过 network + 地址的 SHA-256 派生身份 ID，
-- 再逐字核对保存的地址，不能依赖数据库默认字符串排序规则判断钱包身份。
CREATE TABLE wallet_login_challenges (
    challenge_id VARCHAR(128) NOT NULL,
    network VARCHAR(64) NOT NULL,
    wallet_address VARCHAR(255) NOT NULL,
    origin VARCHAR(512) NOT NULL,
    message_text TEXT NOT NULL,
    expires_at TIMESTAMP NOT NULL,
    consumed_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (challenge_id)
);

-- 查询索引 idx_login_challenge_expiry：按 wallet_login_challenges 表的 expires_at 查找记录。
CREATE INDEX idx_login_challenge_expiry ON wallet_login_challenges (expires_at);

CREATE TABLE authentication_rate_buckets (
    bucket_id VARCHAR(64) NOT NULL,
    request_count INTEGER NOT NULL,
    expires_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (bucket_id)
);

-- 查询索引 idx_auth_bucket_expiry：按 authentication_rate_buckets 表的 expires_at 查找记录。
CREATE INDEX idx_auth_bucket_expiry ON authentication_rate_buckets (expires_at);

-- 来源增量：增量005_执行输入快照.sql
-- Agent 领取时冻结业务输入；不保存模型令牌、文件授权 URL 或供应商密钥。
-- 与 execution_runs.input_hash 及 Running 状态在同一事务写入，无外键。
CREATE TABLE execution_input_snapshots (
    execution_id VARCHAR(128) NOT NULL,
    platform_domain VARCHAR(255) NOT NULL,
    input_sha256 VARCHAR(64) NOT NULL,
    manifest_text TEXT NOT NULL,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (execution_id)
);

-- 查询索引 idx_execution_input_hash：按 execution_input_snapshots 表的 input_sha256 查找记录。
CREATE INDEX idx_execution_input_hash ON execution_input_snapshots (input_sha256);

-- 来源增量：增量006_链上资金.sql
-- 已发布约定的资金条款只写一次。平台预算与 Token 最小单位金额分别记账。
-- 不含外键；业务事务负责检查任务、步骤、Agent 版本和已验证钱包的关联。
CREATE TABLE task_chain_bindings (
    task_version_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    binding_sha256 VARCHAR(64) NOT NULL,
    binding_text TEXT NOT NULL,
    next_sync_at TIMESTAMP NOT NULL,
    last_sync_error VARCHAR(128),
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_version_id)
);
-- 查询索引 idx_chain_binding_task：按 task_chain_bindings 表的 task_id 查找记录。
CREATE INDEX idx_chain_binding_task ON task_chain_bindings (task_id);
-- 查询索引 idx_chain_binding_sync：按 task_chain_bindings 表的 next_sync_at 查找记录。
CREATE INDEX idx_chain_binding_sync ON task_chain_bindings (next_sync_at);

-- 一个里程碑可以对应多个步骤，步骤的执行身份与收款主体随条款冻结。
CREATE TABLE chain_step_bindings (
    step_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    milestone_index INTEGER NOT NULL,
    agent_id VARCHAR(128) NOT NULL,
    agent_version_id VARCHAR(128) NOT NULL,
    beneficiary VARCHAR(255) NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (step_id)
);
-- 查询索引 idx_chain_step_version：按 chain_step_bindings 表的 task_version_id 查找记录。
CREATE INDEX idx_chain_step_version ON chain_step_bindings (task_version_id);

-- 这里只是可重建投影，不能把链下任务完成当成已付款。
CREATE TABLE chain_projections (
    task_version_id VARCHAR(128) NOT NULL,
    chain_slot BIGINT NOT NULL,
    chain_status VARCHAR(32) NOT NULL,
    execution_allowed INTEGER NOT NULL,
    execution_deadline BIGINT NOT NULL,
    evidence_text TEXT NOT NULL,
    verified_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_version_id)
);
-- 查询索引 idx_chain_projection_time：按 chain_projections 表的 verified_at 查找记录。
CREATE INDEX idx_chain_projection_time ON chain_projections (verified_at);

-- 每个交易意图固定完整消息，不允许钱包替换收款人、程序或 blockhash。
-- 签名提交后即使 RPC 超时也不能丢掉签名，后续只能查询同一交易。
CREATE TABLE chain_intent_messages (
    settlement_transaction_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    actor_id VARCHAR(128) NOT NULL,
    idempotency_key VARCHAR(255) NOT NULL,
    request_sha256 VARCHAR(64) NOT NULL,
    signer_address VARCHAR(255) NOT NULL,
    message_base64 TEXT NOT NULL,
    unsigned_transaction_base64 TEXT NOT NULL,
    last_valid_block_height VARCHAR(64) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (settlement_transaction_id)
);
-- 唯一索引 uq_chain_intent_request：按 chain_intent_messages 表的 actor_id, idempotency_key 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX uq_chain_intent_request ON chain_intent_messages (actor_id, idempotency_key);
-- 查询索引 idx_chain_intent_version：按 chain_intent_messages 表的 task_version_id 查找记录。
CREATE INDEX idx_chain_intent_version ON chain_intent_messages (task_version_id);

-- 来源增量：增量007_组织邀请.sql
-- 邀请绑定已经注册的平台用户。收件人本人确认后才能获得组织权限。
-- 不发送邮件、不保存邀请口令、不使用外键。
CREATE TABLE organization_invitations (
    invitation_id VARCHAR(128) NOT NULL,
    organization_id VARCHAR(128) NOT NULL,
    inviter_user_id VARCHAR(128) NOT NULL,
    recipient_user_id VARCHAR(128) NOT NULL,
    role_code VARCHAR(64) NOT NULL,
    status VARCHAR(32) NOT NULL,
    expires_at TIMESTAMP NOT NULL,
    accepted_at TIMESTAMP,
    revoked_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (invitation_id)
);
-- 查询索引 idx_invitation_recipient：按 organization_invitations 表的 recipient_user_id, status 查找记录。
CREATE INDEX idx_invitation_recipient ON organization_invitations (recipient_user_id, status);
-- 查询索引 idx_invitation_organization：按 organization_invitations 表的 organization_id, status 查找记录。
CREATE INDEX idx_invitation_organization ON organization_invitations (organization_id, status);

-- COMMENT ON 是 PostgreSQL 的原生对象注释语句。
COMMENT ON TABLE users IS '平台用户身份与基础资料。';
COMMENT ON TABLE organizations IS '平台组织及其所有者和状态。';
COMMENT ON TABLE organization_members IS '组织成员及成员角色。';
COMMENT ON TABLE user_sessions IS '登录会话摘要和有效期。';
COMMENT ON TABLE wallet_identities IS '用户绑定并验证的钱包身份。';
COMMENT ON TABLE agents IS 'Agent 服务主体及当前发布版本。';
COMMENT ON TABLE agent_versions IS 'Agent 每次发布的不可变版本信息。';
COMMENT ON TABLE agent_capabilities IS 'Agent 版本提供的任务能力。';
COMMENT ON TABLE agent_tools IS 'Agent 版本可使用的工具及授权等级。';
COMMENT ON TABLE model_channels IS '官网或中转站模型 API 渠道配置。';
COMMENT ON TABLE model_channel_models IS '模型渠道提供的具体模型与能力。';
COMMENT ON TABLE model_credentials IS '模型渠道凭证的密文引用和轮换信息。';
COMMENT ON TABLE agent_model_policies IS 'Agent 选择模型渠道的策略。';
COMMENT ON TABLE agent_model_policy_candidates IS '模型策略中的候选渠道、优先级和备用规则。';
COMMENT ON TABLE tasks IS '任务主体及当前有效约定版本。';
COMMENT ON TABLE task_versions IS '任务目标、预算、期限和规则的历史版本。';
COMMENT ON TABLE task_steps IS '任务计划中的执行步骤及分配状态。';
COMMENT ON TABLE task_step_dependencies IS '任务步骤之间的前置依赖关系。';
COMMENT ON TABLE task_participants IS '任务参与者、角色和报价记录。';
COMMENT ON TABLE budget_reservations IS '执行期间的预算预留及释放记录。';
COMMENT ON TABLE execution_runs IS '每次 Agent 执行尝试和租约状态。';
COMMENT ON TABLE execution_checkpoints IS 'Agent 执行过程保存的恢复检查点。';
COMMENT ON TABLE execution_events IS '执行过程产生的状态和业务事件。';
COMMENT ON TABLE outbox_events IS '等待投递到外部服务的可靠事件。';
COMMENT ON TABLE artifacts IS 'Agent 提交的任务交付物索引。';
COMMENT ON TABLE task_artifacts IS '交付物与任务约定版本的关联及访问范围。';
COMMENT ON TABLE reviews IS '任务交付物的验收、评分和反馈。';
COMMENT ON TABLE disputes IS '任务资金或交付争议及处理结果。';
COMMENT ON TABLE model_selections IS '一次模型调用所选策略、渠道和凭证版本。';
COMMENT ON TABLE model_calls IS '模型请求、用量、费用和结果记录。';
COMMENT ON TABLE settlement_transactions IS '链上结算交易及最终确认状态。';
COMMENT ON TABLE settlement_events IS '从链上观察到的结算事件记录。';
COMMENT ON TABLE idempotency_keys IS '写操作幂等键及首次响应快照。';
COMMENT ON TABLE notifications IS '发给用户或组织的站内通知。';
COMMENT ON TABLE audit_events IS '操作者对平台资源执行的审计事件。';
COMMENT ON TABLE agent_api_tokens IS 'Agent API 访问令牌摘要和有效期。';
COMMENT ON TABLE task_dispatch_state IS '任务下次调度检查时间和暂缓原因。';
COMMENT ON TABLE wallet_login_challenges IS '钱包登录的一次性签名挑战。';
COMMENT ON TABLE authentication_rate_buckets IS '登录请求的持久化限流计数桶。';
COMMENT ON TABLE execution_input_snapshots IS '某次执行领取时冻结的输入清单和摘要。';
COMMENT ON TABLE task_chain_bindings IS '任务版本不可变的链上资金条款和同步状态。';
COMMENT ON TABLE chain_step_bindings IS '任务步骤到链上里程碑、Agent 版本及收款人的绑定。';
COMMENT ON TABLE chain_projections IS '经链上证据核验后可重建的资金和执行权限投影。';
COMMENT ON TABLE chain_intent_messages IS '钱包签名前固定的链上交易消息及幂等信息。';
COMMENT ON TABLE organization_invitations IS '组织邀请对象、角色、状态和有效期限。';
COMMENT ON COLUMN users.user_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN users.display_name IS '记录显示名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN users.email IS '记录邮箱，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN users.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN users.metadata_text IS '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。';
COMMENT ON COLUMN users.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN users.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN users.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN organizations.organization_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN organizations.name IS '记录名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN organizations.owner_user_id IS '关联的所有者用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN organizations.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN organizations.metadata_text IS '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。';
COMMENT ON COLUMN organizations.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN organizations.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN organizations.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN organization_members.membership_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN organization_members.organization_id IS '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN organization_members.user_id IS '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN organization_members.role_code IS '记录角色代码，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN organization_members.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN organization_members.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN organization_members.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN user_sessions.session_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN user_sessions.user_id IS '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN user_sessions.session_hash IS '登录会话令牌的单向摘要；原令牌不保存在数据库。';
COMMENT ON COLUMN user_sessions.expires_at IS '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。';
COMMENT ON COLUMN user_sessions.revoked_at IS '授权或凭证被撤销的时间；为空表示尚未撤销。';
COMMENT ON COLUMN user_sessions.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN user_sessions.last_seen_at IS '会话最近一次被确认使用的时间。';
COMMENT ON COLUMN user_sessions.metadata_text IS '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。';
COMMENT ON COLUMN wallet_identities.wallet_identity_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN wallet_identities.user_id IS '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN wallet_identities.network IS '记录网络，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN wallet_identities.wallet_address IS '记录钱包地址，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN wallet_identities.display_label IS '记录显示标签，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN wallet_identities.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN wallet_identities.verified_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN wallet_identities.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN wallet_identities.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN agents.agent_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN agents.organization_id IS '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agents.operator_user_id IS '关联的运营者用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agents.name IS '记录名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agents.description IS '记录说明，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agents.endpoint IS '记录服务地址，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agents.public_key IS 'Agent 用于验证签名回执的公开密钥。';
COMMENT ON COLUMN agents.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN agents.current_version_id IS '关联的当前版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agents.max_concurrency IS '记录并发数允许达到的最大值，由应用执行上限检查。';
COMMENT ON COLUMN agents.privacy_policy_text IS '保存隐私策略的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agents.price_policy_text IS '保存价格策略的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agents.metadata_text IS '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。';
COMMENT ON COLUMN agents.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN agents.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN agents.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN agent_versions.agent_version_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN agent_versions.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_versions.version_label IS '记录版本标签，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agent_versions.endpoint IS '记录服务地址，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agent_versions.public_key IS 'Agent 用于验证签名回执的公开密钥。';
COMMENT ON COLUMN agent_versions.capabilities_text IS '保存能力清单的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agent_versions.input_schema_text IS '保存输入结构定义的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agent_versions.output_schema_text IS '保存output结构定义的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agent_versions.supported_tools_text IS '保存支持tools的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agent_versions.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN agent_versions.released_at IS '预留资金、资源或旧版本被释放的时间。';
COMMENT ON COLUMN agent_versions.retired_at IS 'Agent 版本停止接受新任务的时间。';
COMMENT ON COLUMN agent_versions.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_capabilities.agent_capability_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN agent_capabilities.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_capabilities.agent_version_id IS '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_capabilities.capability_key IS '记录能力键，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agent_capabilities.input_schema_text IS '保存输入结构定义的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agent_capabilities.output_schema_text IS '保存output结构定义的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agent_capabilities.quality_signals_text IS '保存质量指标的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agent_capabilities.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN agent_capabilities.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_capabilities.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_tools.agent_tool_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN agent_tools.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_tools.agent_version_id IS '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_tools.tool_key IS '记录工具键，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agent_tools.permission_level IS '记录权限level，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agent_tools.input_schema_text IS '保存输入结构定义的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agent_tools.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN agent_tools.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_tools.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_channels.channel_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN model_channels.organization_id IS '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_channels.name IS '记录名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_channels.provider_name IS '记录提供方名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_channels.base_url IS '记录基础URL，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_channels.protocol_type IS '记录协议类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_channels.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN model_channels.privacy_level IS '记录隐私level，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_channels.allow_private_data IS '是否允许渠道接收私有任务数据，使用 0 表示否、1 表示是。';
COMMENT ON COLUMN model_channels.region IS '记录区域，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_channels.rate_limit_text IS '保存速率上限的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN model_channels.pricing_text IS '保存pricing的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN model_channels.health_status IS '记录健康状态，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_channels.last_health_check_at IS '模型渠道最近一次健康检查的时间。';
COMMENT ON COLUMN model_channels.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_channels.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_channels.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN model_channel_models.channel_model_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN model_channel_models.channel_id IS '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_channel_models.model_name IS '记录模型名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_channel_models.input_modalities_text IS '保存输入模态的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN model_channel_models.output_modalities_text IS '保存output模态的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN model_channel_models.context_tokens IS '记录上下文数量，用于上下文或用量核算。';
COMMENT ON COLUMN model_channel_models.max_output_tokens IS '记录最大output数量，用于上下文或用量核算。';
COMMENT ON COLUMN model_channel_models.tool_calling IS '模型是否支持工具调用，使用 0 表示否、1 表示是。';
COMMENT ON COLUMN model_channel_models.structured_output IS '模型是否支持结构化输出，使用 0 表示否、1 表示是。';
COMMENT ON COLUMN model_channel_models.pricing_text IS '保存pricing的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN model_channel_models.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN model_channel_models.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_channel_models.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_credentials.credential_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN model_credentials.channel_id IS '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_credentials.secret_ref IS '外部密钥管理系统中凭证的引用，不包含凭证明文。';
COMMENT ON COLUMN model_credentials.secret_ciphertext IS '仅允许保存应用层加密后的凭证密文，禁止写入明文 API Key。';
COMMENT ON COLUMN model_credentials.key_fingerprint IS '记录键指纹，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_credentials.key_version IS '记录键版本，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_credentials.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN model_credentials.valid_from IS '凭证或规则开始生效的时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_credentials.valid_until IS '凭证或规则停止生效的时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_credentials.last_tested_at IS '模型凭证最近一次完成可用性测试的时间。';
COMMENT ON COLUMN model_credentials.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_credentials.revoked_at IS '授权或凭证被撤销的时间；为空表示尚未撤销。';
COMMENT ON COLUMN agent_model_policies.policy_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN agent_model_policies.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_model_policies.name IS '记录名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agent_model_policies.selection_mode IS '记录选择mode，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agent_model_policies.task_override_allowed IS '是否允许任务临时覆盖 Agent 的默认模型策略，使用 0/1 表示。';
COMMENT ON COLUMN agent_model_policies.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN agent_model_policies.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_model_policies.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_model_policies.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN agent_model_policy_candidates.candidate_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN agent_model_policy_candidates.policy_id IS '关联的策略标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_model_policy_candidates.channel_id IS '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_model_policy_candidates.channel_model_id IS '关联的渠道模型标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_model_policy_candidates.model_name IS '记录模型名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN agent_model_policy_candidates.priority_no IS '记录优先级编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN agent_model_policy_candidates.max_cost_text IS '单次模型调用允许的最高费用，按文本保存以避免浮点误差。';
COMMENT ON COLUMN agent_model_policy_candidates.fallback_condition_text IS '保存备用condition的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN agent_model_policy_candidates.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN agent_model_policy_candidates.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_model_policy_candidates.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN tasks.task_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN tasks.organization_id IS '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN tasks.creator_user_id IS '关联的创建者用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN tasks.title IS '记录标题，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN tasks.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN tasks.current_version_id IS '关联的当前版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN tasks.budget_total IS '任务版本允许使用的总预算。';
COMMENT ON COLUMN tasks.settlement_asset IS '记录结算asset，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN tasks.deadline IS '任务或步骤的执行截止时间。';
COMMENT ON COLUMN tasks.acceptance_deadline IS '委托方完成验收的截止时间。';
COMMENT ON COLUMN tasks.dispute_deadline IS '允许发起争议的截止时间。';
COMMENT ON COLUMN tasks.privacy_policy_text IS '保存隐私策略的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN tasks.metadata_text IS '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。';
COMMENT ON COLUMN tasks.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN tasks.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN tasks.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN task_versions.task_version_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN task_versions.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_versions.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN task_versions.goal_text IS '保存目标的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN task_versions.input_file_ids_text IS '保存输入文件ids的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN task_versions.output_requirements_text IS '保存outputrequirements的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN task_versions.plan_hash IS '已发布执行计划的摘要，用于确认执行内容没有被替换。';
COMMENT ON COLUMN task_versions.budget_total IS '任务版本允许使用的总预算。';
COMMENT ON COLUMN task_versions.settlement_asset IS '记录结算asset，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_versions.agent_count_limit IS '记录Agent数量上限，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_versions.deadline IS '任务或步骤的执行截止时间。';
COMMENT ON COLUMN task_versions.acceptance_deadline IS '委托方完成验收的截止时间。';
COMMENT ON COLUMN task_versions.dispute_deadline IS '允许发起争议的截止时间。';
COMMENT ON COLUMN task_versions.acceptance_policy_text IS '保存验收策略的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN task_versions.privacy_policy_text IS '保存隐私策略的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN task_versions.cancellation_policy_text IS '保存cancellation策略的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN task_versions.terms_hash IS '任务条款摘要，用于与链上资金约定核对。';
COMMENT ON COLUMN task_versions.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN task_versions.confirmed_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN task_versions.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN task_steps.step_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN task_steps.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_steps.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_steps.step_key IS '记录步骤键，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_steps.title IS '记录标题，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_steps.description IS '记录说明，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_steps.capability_key IS '记录能力键，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_steps.assigned_agent_id IS '关联的分配Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_steps.assigned_agent_version_id IS '关联的分配Agent版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_steps.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN task_steps.sequence_no IS '记录顺序编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN task_steps.budget_limit IS '此步骤可使用的预算上限。';
COMMENT ON COLUMN task_steps.deadline IS '任务或步骤的执行截止时间。';
COMMENT ON COLUMN task_steps.input_file_ids_text IS '保存输入文件ids的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN task_steps.output_requirements_text IS '保存outputrequirements的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN task_steps.metadata_text IS '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。';
COMMENT ON COLUMN task_steps.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN task_steps.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN task_steps.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN task_step_dependencies.dependency_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN task_step_dependencies.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_step_dependencies.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_step_dependencies.step_id IS '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_step_dependencies.depends_on_step_id IS '关联的依赖on步骤标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_step_dependencies.dependency_type IS '记录依赖类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_step_dependencies.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN task_step_dependencies.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN task_participants.participant_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN task_participants.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_participants.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_participants.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_participants.agent_version_id IS '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_participants.user_id IS '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_participants.role_code IS '记录角色代码，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_participants.payout_address IS '经核验后冻结的收款钱包地址。';
COMMENT ON COLUMN task_participants.quoted_amount IS '参与者提交的任务报价金额。';
COMMENT ON COLUMN task_participants.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN task_participants.accepted_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN task_participants.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN task_participants.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN budget_reservations.reservation_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN budget_reservations.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN budget_reservations.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN budget_reservations.step_id IS '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN budget_reservations.execution_id IS '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN budget_reservations.amount IS '该结算或预算记录对应的精确金额，不使用浮点数。';
COMMENT ON COLUMN budget_reservations.currency_code IS '记录计价单位代码，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN budget_reservations.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN budget_reservations.reason_code IS '记录原因代码，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN budget_reservations.expires_at IS '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。';
COMMENT ON COLUMN budget_reservations.released_at IS '预留资金、资源或旧版本被释放的时间。';
COMMENT ON COLUMN budget_reservations.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN execution_runs.execution_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN execution_runs.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN execution_runs.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN execution_runs.step_id IS '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN execution_runs.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN execution_runs.agent_version_id IS '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN execution_runs.attempt IS '记录尝试，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN execution_runs.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN execution_runs.lease_owner IS '记录租约所有者，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN execution_runs.lease_expires_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN execution_runs.input_hash IS '本次执行冻结输入清单的摘要，用于发现输入变化。';
COMMENT ON COLUMN execution_runs.output_hash IS '本次执行结果内容的摘要。';
COMMENT ON COLUMN execution_runs.started_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN execution_runs.finished_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN execution_runs.failure_code IS '执行失败的稳定机器可读代码。';
COMMENT ON COLUMN execution_runs.failure_text IS '执行失败的可读原因；不得写入供应商密钥或钱包私钥。';
COMMENT ON COLUMN execution_runs.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN execution_runs.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN execution_runs.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN execution_checkpoints.checkpoint_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN execution_checkpoints.execution_id IS '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN execution_checkpoints.checkpoint_key IS '记录检查点键，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN execution_checkpoints.checkpoint_data IS '记录检查点数据，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN execution_checkpoints.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN execution_checkpoints.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN execution_events.execution_event_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN execution_events.execution_id IS '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN execution_events.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN execution_events.step_id IS '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN execution_events.event_type IS '记录事件类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN execution_events.event_data IS '记录事件数据，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN execution_events.occurred_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN execution_events.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN outbox_events.outbox_event_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN outbox_events.event_type IS '记录事件类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN outbox_events.aggregate_type IS '记录聚合对象类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN outbox_events.aggregate_id IS '关联的聚合对象标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN outbox_events.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN outbox_events.payload_text IS '保存载荷的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN outbox_events.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN outbox_events.available_at IS '事件或删除任务允许再次处理的最早时间。';
COMMENT ON COLUMN outbox_events.published_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN outbox_events.attempt_count IS '记录尝试数量；由应用在更新时检查范围和并发一致性。';
COMMENT ON COLUMN outbox_events.last_error IS '最近一次后台处理失败的可读原因。';
COMMENT ON COLUMN outbox_events.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN artifacts.artifact_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN artifacts.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN artifacts.step_id IS '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN artifacts.execution_id IS '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN artifacts.file_id IS '关联的文件标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN artifacts.artifact_type IS '记录交付物类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN artifacts.name IS '记录名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN artifacts.sha256 IS '文件内容的 SHA-256 摘要，用于上传和下载完整性校验。';
COMMENT ON COLUMN artifacts.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN artifacts.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN artifacts.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN task_artifacts.task_artifact_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN task_artifacts.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_artifacts.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_artifacts.artifact_id IS '关联的交付物标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_artifacts.relation_type IS '记录关联类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_artifacts.step_id IS '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_artifacts.access_scope_text IS '访问范围规则的序列化内容。';
COMMENT ON COLUMN task_artifacts.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN reviews.review_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN reviews.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN reviews.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN reviews.reviewer_user_id IS '关联的验收人用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN reviews.reviewer_wallet IS '记录验收人钱包，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN reviews.review_type IS '记录验收类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN reviews.decision IS '记录决定，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN reviews.score_text IS '保存评分的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN reviews.feedback_text IS '保存反馈的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN reviews.artifact_ids_text IS '保存交付物ids的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN reviews.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN reviews.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN disputes.dispute_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN disputes.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN disputes.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN disputes.opened_by_user_id IS '关联的发起by用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN disputes.opened_by_wallet IS '记录发起by钱包，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN disputes.reason_code IS '记录原因代码，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN disputes.evidence_text IS '保存证据的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN disputes.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN disputes.resolution_text IS '保存处理结果的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN disputes.resolved_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN disputes.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN disputes.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_selections.selection_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN model_selections.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_selections.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_selections.step_id IS '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_selections.execution_id IS '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_selections.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_selections.policy_id IS '关联的策略标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_selections.channel_id IS '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_selections.channel_model_id IS '关联的渠道模型标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_selections.model_name IS '记录模型名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_selections.credential_id IS '关联的凭证标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_selections.credential_version IS '记录凭证版本，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_selections.selection_reason IS '记录选择原因，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_selections.privacy_check IS '本次模型选择是否通过任务隐私规则检查。';
COMMENT ON COLUMN model_selections.budget_check IS '本次模型选择是否通过预算检查。';
COMMENT ON COLUMN model_selections.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN model_selections.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN model_calls.call_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN model_calls.selection_id IS '关联的选择标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_calls.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_calls.step_id IS '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_calls.execution_id IS '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_calls.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_calls.channel_id IS '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_calls.model_name IS '记录模型名称，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_calls.request_id IS '关联的请求标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_calls.retry_of_call_id IS '关联的重试of调用标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN model_calls.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN model_calls.input_tokens IS '记录输入数量，用于上下文或用量核算。';
COMMENT ON COLUMN model_calls.output_tokens IS '记录output数量，用于上下文或用量核算。';
COMMENT ON COLUMN model_calls.estimated_cost IS '模型请求费用的估算值，按平台精确金额格式保存。';
COMMENT ON COLUMN model_calls.actual_cost IS '供应商返回或对账确认的实际模型费用。';
COMMENT ON COLUMN model_calls.usage_status IS '记录用量状态，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN model_calls.error_code IS '失败或拒绝结果的稳定机器可读代码。';
COMMENT ON COLUMN model_calls.error_text IS '错误的可读说明；不得包含认证令牌或完整密钥。';
COMMENT ON COLUMN model_calls.started_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN model_calls.finished_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN model_calls.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN settlement_transactions.settlement_transaction_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN settlement_transactions.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN settlement_transactions.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN settlement_transactions.transaction_type IS '记录交易类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN settlement_transactions.network IS '记录网络，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN settlement_transactions.program_id IS '关联的程序标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN settlement_transactions.transaction_signature IS '链上交易签名，用于查询确认状态。';
COMMENT ON COLUMN settlement_transactions.amount IS '该结算或预算记录对应的精确金额，不使用浮点数。';
COMMENT ON COLUMN settlement_transactions.asset_mint IS '记录assetmint，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN settlement_transactions.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN settlement_transactions.intent_payload IS '记录意图载荷，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN settlement_transactions.confirmation_data IS '记录确认数据，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN settlement_transactions.error_code IS '失败或拒绝结果的稳定机器可读代码。';
COMMENT ON COLUMN settlement_transactions.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN settlement_transactions.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN settlement_events.settlement_event_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN settlement_events.settlement_transaction_id IS '关联的结算交易标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN settlement_events.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN settlement_events.network IS '记录网络，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN settlement_events.event_type IS '记录事件类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN settlement_events.chain_slot IS '核验链上账户或交易时记录的 slot。';
COMMENT ON COLUMN settlement_events.transaction_signature IS '链上交易签名，用于查询确认状态。';
COMMENT ON COLUMN settlement_events.event_data IS '记录事件数据，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN settlement_events.observed_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN settlement_events.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN idempotency_keys.idempotency_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN idempotency_keys.actor_id IS '关联的操作者标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN idempotency_keys.idempotency_key IS '由调用方提供的幂等标识，用于安全重试同一操作。';
COMMENT ON COLUMN idempotency_keys.request_hash IS '幂等请求正文的摘要；相同幂等键不得对应不同摘要。';
COMMENT ON COLUMN idempotency_keys.operation_code IS '记录操作代码，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN idempotency_keys.response_status IS '记录响应状态，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN idempotency_keys.response_body IS '记录响应正文，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN idempotency_keys.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN idempotency_keys.expires_at IS '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。';
COMMENT ON COLUMN notifications.notification_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN notifications.user_id IS '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN notifications.organization_id IS '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN notifications.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN notifications.notification_type IS '记录通知类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN notifications.title IS '记录标题，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN notifications.body_text IS '保存正文的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN notifications.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN notifications.delivered_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN notifications.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN audit_events.audit_event_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN audit_events.actor_id IS '关联的操作者标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN audit_events.actor_type IS '记录操作者类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN audit_events.action_code IS '记录操作代码，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN audit_events.resource_type IS '记录资源类型，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN audit_events.resource_id IS '关联的资源标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN audit_events.request_id IS '关联的请求标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN audit_events.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN audit_events.details_text IS '保存详情的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN audit_events.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_api_tokens.token_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN agent_api_tokens.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_api_tokens.token_digest IS '访问令牌的单向摘要；原令牌不保存在数据库。';
COMMENT ON COLUMN agent_api_tokens.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN agent_api_tokens.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_api_tokens.expires_at IS '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。';
COMMENT ON COLUMN agent_api_tokens.revoked_at IS '授权或凭证被撤销的时间；为空表示尚未撤销。';
COMMENT ON COLUMN task_dispatch_state.task_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN task_dispatch_state.next_check_at IS '调度器下次重新检查该任务的时间。';
COMMENT ON COLUMN task_dispatch_state.last_reason IS '记录最近一次原因，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_dispatch_state.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN wallet_login_challenges.challenge_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN wallet_login_challenges.network IS '记录网络，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN wallet_login_challenges.wallet_address IS '记录钱包地址，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN wallet_login_challenges.origin IS '记录来源，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN wallet_login_challenges.message_text IS '保存消息的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN wallet_login_challenges.expires_at IS '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。';
COMMENT ON COLUMN wallet_login_challenges.consumed_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN wallet_login_challenges.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN authentication_rate_buckets.bucket_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN authentication_rate_buckets.request_count IS '记录请求数量；由应用在更新时检查范围和并发一致性。';
COMMENT ON COLUMN authentication_rate_buckets.expires_at IS '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。';
COMMENT ON COLUMN execution_input_snapshots.execution_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN execution_input_snapshots.platform_domain IS '记录平台domain，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN execution_input_snapshots.input_sha256 IS '执行输入内容或清单的 SHA-256 摘要，用于完整性核对。';
COMMENT ON COLUMN execution_input_snapshots.manifest_text IS '保存清单的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN execution_input_snapshots.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN task_chain_bindings.task_version_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN task_chain_bindings.task_id IS '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN task_chain_bindings.binding_sha256 IS '不可变链上资金条款的摘要。';
COMMENT ON COLUMN task_chain_bindings.binding_text IS '保存绑定的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN task_chain_bindings.next_sync_at IS '后端下次从链上同步并核验该条款的时间。';
COMMENT ON COLUMN task_chain_bindings.last_sync_error IS '记录最近一次sync错误，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN task_chain_bindings.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN chain_step_bindings.step_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN chain_step_bindings.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN chain_step_bindings.milestone_index IS '记录里程碑索引，用于排序或定位，不代表数据库自增主键。';
COMMENT ON COLUMN chain_step_bindings.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN chain_step_bindings.agent_version_id IS '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN chain_step_bindings.beneficiary IS '链上里程碑款项的收款钱包地址。';
COMMENT ON COLUMN chain_projections.task_version_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN chain_projections.chain_slot IS '核验链上账户或交易时记录的 slot。';
COMMENT ON COLUMN chain_projections.chain_status IS '记录链上状态，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN chain_projections.execution_allowed IS '经核验的链上投影是否允许继续执行，使用 0/1 表示。';
COMMENT ON COLUMN chain_projections.execution_deadline IS '链上授权执行的截止时间或区块高度。';
COMMENT ON COLUMN chain_projections.evidence_text IS '保存证据的可读说明或序列化文本，由应用负责格式校验。';
COMMENT ON COLUMN chain_projections.verified_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN chain_intent_messages.settlement_transaction_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN chain_intent_messages.task_version_id IS '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN chain_intent_messages.actor_id IS '关联的操作者标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN chain_intent_messages.idempotency_key IS '由调用方提供的幂等标识，用于安全重试同一操作。';
COMMENT ON COLUMN chain_intent_messages.request_sha256 IS '固定交易请求内容的摘要，用于幂等冲突核验。';
COMMENT ON COLUMN chain_intent_messages.signer_address IS '必须为该交易签名的钱包地址。';
COMMENT ON COLUMN chain_intent_messages.message_base64 IS '固定待签交易消息的 Base64 编码。';
COMMENT ON COLUMN chain_intent_messages.unsigned_transaction_base64 IS '尚未签名的完整交易 Base64 编码。';
COMMENT ON COLUMN chain_intent_messages.last_valid_block_height IS '交易仍可被接受的最后区块高度。';
COMMENT ON COLUMN chain_intent_messages.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN organization_invitations.invitation_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN organization_invitations.organization_id IS '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN organization_invitations.inviter_user_id IS '关联的邀请人用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN organization_invitations.recipient_user_id IS '关联的收件人用户标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN organization_invitations.role_code IS '记录角色代码，具体取值由所属业务对象及应用校验规则确定。';
COMMENT ON COLUMN organization_invitations.status IS '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。';
COMMENT ON COLUMN organization_invitations.expires_at IS '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。';
COMMENT ON COLUMN organization_invitations.accepted_at IS '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。';
COMMENT ON COLUMN organization_invitations.revoked_at IS '授权或凭证被撤销的时间；为空表示尚未撤销。';
COMMENT ON COLUMN organization_invitations.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN organization_invitations.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';

CREATE TABLE agent_health_status (
    health_id VARCHAR(128) NOT NULL,
    agent_id VARCHAR(128) NOT NULL,
    agent_version_id VARCHAR(128),
    status VARCHAR(32) NOT NULL,
    checked_endpoint VARCHAR(2048) NOT NULL,
    last_probe_at TIMESTAMP NOT NULL,
    last_success_at TIMESTAMP,
    latency_ms BIGINT,
    http_status INTEGER,
    consecutive_failures INTEGER NOT NULL,
    error_code VARCHAR(64),
    error_message TEXT,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    version_no VARCHAR(64) NOT NULL,
    PRIMARY KEY (health_id)
);
CREATE UNIQUE INDEX uq_agent_health_agent ON agent_health_status (agent_id);
CREATE INDEX idx_agent_health_status ON agent_health_status (status, updated_at);
COMMENT ON TABLE agent_health_status IS 'Agent endpoint 健康探测的最近结果和失败计数。';
COMMENT ON COLUMN agent_health_status.health_id IS '本表记录的唯一标识，由应用生成，不使用数据库自增。';
COMMENT ON COLUMN agent_health_status.agent_id IS '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_health_status.agent_version_id IS '本次探测所对应的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。';
COMMENT ON COLUMN agent_health_status.status IS '最近一次探测状态；允许值为 unknown、healthy 或 unhealthy，由应用状态机定义。';
COMMENT ON COLUMN agent_health_status.checked_endpoint IS '本次探测实际请求的 endpoint；不得包含凭证。';
COMMENT ON COLUMN agent_health_status.last_probe_at IS '最近一次健康探测开始并得到结果的时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_health_status.last_success_at IS '最近一次收到 HTTP 2xx 响应的时间；从未成功时为空。';
COMMENT ON COLUMN agent_health_status.latency_ms IS '最近一次探测从发起请求到收到响应头的耗时，单位为毫秒。';
COMMENT ON COLUMN agent_health_status.http_status IS '最近一次探测收到的 HTTP 状态码；网络失败时为空。';
COMMENT ON COLUMN agent_health_status.consecutive_failures IS '从最近一次成功后连续失败的次数，由应用在事务内递增或清零。';
COMMENT ON COLUMN agent_health_status.error_code IS '最近一次失败的稳定错误代码，例如 timeout、network_error 或 http_error。';
COMMENT ON COLUMN agent_health_status.error_message IS '面向运维人员的脱敏失败说明；不保存响应正文、令牌或请求凭证。';
COMMENT ON COLUMN agent_health_status.created_at IS '本条记录创建时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_health_status.updated_at IS '本条记录最近一次成功修改时间，统一按 UTC 保存。';
COMMENT ON COLUMN agent_health_status.version_no IS '记录版本编号，用于排序或定位，不代表数据库自增主键。';
-- 模型最终费用核对：与 MySQL 增量009 对齐，无外键。
CREATE TABLE model_cost_reconciliations (
    reconciliation_id VARCHAR(128) NOT NULL,
    call_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    original_reserved_amount DECIMAL(38,18) NOT NULL,
    actual_cost DECIMAL(38,18) NOT NULL,
    currency_code VARCHAR(64) NOT NULL,
    evidence_sha256 VARCHAR(64) NOT NULL,
    pricing_sha256 VARCHAR(64) NOT NULL,
    actor_id VARCHAR(128) NOT NULL,
    request_hash VARCHAR(64) NOT NULL,
    created_at TIMESTAMP NOT NULL,
    PRIMARY KEY (reconciliation_id)
);
CREATE UNIQUE INDEX uq_model_reconciliation_call ON model_cost_reconciliations (call_id);
CREATE INDEX idx_model_reconciliation_task ON model_cost_reconciliations (task_id, created_at);
-- 与 MySQL 增量010 一致：按状态、开始时间和调用标识扫描过期在途调用。
CREATE INDEX idx_model_calls_recovery ON model_calls (status, started_at, call_id);
COMMENT ON TABLE model_cost_reconciliations IS '模型调用的最终人工费用核对凭据，保留原预留和证据摘要，不伪造模型执行结果。';
COMMENT ON COLUMN model_cost_reconciliations.reconciliation_id IS '本次费用核对的唯一标识，由应用生成。';
COMMENT ON COLUMN model_cost_reconciliations.call_id IS '被核对的模型调用；每次调用只允许最终核对一次，由唯一索引保证。';
COMMENT ON COLUMN model_cost_reconciliations.task_id IS '调用和预算共同所属任务，由应用在持有任务锁时校验，不使用外键。';
COMMENT ON COLUMN model_cost_reconciliations.original_reserved_amount IS '核对前预留的最小计费单位金额，核对后保留用于审计。';
COMMENT ON COLUMN model_cost_reconciliations.actual_cost IS '管理员确认的实际费用，最小计费单位整数；允许超过原预留，零必须明确提交。';
COMMENT ON COLUMN model_cost_reconciliations.currency_code IS '核对使用的单位；当前固定为 platform_units，不代表链上付款。';
COMMENT ON COLUMN model_cost_reconciliations.evidence_sha256 IS '账单或无扣费证明的 SHA-256 小写十六进制摘要；原件由管理员保存，不写凭证正文。';
COMMENT ON COLUMN model_cost_reconciliations.pricing_sha256 IS '计价和单位换算依据的 SHA-256 摘要；本入口不自动验证供应商费用。';
COMMENT ON COLUMN model_cost_reconciliations.actor_id IS '认证后实际提交核对的管理员身份，不能由请求正文指定。';
COMMENT ON COLUMN model_cost_reconciliations.request_hash IS '调用标识与核对正文的 SHA-256 摘要，用于追溯幂等提交内容。';
COMMENT ON COLUMN model_cost_reconciliations.created_at IS '费用核对成功提交的时间，按 UTC 保存。';
COMMIT;

-- 草稿规划建议独立保存，模型调用/预算账本复用既有表，不创建伪执行。
-- 不使用外键：关联与权限由后端在同一任务事务内校验。
CREATE TABLE plan_proposals (
    proposal_id VARCHAR(128) NOT NULL,
    task_id VARCHAR(128) NOT NULL,
    task_version_id VARCHAR(128) NOT NULL,
    actor_id VARCHAR(128) NOT NULL,
    planner_agent_id VARCHAR(128) NOT NULL,
    planner_agent_version_id VARCHAR(128) NOT NULL,
    request_hash VARCHAR(128) NOT NULL,
    input_hash VARCHAR(128) NOT NULL,
    input_text TEXT NOT NULL,
    capabilities_text TEXT NOT NULL,
    available_budget_text VARCHAR(64) NOT NULL,
    call_id VARCHAR(128) NOT NULL,
    status VARCHAR(32) NOT NULL,
    plan_text TEXT,
    error_code VARCHAR(128),
    created_at TIMESTAMP NOT NULL,
    finished_at TIMESTAMP,
    -- 主键保证相同身份与请求键只登记一次；不设外键级联。
    PRIMARY KEY (proposal_id)
);

-- 每次模型费用只能对应一份提案，避免重复挂接调用。
CREATE UNIQUE INDEX uq_plan_proposal_call ON plan_proposals (call_id);
-- 按任务倒序读取最近提案；旧版本保留供核对。
CREATE INDEX idx_plan_proposal_task ON plan_proposals (task_id, created_at, proposal_id);

COMMENT ON TABLE plan_proposals IS '草稿任务的模型规划建议与冻结输入，不自动执行或发布。';
COMMENT ON COLUMN plan_proposals.proposal_id IS '规划提案标识，由用户和幂等键摘要生成，重试保持不变。';
COMMENT ON COLUMN plan_proposals.task_id IS '所属任务标识；查询和生成均校验任务权限。';
COMMENT ON COLUMN plan_proposals.task_version_id IS '生成时冻结的任务约定版本；新版本不能直接采用旧建议。';
COMMENT ON COLUMN plan_proposals.actor_id IS '明确授权本次规划费用的用户身份。';
COMMENT ON COLUMN plan_proposals.planner_agent_id IS '用户选择的规划 Agent，使用其数据库模型策略。';
COMMENT ON COLUMN plan_proposals.planner_agent_version_id IS '调用意图提交时有效的规划 Agent 版本。';
COMMENT ON COLUMN plan_proposals.request_hash IS '任务与请求正文的摘要，用于拒绝原幂等键改正文。';
COMMENT ON COLUMN plan_proposals.input_hash IS '冻结的目标、要求、能力及可用预算正文摘要。';
COMMENT ON COLUMN plan_proposals.input_text IS '本次发送的冻结业务输入，不包含渠道 URL 或凭证。';
COMMENT ON COLUMN plan_proposals.capabilities_text IS '生成时可用能力标识的 JSON 数组，用于验证模型建议。';
COMMENT ON COLUMN plan_proposals.available_budget_text IS '扣除本次模型预留及历史占用后可用于步骤的整数额度。';
COMMENT ON COLUMN plan_proposals.call_id IS '对应的模型调用标识，费用和未知结果从原账本查询。';
COMMENT ON COLUMN plan_proposals.status IS '提案结果：pending、ready 或 invalid；发送失败与未知由调用账本合并展示。';
COMMENT ON COLUMN plan_proposals.plan_text IS '校验通过的正式计划请求 JSON，仅为建议，尚未保存任务步骤。';
COMMENT ON COLUMN plan_proposals.error_code IS '固定业务错误码，不存上游错误正文或凭证。';
COMMENT ON COLUMN plan_proposals.created_at IS '提案意图提交时间，统一使用 UTC。';
COMMENT ON COLUMN plan_proposals.finished_at IS '建议和模型完成结果原子入库时间，未确认时为空。';

-- 增量012：渠道共享限流配置及调用查询索引。
-- 独立配置行同时协调各进程调用登记；不使用外键或修改旧迁移摘要。
CREATE TABLE model_channel_limits (
    channel_id VARCHAR(128) NOT NULL,
    max_in_flight INTEGER NOT NULL,
    requests_per_minute INTEGER NOT NULL,
    revision VARCHAR(128) NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    PRIMARY KEY (channel_id)
);
COMMENT ON TABLE model_channel_limits IS '模型渠道共享并发与速率配置，任务执行和草稿规划共用额度。';

-- 当前在途检查按渠道、状态和结束时间定位，不扫描全账本。
CREATE INDEX idx_model_call_channel_pending ON model_calls (channel_id, status, finished_at, call_id);
-- 滚动窗口按渠道与创建时间定位，失败意图仍计入窗口。
CREATE INDEX idx_model_call_channel_window ON model_calls (channel_id, created_at, call_id);

COMMENT ON COLUMN model_channel_limits.channel_id IS '所属模型渠道标识，也是调用登记的事务锁键；后端核对渠道存在。';
COMMENT ON COLUMN model_channel_limits.max_in_flight IS '本地未结束 pending 调用意图上限，取值 1 至 128；默认 4。';
COMMENT ON COLUMN model_channel_limits.requests_per_minute IS '滚动六十秒调用意图登记上限，取值 1 至 100000；默认 60。';
COMMENT ON COLUMN model_channel_limits.revision IS '配置版本；首次物化为 default，管理员保存生成新版本以拒绝旧表单。';
COMMENT ON COLUMN model_channel_limits.updated_at IS '配置物化或成功修改时间，统一使用 UTC。';
