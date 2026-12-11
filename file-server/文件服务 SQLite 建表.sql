-- Agent Platform 文件服务 SQLite 建表 SQL
-- 版本：0.2；日期：2026-12-11
-- 说明：SQLite 只保存文件元数据、授权和恢复状态；实际内容保存在 objects/。
-- 本文件使用 SQLite 支持的中文 -- 行注释说明表和字段；SQLite 不会将其保存为可查询的 COMMENT 元数据。
-- 时间列统一保存为 UTC Unix 秒的 20 位补零文本，应用按此格式生成并比较时间。
-- 本文件不声明外键，引用完整性由文件服务应用层检查；不把大文件写入 BLOB。
-- 表 files：文件元数据、对象路径、版本指针和生命周期状态。
CREATE TABLE IF NOT EXISTS files (
    -- 字段 file_id：文件服务生成的文件唯一编号，用于查询元数据和定位磁盘对象。
    -- 主键字段：file_id 用于唯一定位本表记录。
    file_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 owner_id：上传者或所属用户的业务编号；由平台应用层解释，不设置数据库外键。
    owner_id TEXT,
    -- 字段 task_id：关联的任务编号；为空表示文件尚未绑定到某个任务。
    task_id TEXT,
    -- 字段 original_name：上传请求提供的原始名称，用于留档；不能直接拼接成磁盘路径。
    original_name TEXT NOT NULL,
    -- 字段 safe_display_name：清理路径和响应头危险字符后的文件名，用于页面展示及下载响应。
    safe_display_name TEXT NOT NULL,
    -- 字段 content_type：服务端判定的媒体类型；读取时仍需按预览白名单决定 inline 或下载。
    content_type TEXT,
    -- 字段 size_bytes：已完成文件内容的总字节数；上传未完成时为零或尚未最终核验。
    size_bytes INTEGER NOT NULL,
    -- 字段 sha256：服务端计算的完整文件 SHA-256 十六进制摘要；上传完成并校验后写入。
    sha256 TEXT,
    -- 字段 current_version：当前生效的版本编号文本，例如首个版本为 1；不是 file_version_id。
    current_version TEXT NOT NULL,
    -- 字段 object_path：文件在 objects 目录下的相对路径；不得保存客户端路径或磁盘绝对路径。
    object_path TEXT,
    -- 字段 object_state：磁盘对象状态，例如 temporary、present 或 missing，由文件服务维护。
    object_state TEXT NOT NULL,
    -- 字段 file_state：文件业务生命周期状态，例如 uploading、available、deleting、deleted 或 failed。
    file_state TEXT NOT NULL,
    -- 字段 access_scope：文件预期的访问范围标记；实际访问仍必须由授权记录和应用权限检查决定。
    access_scope TEXT,
    -- 字段 retention_until：保留期结束时间；未到该时间时，文件服务不得执行物理删除。
    retention_until TEXT,
    -- 字段 created_at：文件元数据首次创建时间，按本文件约定的 UTC 时间文本格式保存。
    created_at TEXT NOT NULL,
    -- 字段 updated_at：文件元数据最近一次成功变更时间，按本文件约定的 UTC 时间文本格式保存。
    updated_at TEXT NOT NULL,
    -- 字段 deleted_at：文件被标记删除的时间；为空表示尚未进入已删除状态。
    deleted_at TEXT,
    -- 字段 metadata_text：文件扩展属性的序列化文本，例如来源或标签；不得保存 API 密钥、令牌或私钥。
    metadata_text TEXT
);

