-- Agent Platform 平台数据库建表 SQL
-- 版本：0.2；日期：2026-12-10
-- 目标：MySQL 8.0+；字段和表的数据库原生 COMMENT 与建表语句放在一起
-- 约束：无外键；ID 由应用生成；JSON/数组使用 TEXT；状态使用 VARCHAR。
-- 本文件只负责建表和普通索引，不连接现有数据库，不删除数据。
-- 每条 CREATE TABLE / CREATE INDEX 只应在对应迁移中执行一次。

CREATE TABLE users (
    user_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    display_name VARCHAR(255) NOT NULL COMMENT '记录显示名称，具体取值由所属业务对象及应用校验规则确定。',
    email VARCHAR(320) COMMENT '记录邮箱，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    metadata_text TEXT COMMENT '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (user_id)
) COMMENT='平台用户身份与基础资料。';

CREATE TABLE organizations (
    organization_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    name VARCHAR(255) NOT NULL COMMENT '记录名称，具体取值由所属业务对象及应用校验规则确定。',
    owner_user_id VARCHAR(128) NOT NULL COMMENT '关联的所有者用户标识；本项目不使用外键，由应用事务校验关联关系。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    metadata_text TEXT COMMENT '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (organization_id)
) COMMENT='平台组织及其所有者和状态。';

CREATE TABLE organization_members (
    membership_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    organization_id VARCHAR(128) NOT NULL COMMENT '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。',
    user_id VARCHAR(128) NOT NULL COMMENT '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。',
    role_code VARCHAR(64) NOT NULL COMMENT '记录角色代码，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (membership_id)
) COMMENT='组织成员及成员角色。';

CREATE TABLE user_sessions (
    session_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    user_id VARCHAR(128) NOT NULL COMMENT '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。',
    session_hash VARCHAR(255) NOT NULL COMMENT '登录会话令牌的单向摘要；原令牌不保存在数据库。',
    expires_at TIMESTAMP NOT NULL COMMENT '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。',
    revoked_at TIMESTAMP COMMENT '授权或凭证被撤销的时间；为空表示尚未撤销。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    last_seen_at TIMESTAMP COMMENT '会话最近一次被确认使用的时间。',
    metadata_text TEXT COMMENT '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (session_id)
) COMMENT='登录会话摘要和有效期。';

CREATE TABLE wallet_identities (
    wallet_identity_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    user_id VARCHAR(128) NOT NULL COMMENT '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。',
    network VARCHAR(64) NOT NULL COMMENT '记录网络，具体取值由所属业务对象及应用校验规则确定。',
    wallet_address VARCHAR(255) NOT NULL COMMENT '记录钱包地址，具体取值由所属业务对象及应用校验规则确定。',
    display_label VARCHAR(255) COMMENT '记录显示标签，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    verified_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (wallet_identity_id)
) COMMENT='用户绑定并验证的钱包身份。';

CREATE TABLE agents (
    agent_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    organization_id VARCHAR(128) COMMENT '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。',
    operator_user_id VARCHAR(128) COMMENT '关联的运营者用户标识；本项目不使用外键，由应用事务校验关联关系。',
    name VARCHAR(255) NOT NULL COMMENT '记录名称，具体取值由所属业务对象及应用校验规则确定。',
    description TEXT COMMENT '记录说明，具体取值由所属业务对象及应用校验规则确定。',
    endpoint VARCHAR(2048) NOT NULL COMMENT '记录服务地址，具体取值由所属业务对象及应用校验规则确定。',
    public_key TEXT NOT NULL COMMENT 'Agent 用于验证签名回执的公开密钥。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    current_version_id VARCHAR(128) COMMENT '关联的当前版本标识；本项目不使用外键，由应用事务校验关联关系。',
    max_concurrency INTEGER COMMENT '记录并发数允许达到的最大值，由应用执行上限检查。',
    privacy_policy_text TEXT COMMENT '保存隐私策略的可读说明或序列化文本，由应用负责格式校验。',
    price_policy_text TEXT COMMENT '保存价格策略的可读说明或序列化文本，由应用负责格式校验。',
    metadata_text TEXT COMMENT '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (agent_id)
) COMMENT='Agent 服务主体及当前发布版本。';

