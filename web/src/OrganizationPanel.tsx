import { useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { ApiError, request } from './api';
import type { Organization, OrganizationDetail, OrganizationInvitation } from './api';

type Props = {
  token: string; userId: string; administrator: boolean;
  act: (work: () => Promise<void>) => Promise<void>;
  onInvalidate: () => void;
  onChanged: () => Promise<void>;
};
type PendingWrite = { path: string; method: string; body?: unknown };

// 组织成员版本来自服务端，每次修改都带上当前版本，避免旧页面覆盖新权限。
export function OrganizationPanel({ token, userId, administrator, act, onInvalidate, onChanged }: Props) {
  const [organizations, setOrganizations] = useState<Organization[]>([]);
  const [selected, setSelected] = useState<OrganizationDetail | null>(null);
  const [invitations, setInvitations] = useState<OrganizationInvitation[]>([]);
  const [organizationId, setOrganizationId] = useState('');
  const [busy, setBusy] = useState(false);
  const [pendingWrite, setPendingWrite] = useState<PendingWrite | null>(null);
  const active = useRef(false);
  const keys = useRef(new Map<string,string>());
  const base = '/organizations/';

  // 响应丢失时同一请求沿用原幂等键；成功后才删除，下一次明确操作再生成新键。
  async function mutate(path: string, method: string, body?: unknown) {
    const fingerprint = JSON.stringify([path,method,body]);
    if (pendingWrite && fingerprint !== JSON.stringify([pendingWrite.path,pendingWrite.method,pendingWrite.body])) {
      throw new Error('请先按原请求重试并核对上一笔组织操作');
    }
    const key = keys.current.get(fingerprint) || crypto.randomUUID(); keys.current.set(fingerprint,key);
    // 清除旧详情后仍保留原正文与键，响应丢失时不用重新填写已经变化的组织版本。
    setPendingWrite({ path, method, body });
    try {
      await request(token,path,method,body,key); keys.current.delete(fingerprint); setPendingWrite(null);
    } catch (error) {
      // 明确的非法/越权请求可结束本地重试；409 或网络故障仍需保留原请求核对。
      if (error instanceof ApiError && error.status < 500 && error.status !== 409) setPendingWrite(null);
      throw error;
    }
  }
  async function open(id: string) {
    // 无权限或网络失败时也不能继续展示之前的管理表单和成员详情。
    setOrganizationId(id); setSelected(null);
    const result = await request<OrganizationDetail>(token,base + encodeURIComponent(id));
    setSelected(result);
    setOrganizations(rows => rows.map(row => row.organization_id === id ? result.organization : row));
  }
  async function load() {
    setSelected(null); setOrganizations([]); setInvitations([]);
    const [rows, incoming] = await Promise.all([
      request<Organization[]>(token, '/organizations'),
      administrator ? Promise.resolve([] as OrganizationInvitation[]) : request<OrganizationInvitation[]>(token, '/organizations/invitations'),
    ]);
    setOrganizations(rows); setInvitations(incoming);
    if (organizationId && rows.some(row => row.organization_id === organizationId)) await open(organizationId);
    else { setSelected(null); setOrganizationId(''); }
  }
  function run(work: () => Promise<void>) {
    if (active.current) return; active.current = true; setBusy(true);
    // 写请求可能生效但响应丢失；手动重读也可能发现外部撤权，操作开始就撤下旧权限。
    onInvalidate(); setSelected(null);
    void act(async () => {
      await work();
      await onChanged();
    }).finally(() => { active.current = false; setBusy(false); });
  }
  function create(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); const form = new FormData(event.currentTarget);
    run(async () => { await mutate('/organizations','POST',{name:String(form.get('name'))}); await load(); });
  }
  function invite(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); if (!selected) return; const form = new FormData(event.currentTarget); const organization = selected.organization;
    run(async () => { await mutate(base + organization.organization_id + '/invitations','POST',{
      expected_version:organization.version,recipient_user_id:String(form.get('user_id')),role:String(form.get('role')),
    }); await open(organization.organization_id); });
  }
  function changeMember(event: FormEvent<HTMLFormElement>, memberId: string) {
    event.preventDefault(); if (!selected) return; const form = new FormData(event.currentTarget); const organization = selected.organization;
    run(async () => { await mutate(base + organization.organization_id + '/members/' + encodeURIComponent(memberId),'PUT',{
      expected_version:organization.version,role:String(form.get('role')),active:form.get('active') === 'on',
    }); await open(organization.organization_id); });
  }
  function transfer(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); if (!selected) return; const form = new FormData(event.currentTarget); const organization = selected.organization;
    run(async () => { await mutate(base + organization.organization_id + '/owner','POST',{
      expected_version:organization.version,new_owner_user_id:String(form.get('new_owner')),
    }); await load(); });
  }
  function leave(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); if (!selected || role === 'owner') return;
    const organization = selected.organization;
    run(async () => {
      await mutate(base + organization.organization_id + '/leave','POST',{expected_version:organization.version});
      // 退出成功后重新读取组织列表，确保已退出组织和旧权限从页面消失。
      await load();
    });
  }
  function renameOrganization(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); if (!selected || role !== 'owner') return;
    const form = new FormData(event.currentTarget); const organization = selected.organization;
    run(async () => {
      await mutate(base + organization.organization_id,'PUT',{
        expected_version:organization.version,name:String(form.get('name')),
      });
      await load();
    });
  }
  const role = selected?.organization.my_role;
  return <section className="organization-panel"><h2>组织与成员</h2>
    <button disabled={busy} onClick={() => run(load)}>读取组织和邀请</button>
    {pendingWrite && <div role="status"><p>上一笔组织操作尚未确认，原请求仅保留在此页面内存。请原请求重试，再读取最新权限。</p>
      <button disabled={busy} onClick={() => run(async () => {
        await mutate(pendingWrite.path,pendingWrite.method,pendingWrite.body); await load();
      })}>按原请求重试组织操作</button>
      <button disabled={busy} onClick={() => run(async () => { setPendingWrite(null); await load(); })}>结束本地重试并读取最新权限</button>
      <p>结束本地重试不会撤销服务器已经执行的操作，请先核对最新成员和邀请。</p></div>}
    <div className="split"><div><h3>组织列表</h3>{organizations.map(organization => <button className="row" disabled={busy} key={organization.organization_id}
      onClick={() => run(() => open(organization.organization_id))}><strong>{organization.name}</strong><span>{organization.my_role}</span><small>{organization.organization_id}</small></button>)}
      {!administrator && <><h3>创建组织</h3><form onSubmit={create}><label>名称<input name="name" required maxLength={255} /></label><button disabled={busy}>创建</button></form>
      <h3>收到的邀请</h3>{invitations.map(invitation => <div className="list-item" key={invitation.invitation_id}><strong>{invitation.organization_name}</strong>
        <p>{invitation.role} · {invitation.status} · 到期 {new Date(Number(invitation.expires_at_unix) * 1000).toLocaleString()}</p>
        {invitation.status === 'pending' && <button disabled={busy} onClick={() => run(async () => {
          await mutate('/organization-invitations/' + invitation.invitation_id + '/accept','POST'); await load();
        })}>接受邀请</button>}</div>)}</>}</div>
      {selected && <div><h3>{selected.organization.name} · {role}</h3><p>版本：<code>{selected.organization.version}</code> · 所有者：<code>{selected.organization.owner_user_id}</code></p>
        {role === 'owner' && <form onSubmit={renameOrganization}><h4>修改组织名称</h4>
          <label>新名称<input name="name" required maxLength={255} defaultValue={selected.organization.name} /></label>
          <button disabled={busy}>保存组织名称</button></form>}
        {(role === 'owner' || role === 'admin') && <form onSubmit={invite}><h4>邀请已注册用户</h4><label>用户 ID<input name="user_id" required /></label>
          <label>角色<select name="role" defaultValue="member">{role === 'owner' && <option value="admin">管理员</option>}<option value="member">成员</option><option value="viewer">只读</option></select></label><button disabled={busy}>生成站内邀请</button></form>}
        <h4>成员</h4>{selected.members.map(member => <form className="list-item" key={member.user_id + ':' + selected.organization.version} onSubmit={event => changeMember(event,member.user_id)}>
          <strong>{member.display_name} · {member.user_id}</strong><p>{member.role} · {member.status}</p>
          {member.role !== 'owner' && (role === 'owner' || (role === 'admin' && ['member','viewer'].includes(member.role))) && <>
            <label>角色<select name="role" defaultValue={member.role}>{role === 'owner' && <option value="admin">管理员</option>}<option value="member">成员</option><option value="viewer">只读</option></select></label>
            <label className="check"><input name="active" type="checkbox" defaultChecked={member.status === 'active'} />启用成员</label><button disabled={busy}>保存成员权限</button></>}</form>)}
        <h4>组织邀请</h4>{selected.invitations.map(invitation => <div className="list-item" key={invitation.invitation_id}><p>{invitation.recipient_user_id} · {invitation.role} · {invitation.status}</p>
          {['pending','expired'].includes(invitation.status) && (role === 'owner' || (role === 'admin' && invitation.role !== 'admin')) && <button disabled={busy} onClick={() => run(async () => {
            await mutate(base + selected.organization.organization_id + '/invitations/' + invitation.invitation_id,'DELETE',{expected_version:selected.organization.version});
            await open(selected.organization.organization_id);
          })}>撤销邀请</button>}</div>)}
        {role === 'owner' && <form onSubmit={transfer}><h4>转移所有权</h4><p>转移后你变为管理员，只有新所有者可再次转移；原所有者发出的待确认邀请会撤销。</p>
          <label>新所有者<select name="new_owner" required defaultValue=""><option value="">选择有效成员</option>{selected.members.filter(member => member.status === 'active' && member.user_id !== userId).map(member =>
            <option value={member.user_id} key={member.user_id}>{member.display_name} · {member.user_id}</option>)}</select></label>
          <label className="check"><input type="checkbox" required />我确认把此组织所有权转给选中的成员</label><button disabled={busy}>确认转移所有权</button></form>}
        {role !== 'owner' && <form onSubmit={leave}><h4>退出组织</h4><p>退出后将无法访问该组织及其任务；组织所有者需要先转移所有权。</p>
          <label className="check"><input type="checkbox" required />我确认退出此组织</label><button disabled={busy}>退出组织</button></form>}
      </div>}
    </div>
  </section>;
}