-- 表 file_versions：文件内容每个版本的摘要和磁盘对象信息。
CREATE TABLE IF NOT EXISTS file_versions (
    -- 字段 file_version_id：文件版本记录的唯一编号，由文件服务生成。
    -- 主键字段：file_version_id 用于唯一定位本表记录。
    file_version_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 file_id：该版本所属的文件编号；关联关系由文件服务事务和应用逻辑校验。
    file_id TEXT NOT NULL,
    -- 字段 version_no：同一文件内可读、可排序的版本编号文本，例如 1、2；联合 file_id 唯一。
    version_no TEXT NOT NULL,
    -- 字段 original_name：该版本上传时提供的原始文件名，用于版本历史留档。
    original_name TEXT NOT NULL,
    -- 字段 safe_display_name：该版本经过安全清理的显示文件名，用于预览和下载响应。
    safe_display_name TEXT NOT NULL,
    -- 字段 content_type：该版本由服务端判定的媒体类型。
    content_type TEXT,
    -- 字段 size_bytes：该版本实际内容的字节数，完成上传和校验后写入。
    size_bytes INTEGER NOT NULL,
    -- 字段 sha256：该版本完整内容的 SHA-256 十六进制摘要，用于完整性校验。
    sha256 TEXT,
    -- 字段 object_path：该版本内容在 objects 目录下的相对路径。
    object_path TEXT,
    -- 字段 object_state：该版本磁盘对象的当前状态，例如 temporary、present 或 missing。
    object_state TEXT NOT NULL,
    -- 字段 created_at：该版本记录创建时间，按本文件约定的 UTC 时间文本格式保存。
    created_at TEXT NOT NULL,
    -- 字段 verified_at：该版本内容通过大小和摘要校验的时间；未验证时为空。
    verified_at TEXT,
    -- 字段 deleted_at：该版本对象或记录被标记删除的时间；为空表示未标记删除。
    deleted_at TEXT,
    -- 字段 metadata_text：该版本的扩展属性序列化文本；不得保存 API 密钥、令牌或私钥。
    metadata_text TEXT
);

-- 表 upload_sessions：分块上传会话的进度、校验和恢复信息。
CREATE TABLE IF NOT EXISTS upload_sessions (
    -- 字段 upload_session_id：一次上传流程的唯一编号，用于继续上传、完成上传或查询进度。
    -- 主键字段：upload_session_id 用于唯一定位本表记录。
    upload_session_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 file_id：本次上传要生成或更新的文件编号。
    file_id TEXT NOT NULL,
    -- 字段 file_version_id：本次上传对应的文件版本记录编号。
    file_version_id TEXT NOT NULL,
    -- 字段 temp_path：尚未完成校验的临时内容相对路径；上传完成后由服务端迁移为正式对象。
    temp_path TEXT NOT NULL,
    -- 字段 expected_size_bytes：上传方声明的文件总字节数；完成时必须由服务端对照实际内容核验。
    expected_size_bytes INTEGER,
    -- 字段 expected_sha256：上传方可选提供的预期 SHA-256 摘要；完成时与服务端计算结果比较。
    expected_sha256 TEXT,
    -- 字段 received_size_bytes：当前已成功接收并写入临时内容的累计字节数。
    received_size_bytes INTEGER NOT NULL,
    -- 字段 received_parts：兼容逐分片协议的分片数；当前偏移续传流程以临时文件长度和 received_size_bytes 为准，不逐个 HTTP 数据块登记到 upload_parts。
    received_parts INTEGER NOT NULL,
    -- 字段 status：上传会话状态；当前流程使用 open、completed、cancelled 和 expired。
    status TEXT NOT NULL,
    -- 字段 expires_at：上传会话失效时间；失效后不能继续写入，恢复流程可清理其临时对象。
    expires_at TEXT NOT NULL,
    -- 字段 created_at：上传会话创建时间，按本文件约定的 UTC 时间文本格式保存。
    created_at TEXT NOT NULL,
    -- 字段 updated_at：上传进度最近一次变更时间，按本文件约定的 UTC 时间文本格式保存。
    updated_at TEXT NOT NULL,
    -- 字段 completed_at：上传成功完成并通过校验的时间；未完成时为空。
    completed_at TEXT,
    -- 字段 failure_text：上传失败或过期的可读原因；不得包含 API 密钥、访问令牌或其他秘密。
    failure_text TEXT
);

