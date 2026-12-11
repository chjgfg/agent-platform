-- 目标：MySQL 8.0+；本增量中的表和字段 COMMENT 直接写在建表语句中。
-- 邀请绑定已经注册的平台用户。收件人本人确认后才能获得组织权限。
-- 不发送邮件、不保存邀请口令、不使用外键。
CREATE TABLE organization_invitations (
    invitation_id VARCHAR(128) NOT NULL COMMENT '本表记录的唯一标识，由应用生成，不使用数据库自增。',
    organization_id VARCHAR(128) NOT NULL COMMENT '关联的组织标识；本项目不使用外键，由应用事务校验关联关系。',
    inviter_user_id VARCHAR(128) NOT NULL COMMENT '关联的邀请人用户标识；本项目不使用外键，由应用事务校验关联关系。',
    recipient_user_id VARCHAR(128) NOT NULL COMMENT '关联的收件人用户标识；本项目不使用外键，由应用事务校验关联关系。',
    role_code VARCHAR(64) NOT NULL COMMENT '记录角色代码，具体取值由所属业务对象及应用校验规则确定。',
    status VARCHAR(32) NOT NULL COMMENT '记录所属业务对象当前生命周期状态；允许值由应用状态机定义。',
    expires_at TIMESTAMP NOT NULL COMMENT '此记录失效时间；到期后应用不得继续使用，统一按 UTC 保存。',
    accepted_at TIMESTAMP COMMENT '记录相关业务动作发生或生效的时间，统一由应用按 UTC 写入。',
    revoked_at TIMESTAMP COMMENT '授权或凭证被撤销的时间；为空表示尚未撤销。',
    created_at TIMESTAMP NOT NULL COMMENT '本条记录创建时间，统一按 UTC 保存。',
    updated_at TIMESTAMP NOT NULL COMMENT '本条记录最近一次成功修改时间，统一按 UTC 保存。',
    -- 主键：唯一定位本表记录；不设置外键级联行为。
    PRIMARY KEY (invitation_id)
) COMMENT='组织邀请对象、角色、状态和有效期限。';
-- 查询索引 idx_invitation_recipient：按 organization_invitations 表的 recipient_user_id, status 查找记录。
CREATE INDEX idx_invitation_recipient ON organization_invitations (recipient_user_id, status);
-- 查询索引 idx_invitation_organization：按 organization_invitations 表的 organization_id, status 查找记录。
CREATE INDEX idx_invitation_organization ON organization_invitations (organization_id, status);