CREATE TABLE agent_versions (
    agent_version_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    version_label VARCHAR(128) NOT NULL COMMENT '记录版本标签，具体取值由所属业务对象及应用校验规则确定。',
    endpoint VARCHAR(2048) NOT NULL COMMENT '记录服务地址，具体取值由所属业务对象及应用校验规则确定。',
    public_key TEXT NOT NULL COMMENT 'Agent 用于验证签名回执的公开密钥。',
    capabilities_text TEXT COMMENT '保存能力清单的可读说明或序列化文本，由应用负责格式校验。',
    input_schema_text TEXT COMMENT '保存输入结构定义的可读说明或序列化文本，由应用负责格式校验。',
    output_schema_text TEXT COMMENT '保存output结构定义的可读说明或序列化文本，由应用负责格式校验。',
    supported_tools_text TEXT COMMENT '保存支持tools的可读说明或序列化文本，由应用负责格式校验。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    released_at TIMESTAMP COMMENT '预留资金、资源或旧版本被释放的时间。',
    retired_at TIMESTAMP COMMENT 'Agent 版本停止接受新任务的时间。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (agent_version_id)
) COMMENT='Agent 每次发布的不可变版本信息。';

CREATE TABLE agent_capabilities (
    agent_capability_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_version_id VARCHAR(128) COMMENT '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。',
    capability_key VARCHAR(255) NOT NULL COMMENT '记录能力键，具体取值由所属业务对象及应用校验规则确定。',
    input_schema_text TEXT COMMENT '保存输入结构定义的可读说明或序列化文本，由应用负责格式校验。',
    output_schema_text TEXT COMMENT '保存output结构定义的可读说明或序列化文本，由应用负责格式校验。',
    quality_signals_text TEXT COMMENT '保存质量指标的可读说明或序列化文本，由应用负责格式校验。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (agent_capability_id)
) COMMENT='Agent 版本提供的任务能力。';

CREATE TABLE agent_tools (
    agent_tool_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_version_id VARCHAR(128) COMMENT '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。',
    tool_key VARCHAR(255) NOT NULL COMMENT '记录工具键，具体取值由所属业务对象及应用校验规则确定。',
    permission_level VARCHAR(32) NOT NULL COMMENT '记录权限level，具体取值由所属业务对象及应用校验规则确定。',
    input_schema_text TEXT COMMENT '保存输入结构定义的可读说明或序列化文本，由应用负责格式校验。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (agent_tool_id)
) COMMENT='Agent 版本可使用的工具及授权等级。';

CREATE TABLE model_channels (
    channel_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    organization_id VARCHAR(128) COMMENT '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。',
    name VARCHAR(255) NOT NULL COMMENT '记录名称，具体取值由所属业务对象及应用校验规则确定。',
    provider_name VARCHAR(255) NOT NULL COMMENT '记录提供方名称，具体取值由所属业务对象及应用校验规则确定。',
    base_url VARCHAR(2048) NOT NULL COMMENT '记录基础URL，具体取值由所属业务对象及应用校验规则确定。',
    protocol_type VARCHAR(64) NOT NULL COMMENT '记录协议类型，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    privacy_level VARCHAR(32) NOT NULL COMMENT '记录隐私level，具体取值由所属业务对象及应用校验规则确定。',
    allow_private_data INTEGER NOT NULL COMMENT '是否允许渠道接收私有任务数据，使用 0 表示否、1 表示是。',
    region VARCHAR(128) COMMENT '记录区域，具体取值由所属业务对象及应用校验规则确定。',
    rate_limit_text TEXT COMMENT '保存速率上限的可读说明或序列化文本，由应用负责格式校验。',
    pricing_text TEXT COMMENT '保存pricing的可读说明或序列化文本，由应用负责格式校验。',
    health_status VARCHAR(32) NOT NULL COMMENT '记录健康状态，具体取值由所属业务对象及应用校验规则确定。',
    last_health_check_at TIMESTAMP COMMENT '模型渠道最近一次健康检查的时间。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (channel_id)
) COMMENT='官网或中转站模型 API 渠道配置。';