-- 表 upload_parts：分块上传的序号、偏移、摘要和临时文件状态。
CREATE TABLE IF NOT EXISTS upload_parts (
    -- 字段 upload_part_id：单个上传分片记录的唯一编号，由文件服务生成。
    -- 主键字段：upload_part_id 用于唯一定位本表记录。
    upload_part_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 upload_session_id：该分片所属的上传会话编号。
    upload_session_id TEXT NOT NULL,
    -- 字段 part_no：分片在上传会话内的序号，用于排序并防止同一会话重复登记序号。
    part_no INTEGER NOT NULL,
    -- 字段 offset_bytes：该分片在完整文件中的起始字节偏移。
    offset_bytes INTEGER NOT NULL,
    -- 字段 size_bytes：该分片实际接收的数据字节数。
    size_bytes INTEGER NOT NULL,
    -- 字段 part_sha256：该分片内容的 SHA-256 摘要，用于校验分片完整性和重复提交。
    part_sha256 TEXT,
    -- 字段 temp_path：该分片临时内容在服务数据目录内的相对路径。
    temp_path TEXT,
    -- 字段 status：分片处理状态，用于区分已接收、待处理或失败的分片。
    status TEXT NOT NULL,
    -- 字段 created_at：分片记录创建时间，按本文件约定的 UTC 时间文本格式保存。
    created_at TEXT NOT NULL,
    -- 字段 completed_at：该分片写入并完成校验的时间；尚未完成时为空。
    completed_at TEXT
);

-- 表 access_grants：限时文件授权摘要、范围、次数和撤销状态。
CREATE TABLE IF NOT EXISTS access_grants (
    -- 字段 grant_id：文件访问授权记录的唯一编号，用于撤销和审计授权。
    -- 主键字段：grant_id 用于唯一定位本表记录。
    grant_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 file_id：此授权允许访问的文件编号。
    file_id TEXT NOT NULL,
    -- 字段 file_version_id：可选的固定版本编号；为空时由应用按当前文件版本规则处理。
    file_version_id TEXT,
    -- 字段 token_digest：访问令牌的 SHA-256 摘要；原始令牌只在签发响应中返回，不写入数据库。
    token_digest TEXT NOT NULL,
    -- 字段 action：此令牌允许执行的动作，例如 read 或 download；请求动作必须匹配。
    action TEXT NOT NULL,
    -- 字段 subject_id：获准使用令牌的用户、Agent 或其他主体编号；为空表示不绑定单一主体。
    subject_id TEXT,
    -- 字段 task_id：授权对应的任务编号；用于将文件访问限制在任务范围内。
    task_id TEXT,
    -- 字段 step_id：授权对应的任务步骤编号；用于进一步限定到单个执行步骤。
    step_id TEXT,
    -- 字段 max_uses：允许成功使用的次数上限；为空表示不按次数限制，仍受有效期和撤销状态约束。
    max_uses INTEGER,
    -- 字段 used_count：此授权已成功使用的次数；每次授权成功后原子递增。
    used_count INTEGER NOT NULL,
    -- 字段 expires_at：授权失效时间；过期令牌不得访问文件。
    expires_at TEXT NOT NULL,
    -- 字段 revoked_at：授权被撤销的时间；为空表示尚未撤销。
    revoked_at TEXT,
    -- 字段 created_at：授权签发时间，按本文件约定的 UTC 时间文本格式保存。
    created_at TEXT NOT NULL,
    -- 字段 last_used_at：授权最近一次成功使用时间；尚未使用时为空。
    last_used_at TEXT,
    -- 字段 metadata_text：授权用途的补充说明序列化文本；不得保存原始令牌或其他秘密。
    metadata_text TEXT
);

-- 表 share_links：授权访问链接的显示名称和路由版本。
CREATE TABLE IF NOT EXISTS share_links (
    -- 字段 share_link_id：可分享访问链接记录的唯一编号。
    -- 主键字段：share_link_id 用于唯一定位本表记录。
    share_link_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 grant_id：该链接使用的访问授权编号；链接权限由对应授权控制。
    grant_id TEXT NOT NULL,
    -- 字段 display_name：链接展示时使用的文件名；只用于显示，不参与对象路径定位。
    display_name TEXT NOT NULL,
    -- 字段 path_token_version：分享链接路由格式的版本标记，用于兼容不同版本的链接生成规则。
    path_token_version TEXT NOT NULL,
    -- 字段 status：分享链接状态；应用据此判断链接是否启用或已停用。
    status TEXT NOT NULL,
    -- 字段 created_at：分享链接创建时间，按本文件约定的 UTC 时间文本格式保存。
    created_at TEXT NOT NULL,
    -- 字段 updated_at：分享链接最近一次变更时间，按本文件约定的 UTC 时间文本格式保存。
    updated_at TEXT NOT NULL
);