CREATE TABLE model_channel_models (
    channel_model_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    channel_id VARCHAR(128) NOT NULL COMMENT '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。',
    model_name VARCHAR(255) NOT NULL COMMENT '记录模型名称，具体取值由所属业务对象及应用校验规则确定。',
    input_modalities_text TEXT COMMENT '保存输入模态的可读说明或序列化文本，由应用负责格式校验。',
    output_modalities_text TEXT COMMENT '保存output模态的可读说明或序列化文本，由应用负责格式校验。',
    context_tokens INTEGER COMMENT '记录上下文数量，用于上下文或用量核算。',
    max_output_tokens INTEGER COMMENT '记录最大output数量，用于上下文或用量核算。',
    tool_calling INTEGER NOT NULL COMMENT '模型是否支持工具调用，使用 0 表示否、1 表示是。',
    structured_output INTEGER NOT NULL COMMENT '模型是否支持结构化输出，使用 0 表示否、1 表示是。',
    pricing_text TEXT COMMENT '保存pricing的可读说明或序列化文本，由应用负责格式校验。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (channel_model_id)
) COMMENT='模型渠道提供的具体模型与能力。';

CREATE TABLE model_credentials (
    credential_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    channel_id VARCHAR(128) NOT NULL COMMENT '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。',
    secret_ref VARCHAR(1024) COMMENT '外部密钥管理系统中凭证的引用，不包含凭证明文。',
    secret_ciphertext TEXT COMMENT '仅允许保存应用层加密后的凭证密文，禁止写入明文 API Key。',
    key_fingerprint VARCHAR(255) COMMENT '记录键指纹，具体取值由所属业务对象及应用校验规则确定。',
    key_version VARCHAR(128) NOT NULL COMMENT '记录键版本，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    valid_from TIMESTAMP COMMENT '凭证或规则开始生效的时间，统一按 UTC 保存。',
    valid_until TIMESTAMP COMMENT '凭证或规则停止生效的时间，统一按 UTC 保存。',
    last_tested_at TIMESTAMP COMMENT '模型凭证最近一次完成可用性测试的时间。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    revoked_at TIMESTAMP COMMENT '授权或凭证被撤销的时间；为空表示尚未撤销。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (credential_id)
) COMMENT='模型渠道凭证的密文引用和轮换信息。';

CREATE TABLE agent_model_policies (
    policy_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    name VARCHAR(255) NOT NULL COMMENT '记录名称，具体取值由所属业务对象及应用校验规则确定。',
    selection_mode VARCHAR(64) NOT NULL COMMENT '记录选择mode，具体取值由所属业务对象及应用校验规则确定。',
    task_override_allowed INTEGER NOT NULL COMMENT '是否允许任务临时覆盖 Agent 的默认模型策略，使用 0/1 表示。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (policy_id)
) COMMENT='Agent 选择模型渠道的策略。';

CREATE TABLE agent_model_policy_candidates (
    candidate_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    policy_id VARCHAR(128) NOT NULL COMMENT '关联的策略标识；本项目不使用外键，由应用事务校验关联关系。',
    channel_id VARCHAR(128) NOT NULL COMMENT '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。',
    channel_model_id VARCHAR(128) COMMENT '关联的渠道模型标识；本项目不使用外键，由应用事务校验关联关系。',
    model_name VARCHAR(255) COMMENT '记录模型名称，具体取值由所属业务对象及应用校验规则确定。',
    priority_no INTEGER NOT NULL COMMENT '记录优先级编号，用于排序或定位，不代表数据库自增主键。',
    max_cost_text VARCHAR(128) COMMENT '单次模型调用允许的最高费用，按文本保存以避免浮点误差。',
    fallback_condition_text TEXT COMMENT '保存备用condition的可读说明或序列化文本，由应用负责格式校验。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (candidate_id)
) COMMENT='模型策略中的候选渠道、优先级和备用规则。';

CREATE TABLE tasks (
    task_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    organization_id VARCHAR(128) COMMENT '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。',
    creator_user_id VARCHAR(128) NOT NULL COMMENT '关联的创建者用户标识；本项目不使用外键，由应用事务校验关联关系。',
    title VARCHAR(500) NOT NULL COMMENT '记录标题，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    current_version_id VARCHAR(128) COMMENT '关联的当前版本标识；本项目不使用外键，由应用事务校验关联关系。',
    budget_total DECIMAL(38,18) NOT NULL COMMENT '任务版本允许使用的总预算。',
    settlement_asset VARCHAR(255) COMMENT '记录结算asset，具体取值由所属业务对象及应用校验规则确定。',
    deadline TIMESTAMP COMMENT '任务或步骤的执行截止时间。',
    acceptance_deadline TIMESTAMP COMMENT '委托方完成验收的截止时间。',
    dispute_deadline TIMESTAMP COMMENT '允许发起争议的截止时间。',
    privacy_policy_text TEXT COMMENT '保存隐私策略的可读说明或序列化文本，由应用负责格式校验。',
    metadata_text TEXT COMMENT '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_id)
) COMMENT='任务主体及当前有效约定版本。';

CREATE TABLE task_versions (
    task_version_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    goal_text TEXT NOT NULL COMMENT '保存目标的可读说明或序列化文本，由应用负责格式校验。',
    input_file_ids_text TEXT COMMENT '保存输入文件ids的可读说明或序列化文本，由应用负责格式校验。',
    output_requirements_text TEXT COMMENT '保存outputrequirements的可读说明或序列化文本，由应用负责格式校验。',
    plan_hash VARCHAR(255) COMMENT '已发布执行计划的摘要，用于确认执行内容没有被替换。',
    budget_total DECIMAL(38,18) NOT NULL COMMENT '任务版本允许使用的总预算。',
    settlement_asset VARCHAR(255) COMMENT '记录结算asset，具体取值由所属业务对象及应用校验规则确定。',
    agent_count_limit INTEGER COMMENT '记录Agent数量上限，具体取值由所属业务对象及应用校验规则确定。',
    deadline TIMESTAMP COMMENT '任务或步骤的执行截止时间。',
    acceptance_deadline TIMESTAMP COMMENT '委托方完成验收的截止时间。',
    dispute_deadline TIMESTAMP COMMENT '允许发起争议的截止时间。',
    acceptance_policy_text TEXT COMMENT '保存验收策略的可读说明或序列化文本，由应用负责格式校验。',
    privacy_policy_text TEXT COMMENT '保存隐私策略的可读说明或序列化文本，由应用负责格式校验。',
    cancellation_policy_text TEXT COMMENT '保存cancellation策略的可读说明或序列化文本，由应用负责格式校验。',
    terms_hash VARCHAR(255) COMMENT '任务条款摘要，用于与链上资金约定核对。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    confirmed_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_version_id)
) COMMENT='任务目标、预算、期限和规则的历史版本。';

CREATE TABLE task_steps (
    step_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    step_key VARCHAR(255) NOT NULL COMMENT '记录步骤键，具体取值由所属业务对象及应用校验规则确定。',
    title VARCHAR(500) NOT NULL COMMENT '记录标题，具体取值由所属业务对象及应用校验规则确定。',
    description TEXT COMMENT '记录说明，具体取值由所属业务对象及应用校验规则确定。',
    capability_key VARCHAR(255) COMMENT '记录能力键，具体取值由所属业务对象及应用校验规则确定。',
    assigned_agent_id VARCHAR(128) COMMENT '关联的分配Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    assigned_agent_version_id VARCHAR(128) COMMENT '关联的分配Agent版本标识；本项目不使用外键，由应用事务校验关联关系。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    sequence_no INTEGER COMMENT '记录顺序编号，用于排序或定位，不代表数据库自增主键。',
    budget_limit DECIMAL(38,18) COMMENT '此步骤可使用的预算上限。',
    deadline TIMESTAMP COMMENT '任务或步骤的执行截止时间。',
    input_file_ids_text TEXT COMMENT '保存输入文件ids的可读说明或序列化文本，由应用负责格式校验。',
    output_requirements_text TEXT COMMENT '保存outputrequirements的可读说明或序列化文本，由应用负责格式校验。',
    metadata_text TEXT COMMENT '扩展元数据的序列化文本；由应用维护格式，不用于保存密钥。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (step_id)
) COMMENT='任务计划中的执行步骤及分配状态。';