-- 表 deletion_jobs：待执行或重试的磁盘对象删除任务。
CREATE TABLE IF NOT EXISTS deletion_jobs (
    -- 字段 deletion_job_id：磁盘对象清理任务的唯一编号，用于安全重试和追踪处理结果。
    -- 主键字段：deletion_job_id 用于唯一定位本表记录。
    deletion_job_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 file_id：清理任务对应的文件编号。
    file_id TEXT NOT NULL,
    -- 字段 file_version_id：可选的待清理文件版本编号；为空时按 object_path 指向对象处理。
    file_version_id TEXT,
    -- 字段 object_path：待删除对象在 objects 目录下的相对路径；执行前必须再次校验路径边界。
    object_path TEXT NOT NULL,
    -- 字段 reason_code：创建清理任务的原因代码，例如 user_requested 或 recovered_delete。
    reason_code TEXT NOT NULL,
    -- 字段 status：清理任务状态；当前流程使用 pending、processing 和 completed。
    status TEXT NOT NULL,
    -- 字段 available_at：任务可被后台领取或再次重试的最早时间。
    available_at TEXT NOT NULL,
    -- 字段 attempt_count：后台尝试删除该对象的累计次数。
    attempt_count INTEGER NOT NULL,
    -- 字段 last_error：最近一次清理失败原因，供重试诊断；不得记录秘密凭证。
    last_error TEXT,
    -- 字段 created_at：清理任务创建时间，按本文件约定的 UTC 时间文本格式保存。
    created_at TEXT NOT NULL,
    -- 字段 completed_at：对象确认清理完成的时间；仍待处理或失败时为空。
    completed_at TEXT
);

-- 表 quarantine_objects：恢复扫描发现并等待人工处理的孤立对象。
CREATE TABLE IF NOT EXISTS quarantine_objects (
    -- 字段 quarantine_id：隔离对象记录的唯一编号，用于跟踪恢复扫描发现的问题文件。
    -- 主键字段：quarantine_id 用于唯一定位本表记录。
    quarantine_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 discovered_path：恢复扫描发现的对象相对路径；不得将不可信路径直接用于文件操作。
    discovered_path TEXT NOT NULL,
    -- 字段 file_id：从对象名称或元数据识别出的文件编号；无法识别时为空。
    file_id TEXT,
    -- 字段 reason_code：对象被隔离的原因代码，例如 object_without_metadata。
    reason_code TEXT NOT NULL,
    -- 字段 size_bytes：扫描时读取到的对象字节数；对象不可读或不存在时为空。
    size_bytes INTEGER,
    -- 字段 sha256：扫描时计算的对象内容 SHA-256 摘要；未完成计算时为空。
    sha256 TEXT,
    -- 字段 status：隔离记录处理状态；pending 表示尚待检查，处理后由应用更新。
    status TEXT NOT NULL,
    -- 字段 discovered_at：恢复流程发现该对象的时间，按本文件约定的 UTC 时间文本格式保存。
    discovered_at TEXT NOT NULL,
    -- 字段 resolved_at：隔离问题完成处置的时间；尚未处置时为空。
    resolved_at TEXT,
    -- 字段 resolution_text：处置动作及结果的可读说明，例如恢复关联或确认删除。
    resolution_text TEXT
);