CREATE TABLE task_step_dependencies (
    dependency_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    step_id VARCHAR(128) NOT NULL COMMENT '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。',
    depends_on_step_id VARCHAR(128) NOT NULL COMMENT '关联的依赖on步骤标识；本项目不使用外键，由应用事务校验关联关系。',
    dependency_type VARCHAR(64) NOT NULL COMMENT '记录依赖类型，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (dependency_id)
) COMMENT='任务步骤之间的前置依赖关系。';

CREATE TABLE task_participants (
    participant_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_id VARCHAR(128) COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_version_id VARCHAR(128) COMMENT '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。',
    user_id VARCHAR(128) COMMENT '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。',
    role_code VARCHAR(64) NOT NULL COMMENT '记录角色代码，具体取值由所属业务对象及应用校验规则确定。',
    payout_address VARCHAR(255) COMMENT '经核验后冻结的收款钱包地址。',
    quoted_amount DECIMAL(38,18) COMMENT '参与者提交的任务报价金额。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    accepted_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (participant_id)
) COMMENT='任务参与者、角色和报价记录。';

CREATE TABLE budget_reservations (
    reservation_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    step_id VARCHAR(128) COMMENT '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。',
    execution_id VARCHAR(128) COMMENT '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。',
    amount DECIMAL(38,18) NOT NULL COMMENT '该结算或预算记录对应的精确金额，不使用浮点数。',
    currency_code VARCHAR(64) NOT NULL COMMENT '记录计价单位代码，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    reason_code VARCHAR(128) NOT NULL COMMENT '记录原因代码，具体取值由所属业务对象及应用校验规则确定。',
    expires_at TIMESTAMP COMMENT '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。',
    released_at TIMESTAMP COMMENT '预留资金、资源或旧版本被释放的时间。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (reservation_id)
) COMMENT='执行期间的预算预留及释放记录。';

CREATE TABLE execution_runs (
    execution_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    step_id VARCHAR(128) NOT NULL COMMENT '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_version_id VARCHAR(128) NOT NULL COMMENT '关联的Agent版本标识；本项目不使用外键，由应用事务校验关联关系。',
    attempt INTEGER NOT NULL COMMENT '记录尝试，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    lease_owner VARCHAR(255) COMMENT '记录租约所有者，具体取值由所属业务对象及应用校验规则确定。',
    lease_expires_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    input_hash VARCHAR(255) COMMENT '本次执行冻结输入清单的摘要，用于发现输入变化。',
    output_hash VARCHAR(255) COMMENT '本次执行结果内容的摘要。',
    started_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    finished_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    failure_code VARCHAR(128) COMMENT '执行失败的稳定机器可读代码。',
    failure_text TEXT COMMENT '执行失败的可读原因；不得写入供应商密钥或钱包私钥。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (execution_id)
) COMMENT='每次 Agent 执行尝试和租约状态。';

CREATE TABLE execution_checkpoints (
    checkpoint_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    execution_id VARCHAR(128) NOT NULL COMMENT '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。',
    checkpoint_key VARCHAR(255) NOT NULL COMMENT '记录检查点键，具体取值由所属业务对象及应用校验规则确定。',
    checkpoint_data TEXT COMMENT '记录检查点数据，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (checkpoint_id)
) COMMENT='Agent 执行过程保存的恢复检查点。';

CREATE TABLE execution_events (
    execution_event_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    execution_id VARCHAR(128) NOT NULL COMMENT '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    step_id VARCHAR(128) NOT NULL COMMENT '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。',
    event_type VARCHAR(128) NOT NULL COMMENT '记录事件类型，具体取值由所属业务对象及应用校验规则确定。',
    event_data TEXT COMMENT '记录事件数据，具体取值由所属业务对象及应用校验规则确定。',
    occurred_at TIMESTAMP NOT NULL COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (execution_event_id)
) COMMENT='执行过程产生的状态和业务事件。';

CREATE TABLE outbox_events (
    outbox_event_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    event_type VARCHAR(128) NOT NULL COMMENT '记录事件类型，具体取值由所属业务对象及应用校验规则确定。',
    aggregate_type VARCHAR(128) NOT NULL COMMENT '记录聚合对象类型，具体取值由所属业务对象及应用校验规则确定。',
    aggregate_id VARCHAR(128) NOT NULL COMMENT '关联的聚合对象标识；本项目不使用外键，由应用事务校验关联关系。',
    task_id VARCHAR(128) COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    payload_text TEXT NOT NULL COMMENT '保存载荷的可读说明或序列化文本，由应用负责格式校验。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    available_at TIMESTAMP NOT NULL COMMENT '事件或删除任务允许再次处理的最早时间。',
    published_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    attempt_count INTEGER NOT NULL COMMENT '记录尝试数量；由应用在更新时检查范围和并发一致性。',
    last_error TEXT COMMENT '最近一次后台处理失败的可读原因。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (outbox_event_id)
) COMMENT='等待投递到外部服务的可靠事件。';

CREATE TABLE artifacts (
    artifact_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    step_id VARCHAR(128) COMMENT '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。',
    execution_id VARCHAR(128) COMMENT '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。',
    file_id VARCHAR(128) NOT NULL COMMENT '关联的文件标识；本项目不使用外键，由应用事务校验关联关系。',
    artifact_type VARCHAR(128) NOT NULL COMMENT '记录交付物类型，具体取值由所属业务对象及应用校验规则确定。',
    name VARCHAR(500) COMMENT '记录名称，具体取值由所属业务对象及应用校验规则确定。',
    sha256 VARCHAR(255) NOT NULL COMMENT '文件内容的 SHA-256 摘要，用于上传和下载完整性校验。',
    version_no VARCHAR(64) NOT NULL COMMENT '记录版本编号，用于排序或定位，不代表数据库自增主键。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (artifact_id)
) COMMENT='Agent 提交的任务交付物索引。';

CREATE TABLE task_artifacts (
    task_artifact_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    artifact_id VARCHAR(128) NOT NULL COMMENT '关联的交付物标识；本项目不使用外键，由应用事务校验关联关系。',
    relation_type VARCHAR(64) NOT NULL COMMENT '记录关联类型，具体取值由所属业务对象及应用校验规则确定。',
    step_id VARCHAR(128) COMMENT '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。',
    access_scope_text TEXT COMMENT '访问范围规则的序列化内容。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (task_artifact_id)
) COMMENT='交付物与任务约定版本的关联及访问范围。';

CREATE TABLE reviews (
    review_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    reviewer_user_id VARCHAR(128) COMMENT '关联的验收人用户标识；本项目不使用外键，由应用事务校验关联关系。',
    reviewer_wallet VARCHAR(255) COMMENT '记录验收人钱包，具体取值由所属业务对象及应用校验规则确定。',
    review_type VARCHAR(64) NOT NULL COMMENT '记录验收类型，具体取值由所属业务对象及应用校验规则确定。',
    decision VARCHAR(64) NOT NULL COMMENT '记录决定，具体取值由所属业务对象及应用校验规则确定。',
    score_text TEXT COMMENT '保存评分的可读说明或序列化文本，由应用负责格式校验。',
    feedback_text TEXT COMMENT '保存反馈的可读说明或序列化文本，由应用负责格式校验。',
    artifact_ids_text TEXT COMMENT '保存交付物ids的可读说明或序列化文本，由应用负责格式校验。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (review_id)
) COMMENT='任务交付物的验收、评分和反馈。';

CREATE TABLE disputes (
    dispute_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) NOT NULL COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    opened_by_user_id VARCHAR(128) COMMENT '关联的发起by用户标识；本项目不使用外键，由应用事务校验关联关系。',
    opened_by_wallet VARCHAR(255) COMMENT '记录发起by钱包，具体取值由所属业务对象及应用校验规则确定。',
    reason_code VARCHAR(128) NOT NULL COMMENT '记录原因代码，具体取值由所属业务对象及应用校验规则确定。',
    evidence_text TEXT COMMENT '保存证据的可读说明或序列化文本，由应用负责格式校验。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    resolution_text TEXT COMMENT '保存处理结果的可读说明或序列化文本，由应用负责格式校验。',
    resolved_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (dispute_id)
) COMMENT='任务资金或交付争议及处理结果。';