-- 表 file_references：文件被任务、执行或其他业务对象引用的记录。
CREATE TABLE IF NOT EXISTS file_references (
    -- 字段 reference_id：文件引用关系的唯一编号，用于独立释放和审计引用。
    -- 主键字段：reference_id 用于唯一定位本表记录。
    reference_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 file_id：被任务、执行记录或其他业务对象引用的文件编号。
    file_id TEXT NOT NULL,
    -- 字段 file_version_id：可选的固定文件版本编号；为空时引用当前文件版本。
    file_version_id TEXT,
    -- 字段 source_type：引用来源类别；当前接口允许 task、execution 或 audit。
    source_type TEXT NOT NULL,
    -- 字段 source_id：引用来源对象的业务编号，例如任务编号或执行编号。
    source_id TEXT NOT NULL,
    -- 字段 reference_type：引用在来源业务中的用途名称，例如输入文件、交付文件或验收证据。
    reference_type TEXT NOT NULL,
    -- 字段 status：引用状态；active 表示该引用仍阻止文件被普通删除。
    status TEXT NOT NULL,
    -- 字段 created_at：引用建立时间，按本文件约定的 UTC 时间文本格式保存。
    created_at TEXT NOT NULL,
    -- 字段 released_at：引用被明确释放的时间；仍处于 active 时为空。
    released_at TEXT
);

-- 表 file_audit_events：文件访问、授权、上传和删除的审计记录。
CREATE TABLE IF NOT EXISTS file_audit_events (
    -- 字段 audit_event_id：单条文件服务审计事件的唯一编号。
    -- 主键字段：audit_event_id 用于唯一定位本表记录。
    audit_event_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 file_id：事件涉及的文件编号；系统级事件或文件创建前事件可为空。
    file_id TEXT,
    -- 字段 file_version_id：事件涉及的文件版本编号；不针对特定版本时为空。
    file_version_id TEXT,
    -- 字段 grant_id：事件使用或撤销的授权编号；不涉及授权时为空。
    grant_id TEXT,
    -- 字段 actor_id：执行操作的用户、Agent 或服务编号；无法识别时为空。
    actor_id TEXT,
    -- 字段 action_code：发生的业务动作代码，例如上传、读取、授权或删除操作。
    action_code TEXT NOT NULL,
    -- 字段 request_id：触发该动作的 HTTP 请求追踪编号；异步系统操作可为空。
    request_id TEXT,
    -- 字段 result_code：动作处理结果代码，用于区分成功、拒绝和失败原因。
    result_code TEXT NOT NULL,
    -- 字段 details_text：不含秘密凭证的审计补充信息，可保存经过筛选的序列化详情。
    details_text TEXT,
    -- 字段 created_at：审计事件发生时间，按本文件约定的 UTC 时间文本格式保存。
    created_at TEXT NOT NULL
);

-- 表 storage_quotas：用户或组织的文件数量和容量配额统计。
CREATE TABLE IF NOT EXISTS storage_quotas (
    -- 字段 quota_id：单个用户或组织配额记录的唯一编号。
    -- 主键字段：quota_id 用于唯一定位本表记录。
    quota_id TEXT NOT NULL PRIMARY KEY,
    -- 字段 subject_type：配额归属主体类别，例如 user 或 organization。
    subject_type TEXT NOT NULL,
    -- 字段 subject_id：适用该配额的用户或组织业务编号；与 subject_type 组合唯一。
    subject_id TEXT NOT NULL,
    -- 字段 max_bytes：该主体允许占用的最大存储字节数。
    max_bytes INTEGER NOT NULL,
    -- 字段 used_bytes：该主体当前已计入配额的存储字节数。
    used_bytes INTEGER NOT NULL,
    -- 字段 max_files：该主体允许保存的最大文件数量。
    max_files INTEGER NOT NULL,
    -- 字段 used_files：该主体当前已计入配额的文件数量。
    used_files INTEGER NOT NULL,
    -- 字段 status：配额规则状态；应用可据此启用、停用或调整该主体的限制。
    status TEXT NOT NULL,
    -- 字段 updated_at：配额数值或状态最近一次变更时间，按本文件约定的 UTC 时间文本格式保存。
    updated_at TEXT NOT NULL
);

-- 查询索引 idx_files_owner：按 files 表的 owner_id 查找记录。
CREATE INDEX IF NOT EXISTS idx_files_owner ON files (owner_id);
-- 查询索引 idx_files_task：按 files 表的 task_id 查找记录。
CREATE INDEX IF NOT EXISTS idx_files_task ON files (task_id);
-- 查询索引 idx_files_state：按 files 表的 file_state, object_state 查找记录。
CREATE INDEX IF NOT EXISTS idx_files_state ON files (file_state, object_state);
-- 查询索引 idx_file_versions_file：按 file_versions 表的 file_id 查找记录。
CREATE INDEX IF NOT EXISTS idx_file_versions_file ON file_versions (file_id);
-- 查询索引 idx_upload_sessions_status：按 upload_sessions 表的 status, expires_at 查找记录。
CREATE INDEX IF NOT EXISTS idx_upload_sessions_status ON upload_sessions (status, expires_at);
-- 查询索引 idx_upload_parts_session：按 upload_parts 表的 upload_session_id, part_no 查找记录。
CREATE INDEX IF NOT EXISTS idx_upload_parts_session ON upload_parts (upload_session_id, part_no);
-- 查询索引 idx_access_grants_token：按 access_grants 表的 token_digest 查找记录。
CREATE INDEX IF NOT EXISTS idx_access_grants_token ON access_grants (token_digest);
-- 查询索引 idx_access_grants_file：按 access_grants 表的 file_id 查找记录。
CREATE INDEX IF NOT EXISTS idx_access_grants_file ON access_grants (file_id);
-- 查询索引 idx_access_grants_expiry：按 access_grants 表的 expires_at, revoked_at 查找记录。
CREATE INDEX IF NOT EXISTS idx_access_grants_expiry ON access_grants (expires_at, revoked_at);
-- 查询索引 idx_share_links_grant：按 share_links 表的 grant_id 查找记录。
CREATE INDEX IF NOT EXISTS idx_share_links_grant ON share_links (grant_id);
-- 查询索引 idx_deletion_jobs_status：按 deletion_jobs 表的 status, available_at 查找记录。
CREATE INDEX IF NOT EXISTS idx_deletion_jobs_status ON deletion_jobs (status, available_at);
-- 查询索引 idx_quarantine_status：按 quarantine_objects 表的 status 查找记录。
CREATE INDEX IF NOT EXISTS idx_quarantine_status ON quarantine_objects (status);
-- 查询索引 idx_file_references_source：按 file_references 表的 source_type, source_id 查找记录。
CREATE INDEX IF NOT EXISTS idx_file_references_source ON file_references (source_type, source_id);
-- 查询索引 idx_file_references_file：按 file_references 表的 file_id, status 查找记录。
CREATE INDEX IF NOT EXISTS idx_file_references_file ON file_references (file_id, status);
-- 查询索引 idx_file_audit_file：按 file_audit_events 表的 file_id, created_at 查找记录。
CREATE INDEX IF NOT EXISTS idx_file_audit_file ON file_audit_events (file_id, created_at);
-- 查询索引 idx_quota_subject：按 storage_quotas 表的 subject_type, subject_id 查找记录。
CREATE INDEX IF NOT EXISTS idx_quota_subject ON storage_quotas (subject_type, subject_id);
-- 唯一索引 uq_file_version：按 file_versions 表的 file_id, version_no 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX IF NOT EXISTS uq_file_version ON file_versions (file_id, version_no);
-- 唯一索引 uq_upload_part：按 upload_parts 表的 upload_session_id, part_no 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX IF NOT EXISTS uq_upload_part ON upload_parts (upload_session_id, part_no);
-- 唯一索引 uq_grant_token_digest：按 access_grants 表的 token_digest 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX IF NOT EXISTS uq_grant_token_digest ON access_grants (token_digest);
-- 唯一索引 uq_quota_subject：按 storage_quotas 表的 subject_type, subject_id 查找记录，并阻止重复组合。
CREATE UNIQUE INDEX IF NOT EXISTS uq_quota_subject ON storage_quotas (subject_type, subject_id);