CREATE TABLE model_selections (
    selection_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    step_id VARCHAR(128) COMMENT '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。',
    execution_id VARCHAR(128) COMMENT '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    policy_id VARCHAR(128) COMMENT '关联的策略标识；本项目不使用外键，由应用事务校验关联关系。',
    channel_id VARCHAR(128) NOT NULL COMMENT '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。',
    channel_model_id VARCHAR(128) COMMENT '关联的渠道模型标识；本项目不使用外键，由应用事务校验关联关系。',
    model_name VARCHAR(255) NOT NULL COMMENT '记录模型名称，具体取值由所属业务对象及应用校验规则确定。',
    credential_id VARCHAR(128) COMMENT '关联的凭证标识；本项目不使用外键，由应用事务校验关联关系。',
    credential_version VARCHAR(128) COMMENT '记录凭证版本，具体取值由所属业务对象及应用校验规则确定。',
    selection_reason TEXT COMMENT '记录选择原因，具体取值由所属业务对象及应用校验规则确定。',
    privacy_check VARCHAR(32) NOT NULL COMMENT '本次模型选择是否通过任务隐私规则检查。',
    budget_check VARCHAR(32) NOT NULL COMMENT '本次模型选择是否通过预算检查。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (selection_id)
) COMMENT='一次模型调用所选策略、渠道和凭证版本。';

CREATE TABLE model_calls (
    call_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    selection_id VARCHAR(128) NOT NULL COMMENT '关联的选择标识；本项目不使用外键，由应用事务校验关联关系。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    step_id VARCHAR(128) COMMENT '关联的步骤标识；本项目不使用外键，由应用事务校验关联关系。',
    execution_id VARCHAR(128) COMMENT '关联的执行标识；本项目不使用外键，由应用事务校验关联关系。',
    agent_id VARCHAR(128) NOT NULL COMMENT '关联的Agent标识；本项目不使用外键，由应用事务校验关联关系。',
    channel_id VARCHAR(128) NOT NULL COMMENT '关联的渠道标识；本项目不使用外键，由应用事务校验关联关系。',
    model_name VARCHAR(255) NOT NULL COMMENT '记录模型名称，具体取值由所属业务对象及应用校验规则确定。',
    request_id VARCHAR(128) NOT NULL COMMENT '关联的请求标识；本项目不使用外键，由应用事务校验关联关系。',
    retry_of_call_id VARCHAR(128) COMMENT '关联的重试of调用标识；本项目不使用外键，由应用事务校验关联关系。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    input_tokens BIGINT COMMENT '记录输入数量，用于上下文或用量核算。',
    output_tokens BIGINT COMMENT '记录output数量，用于上下文或用量核算。',
    estimated_cost DECIMAL(38,18) COMMENT '模型请求费用的估算值，按平台精确金额格式保存。',
    actual_cost DECIMAL(38,18) COMMENT '供应商返回或对账确认的实际模型费用。',
    usage_status VARCHAR(32) NOT NULL COMMENT '记录用量状态，具体取值由所属业务对象及应用校验规则确定。',
    error_code VARCHAR(128) COMMENT '失败或拒绝结果的稳定机器可读代码。',
    error_text TEXT COMMENT '错误的可读说明；不得包含认证令牌或完整密钥。',
    started_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    finished_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (call_id)
) COMMENT='模型请求、用量、费用和结果记录。';

CREATE TABLE settlement_transactions (
    settlement_transaction_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    task_version_id VARCHAR(128) COMMENT '关联的任务版本标识；本项目不使用外键，由应用事务校验关联关系。',
    transaction_type VARCHAR(64) NOT NULL COMMENT '记录交易类型，具体取值由所属业务对象及应用校验规则确定。',
    network VARCHAR(64) NOT NULL COMMENT '记录网络，具体取值由所属业务对象及应用校验规则确定。',
    program_id VARCHAR(255) COMMENT '关联的程序标识；本项目不使用外键，由应用事务校验关联关系。',
    transaction_signature VARCHAR(255) COMMENT '链上交易签名，用于查询确认状态。',
    amount DECIMAL(38,18) COMMENT '该结算或预算记录对应的精确金额，不使用浮点数。',
    asset_mint VARCHAR(255) COMMENT '记录assetmint，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    intent_payload TEXT COMMENT '记录意图载荷，具体取值由所属业务对象及应用校验规则确定。',
    confirmation_data TEXT COMMENT '记录确认数据，具体取值由所属业务对象及应用校验规则确定。',
    error_code VARCHAR(128) COMMENT '失败或拒绝结果的稳定机器可读代码。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (settlement_transaction_id)
) COMMENT='链上结算交易及最终确认状态。';

CREATE TABLE settlement_events (
    settlement_event_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    settlement_transaction_id VARCHAR(128) COMMENT '关联的结算交易标识；本项目不使用外键，由应用事务校验关联关系。',
    task_id VARCHAR(128) NOT NULL COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    network VARCHAR(64) NOT NULL COMMENT '记录网络，具体取值由所属业务对象及应用校验规则确定。',
    event_type VARCHAR(128) NOT NULL COMMENT '记录事件类型，具体取值由所属业务对象及应用校验规则确定。',
    chain_slot BIGINT COMMENT '核验链上账户或交易时记录的 slot。',
    transaction_signature VARCHAR(255) COMMENT '链上交易签名，用于查询确认状态。',
    event_data TEXT COMMENT '记录事件数据，具体取值由所属业务对象及应用校验规则确定。',
    observed_at TIMESTAMP NOT NULL COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (settlement_event_id)
) COMMENT='从链上观察到的结算事件记录。';

CREATE TABLE idempotency_keys (
    idempotency_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    actor_id VARCHAR(128) NOT NULL COMMENT '关联的操作者标识；本项目不使用外键，由应用事务校验关联关系。',
    idempotency_key VARCHAR(255) NOT NULL COMMENT '由调用方提供的幂等标识，用于安全重试同一操作。',
    request_hash VARCHAR(255) NOT NULL COMMENT '幂等请求正文的摘要；相同幂等键不得对应不同摘要。',
    operation_code VARCHAR(128) NOT NULL COMMENT '记录操作代码，具体取值由所属业务对象及应用校验规则确定。',
    response_status VARCHAR(32) NOT NULL COMMENT '记录响应状态，具体取值由所属业务对象及应用校验规则确定。',
    response_body TEXT COMMENT '记录响应正文，具体取值由所属业务对象及应用校验规则确定。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    expires_at TIMESTAMP COMMENT '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (idempotency_id)
) COMMENT='写操作幂等键及首次响应快照。';

CREATE TABLE notifications (
    notification_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    user_id VARCHAR(128) COMMENT '关联的用户标识；本项目不使用外键，由应用事务校验关联关系。',
    organization_id VARCHAR(128) COMMENT '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。',
    task_id VARCHAR(128) COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    notification_type VARCHAR(128) NOT NULL COMMENT '记录通知类型，具体取值由所属业务对象及应用校验规则确定。',
    title VARCHAR(500) NOT NULL COMMENT '记录标题，具体取值由所属业务对象及应用校验规则确定。',
    body_text TEXT COMMENT '保存正文的可读说明或序列化文本，由应用负责格式校验。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    delivered_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (notification_id)
) COMMENT='发给用户或组织的站内通知。';

CREATE TABLE audit_events (
    audit_event_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    actor_id VARCHAR(128) COMMENT '关联的操作者标识；本项目不使用外键，由应用事务校验关联关系。',
    actor_type VARCHAR(64) COMMENT '记录操作者类型，具体取值由所属业务对象及应用校验规则确定。',
    action_code VARCHAR(128) NOT NULL COMMENT '记录操作代码，具体取值由所属业务对象及应用校验规则确定。',
    resource_type VARCHAR(128) NOT NULL COMMENT '记录资源类型，具体取值由所属业务对象及应用校验规则确定。',
    resource_id VARCHAR(128) NOT NULL COMMENT '关联的资源标识；本项目不使用外键，由应用事务校验关联关系。',
    request_id VARCHAR(128) COMMENT '关联的请求标识；本项目不使用外键，由应用事务校验关联关系。',
    task_id VARCHAR(128) COMMENT '关联的任务标识；本项目不使用外键，由应用事务校验关联关系。',
    details_text TEXT COMMENT '保存详情的可读说明或序列化文本，由应用负责格式校验。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (audit_event_id)
) COMMENT='操作者对平台资源执行的审计事件。';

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
