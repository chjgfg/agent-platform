import { useRef, useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import { request, ApiError } from './api';
import type { Agent, Channel, Organization, Step, Task, Session } from './api';
import './style.css';
import { TaskOperations } from './TaskOperations';
import { ModelPolicyForm } from './ModelPolicyForm';
import { ModelCatalogPanel } from './ModelCatalogPanel';
import { ChannelLimitsPanel } from './ChannelLimitsPanel';
import { AgentAccess } from './AgentAccess';
import { AgentVersionPanel } from './AgentVersionPanel';
import { AgentHealthPanel } from './AgentHealthPanel';
import { CredentialList } from './CredentialList';
import { AgreementPanel } from './AgreementPanel';
import { LoginPanel } from './LoginPanel';
import { TaskFiles } from './TaskFiles';
import { SettlementPanel } from './SettlementPanel';
import { OrganizationPanel } from './OrganizationPanel';
import { PlanPanel } from './planning/PlanPanel';
import { RequestIdempotencyKey } from './requestKey';

type Tab = 'tasks' | 'organizations' | 'agents' | 'models' | 'files' | 'settlement';
const statusLabels: Record<string,string> = { Draft:'草稿',Published:'待资助',Funded:'已资助',Assigned:'已分配',Running:'执行中',
  WaitingInput:'等待输入',Submitted:'待验收',UnderReview:'验收中',RevisionRequested:'待返工',Completed:'已验收',
  Cancelled:'已取消',Expired:'已过期',Disputed:'争议中',Failed:'失败',Pending:'待调度',Unknown:'待核对' };

function App() {
  const [session, setSession] = useState<Session | null>(null);
  // 身份切换时卸载整个工作台，任务详情、凭证展示和旧请求不会留给下一个用户。
  return session ? <Workspace session={session} onSignOut={() => setSession(null)} /> : <LoginPanel onLogin={setSession} />;
}

function Workspace({ session, onSignOut }: { session: Session; onSignOut: () => void }) {
  const { token, principal } = session;
  const administrator = principal.role === 'administrator';
  const [tab, setTab] = useState<Tab>('tasks');
  const [tasks, setTasks] = useState<Task[]>([]);
  const [agents, setAgents] = useState<Agent[]>([]);
  const [channels, setChannels] = useState<Channel[]>([]);
  const [organizations, setOrganizations] = useState<Organization[]>([]);
  const [selected, setSelected] = useState<Task | null>(null);
  const [steps, setSteps] = useState<Step[]>([]);
  const [message, setMessage] = useState('已登录，点击加载数据读取工作台');
  const [busy, setBusy] = useState(false);
  const [createKey, setCreateKey] = useState(() => crypto.randomUUID());
  const agentRegistrationKey = useRef(new RequestIdempotencyKey());
  const [fileService, setFileService] = useState('http://127.0.0.1:8090');
  const [settlementTaskId, setSettlementTaskId] = useState('');
  const accessGeneration = useRef(0);
  const detailGeneration = useRef(0);

  // 组织写入和权限重读前清除旧缓存；此前发出的请求即使迟到也不能填回旧权限。
  function invalidateAccess() {
    accessGeneration.current += 1; detailGeneration.current += 1;
    setOrganizations([]); setTasks([]); setSelected(null); setSteps([]);
  }

  async function act(work: () => Promise<void>) {
    setBusy(true);
    try { await work(); } catch (error) {
      setMessage(error instanceof ApiError ? `${error.message}（${error.code}）` : error instanceof Error ? error.message : '操作失败');
    } finally { setBusy(false); }
  }

  async function refresh() {
    invalidateAccess();
    const generation = accessGeneration.current;
    const [taskRows, organizationRows, agentRows, channelRows] = await Promise.all([
      request<Task[]>(token,'/tasks'),
      request<Organization[]>(token,'/organizations'),
      administrator ? request<Agent[]>(token,'/agents') : Promise.resolve([] as Agent[]),
      administrator ? request<Channel[]>(token,'/model-channels') : Promise.resolve([] as Channel[]),
    ]);
    if (generation !== accessGeneration.current) return;
    setTasks(taskRows); setOrganizations(organizationRows); setAgents(agentRows); setChannels(channelRows); setMessage('数据已从后端更新');
  }

  // 按当前组织角色和任务创建者隐藏无权操作；后端授权仍是最终判断。
  function canWriteTask(task: Task): boolean {
    if (administrator) return true;
    if (!task.organization_id) return task.creator_user_id === principal.user_id;
    const organization = organizations.find(row => row.organization_id === task.organization_id);
    if (!organization || organization.status !== 'active') return false;
    return ['owner', 'admin'].includes(organization.my_role) ||
      (organization.my_role === 'member' && task.creator_user_id === principal.user_id);
  }

  async function selectTask(task: Task) {
    const access = accessGeneration.current;
    const detailRequest = ++detailGeneration.current;
    setSelected(null); setSteps([]);
    const [detail, graph] = await Promise.all([request<Task>(token,`/tasks/${task.task_id}`),request<Step[]>(token,`/tasks/${task.task_id}/steps`)]);
    if (access !== accessGeneration.current || detailRequest !== detailGeneration.current) return;
    setSelected(detail); setSteps(graph);
  }

  function submitTask(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    void act(async () => {
      const organizationId = String(form.get('organization_id') || '') || null;
      // 创建前刷新角色，减少页面长时间打开后仍提交过期成员权限的情况。
      const currentOrganizations = await request<Organization[]>(token, '/organizations');
      setOrganizations(currentOrganizations);
      if (organizationId && !currentOrganizations.some(row => row.organization_id === organizationId &&
          row.status === 'active' && (administrator || row.my_role !== 'viewer'))) {
        throw new Error('当前组织已不可创建任务，请刷新组织权限后重试');
      }
      const created = await request<Task>(token,'/tasks','POST',{
        organization_id:organizationId,
        title:form.get('title'),goal:form.get('goal'),creator_user_id:'authenticated_user',
        budget_total:form.get('budget'),settlement_asset:form.get('asset') || null,
        input_file_ids: String(form.get('files') || '').split(',').map(value => value.trim()).filter(Boolean),
        output_requirements:{format:form.get('output')},privacy_policy:form.get('privacy'),
      },createKey);
      // 成功后换键，失败或断线时保留原键，让同一表单重试不产生第二个任务。
      setCreateKey(crypto.randomUUID()); await refresh(); await selectTask(created); setMessage(`任务草稿已创建：${created.task_id}`);
    });
  }

  function submitAgent(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); const element = event.currentTarget; const form = new FormData(element);
    const body = { name:form.get('name'),description:form.get('description'),
      operator_user_id:form.get('operator_user_id') || null,
      endpoint:form.get('endpoint'),public_key:form.get('public_key'),version_label:form.get('version'),
      max_concurrency:Number(form.get('concurrency')),capabilities:String(form.get('capabilities')).split(',')
        .map(value => ({capability_key:value.trim(),input_schema:null,output_schema:null,quality_signals:null})),
      // 工具白名单随不可变 Agent 版本写入数据库，任务领取时再冻结到执行摘要。
      tools:JSON.parse(String(form.get('tools') || '[]')),
    };
    void act(async () => {
      const key = agentRegistrationKey.current.forBody(body);
      await request(token,'/agents','POST',body,key);
      await refresh();
      // 成功并完成页面刷新后清空表单，后续新登记使用新的幂等键。
      element.reset(); agentRegistrationKey.current.clear(); setMessage('Agent 已登记');
    });
  }

  function submitChannel(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); const form = new FormData(event.currentTarget);
    void act(async () => {
      await request(token,'/model-channels','POST',{ name:form.get('name'),provider_name:form.get('provider'),base_url:form.get('url'),
        protocol_type:'openai_chat',privacy_level:form.get('private') === 'on' ? 'private_allowed' : 'public_only',
        allow_private_data:form.get('private') === 'on',
      },crypto.randomUUID()); await refresh(); setMessage('渠道已保存，尚未执行可用性检查');
    });
  }

  function submitCredential(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); const element = event.currentTarget; const form = new FormData(element);
    void act(async () => {
      await request(token,'/model-credentials','POST',{ channel_id:form.get('channel'),api_key:form.get('key'),key_version:form.get('version') },crypto.randomUUID());
      // 成功后立刻清空表单里的 Key，不在页面状态中留可回读副本。
      element.reset(); setMessage('凭证已由后端加密保存');
    });
  }

  // 管理员可以手动探测单个渠道；后端只返回健康状态，不把上游响应正文带回页面。
  function probeChannel(channelId: string) {
    void act(async () => {
      await request<Channel>(token, '/model-channels/' + channelId + '/health', 'POST');
      await refresh();
      setMessage('模型渠道健康状态已更新');
    });
  }

  return <div className="layout"><aside><div className="brand">AGENT<span>协作平台</span></div>
    <nav>{([['tasks','任务工作台'],['organizations','组织与成员'],['agents','Agent 目录'],['models','模型渠道'],['files','文件服务'],['settlement','资金与结算']] as [Tab,string][]).filter(([key]) => administrator || !['agents','models'].includes(key)).map(([key,title]) =>
      <button className={tab === key ? 'active' : ''} onClick={() => setTab(key)} key={key}>{title}</button>)}</nav>
    <p className="aside-note">Agent、模型和计划来自数据库配置。</p></aside>
    <main><header><div><span className="eyebrow">WORKSPACE</span><h1>{({tasks:'任务工作台',organizations:'组织与成员',agents:'Agent 目录',models:'模型渠道',files:'文件服务',settlement:'资金与结算'})[tab]}</h1></div>
      <div className="connection"><span>{administrator ? '管理员' : '用户'} · {principal.user_id}</span>
        <button disabled={busy} onClick={() => void act(refresh)}>加载数据</button>
        <button disabled={busy} onClick={() => void act(async () => {
          // 用户会话先在服务端撤销；网络失败时保留页面，让用户可以再次退出。
          if (!administrator) await request(token, '/auth/logout', 'POST');
          onSignOut();
        })}>退出登录</button></div></header>
    <p className="notice" role="status">{busy ? '处理中… ' : ''}{message}</p>
    {tab === 'tasks' && <><div className="split"><Card title="任务列表">
      {tasks.length === 0 && <p className="muted">尚未加载任务或当前没有任务。</p>}
      {tasks.map(task => <button className="row" key={task.task_id} onClick={() => void act(() => selectTask(task))}>
        <strong>{task.title}</strong><span className="pill">{statusLabels[task.status] || task.status}</span><small>{task.task_id}</small></button>)}
    </Card><Card title="创建任务草稿"><form onSubmit={submitTask}>
      <label>任务归属<select name="organization_id" defaultValue=""><option value="">个人任务（仅自己空间）</option>{organizations.filter(organization => organization.status === 'active' && (administrator || organization.my_role !== 'viewer')).map(organization =>
        <option value={organization.organization_id} key={organization.organization_id}>{organization.name} · {organization.my_role}</option>)}</select></label>
      <Field label="标题" name="title" /><Field label="任务目标" name="goal" area />
      <div className="grid2"><Field label="平台执行预算（platform_units 整数）" name="budget" value="0" pattern="[0-9]+" /><Field label="结算 Token Mint 地址" name="asset" optional /></div>
      <Field label="输入文件 ID，逗号分隔" name="files" optional /><Field label="输出要求" name="output" />
      <label>数据范围<select name="privacy"><option value="private">私有，仅允许批准渠道</option><option value="public">公开数据</option></select></label>
      <button disabled={busy || !token}>创建草稿</button>
    </form></Card></div>
    {selected && <Card title={selected.title}><p>{selected.goal}</p><code>{selected.task_id} · 约定 {selected.task_version_id}</code>
      <div className="grid2"><p>执行：{statusLabels[selected.status] || selected.status}</p><p>资金：请以链上确认记录为准</p></div>
      <p>平台执行预算：{selected.budget_total} platform_units · 结算 Mint：{selected.settlement_asset || '未设置'}</p>
      <AgreementPanel key={selected.task_version_id} task={selected} token={token} act={act} canWrite={canWriteTask(selected)} refresh={async () => { await refresh(); await selectTask(selected); }} />
      <TaskFiles key={'files:' + selected.task_id + ':' + selected.task_version_id} task={selected} token={token} act={act} canWrite={canWriteTask(selected)} refresh={async () => { await refresh(); await selectTask(selected); }} />
      <div className="timeline">{steps.map(step => <div key={step.step_id}><strong>{step.title}</strong><span>{statusLabels[step.status] || step.status}</span>
        <small>依赖：{step.depends_on.join(', ') || '无'} · Agent：{step.assigned_agent_id || '待分配'}</small></div>)}</div>
      <PlanPanel key={'plan:' + selected.task_id + ':' + selected.task_version_id} task={selected} token={token}
        canWrite={canWriteTask(selected)} hasPlan={steps.length > 0} onSaved={() => selectTask(selected)} />
      {canWriteTask(selected) && selected.status === 'Draft' && <>
        <button disabled={busy} onClick={() => void act(async () => { await request(token,`/tasks/${selected.task_id}/transition`,'POST',{target_status:'Published',actor_id:'authenticated_user',expected_task_version_id:selected.task_version_id},crypto.randomUUID()); await refresh(); await selectTask(selected); })}>发布约定</button></>}
      <TaskOperations key={`operations:${selected.task_id}:${selected.task_version_id}`} task={selected} token={token} act={act} canWrite={canWriteTask(selected)} administrator={administrator} refreshTask={async () => { await refresh(); await selectTask(selected); }} />
      <SettlementPanel key={'funds:' + selected.task_id + ':' + selected.task_version_id} taskId={selected.task_id} taskVersionId={selected.task_version_id} token={token} act={act} />
    </Card>}</>}
    {tab === 'organizations' && <OrganizationPanel token={token} userId={principal.user_id} administrator={administrator} act={act}
      onInvalidate={invalidateAccess} onChanged={refresh} />}
    {tab === 'agents' && <div className="split"><Card title="已登记的 Agent">{agents.map(agent => <div className="list-item" key={agent.agent_id}><h3>{agent.name}</h3><code>{agent.agent_id}</code><p>{agent.capabilities.join(' · ')}</p>
      <span className="pill">{agent.status}</span><ModelPolicyForm agent={agent} channels={channels} token={token} act={act} />
      <AgentAccess agent={agent} token={token} act={act} refresh={refresh} />
      <AgentHealthPanel agent={agent} token={token} act={act} />
      <AgentVersionPanel agent={agent} token={token} act={act} refresh={refresh} /></div>)}</Card>
      <Card title="动态登记 Agent"><form onSubmit={submitAgent}><Field label="名称" name="name" /><Field label="描述" name="description" optional />
        <Field label="运维者用户 ID（对应已验证的收款钱包）" name="operator_user_id" optional />
        <Field label="服务 endpoint" name="endpoint" /><Field label="Ed25519 公钥（hex）" name="public_key" /><Field label="版本" name="version" value="1.0.0" />
        <Field label="并发数" name="concurrency" value="1" /><Field label="能力标识，逗号分隔" name="capabilities" />
        <label>工具白名单（JSON 数组）<textarea name="tools" rows={7} defaultValue="[]" /></label>
        <small>每项填写 tool_key、description、permission_level 和 input_schema；运行进程仍须注册同名工具实现。</small>
        <button disabled={busy || !token}>登记</button></form></Card></div>}
    {tab === 'models' && <><div className="cards">{channels.map(channel => <Card key={channel.channel_id} title={channel.name}><code>{channel.channel_id}</code><p>{channel.base_url}</p>
      <span className="pill">{channel.health_status}</span><p>{channel.allow_private_data ? '允许私有数据' : '仅公开数据'}</p>
      <button disabled={busy} onClick={() => probeChannel(channel.channel_id)}>探测渠道</button>
      <ModelCatalogPanel channelId={channel.channel_id} token={token} />
      <ChannelLimitsPanel channelId={channel.channel_id} token={token} /></Card>)}</div>
      <div className="split"><Card title="新增官网或中转渠道"><form onSubmit={submitChannel}><Field label="渠道名称" name="name" /><Field label="供应商名称" name="provider" />
        <Field label="API Base URL（包含 /v1）" name="url" /><label className="check"><input name="private" type="checkbox" />已批准发送私有任务数据</label><button disabled={busy || !token}>保存渠道</button></form></Card>
      <Card title="设置或轮换模型凭证"><form onSubmit={submitCredential}><label>渠道<select name="channel" required>{channels.map(channel => <option value={channel.channel_id} key={channel.channel_id}>{channel.name}</option>)}</select></label>
        <Field label="API Key" name="key" type="password" /><Field label="凭证版本（不可重复）" name="version" /><button disabled={busy || !token || !channels.length}>加密保存</button></form>
        <CredentialList token={token} act={act} /></Card></div></>}
    {tab === 'files' && <Card title="独立文件服务"><p>在文件服务中上传、预览和撤销授权，拿到 file_id 后绑定任务。</p>
      <label>文件服务地址<input value={fileService} onChange={event => setFileService(event.target.value)} /></label>
      {safeHttpLink(fileService) && <a className="button" href={fileService} target="_blank" rel="noreferrer">打开文件服务</a>}</Card>}
    {tab === 'settlement' && <Card title="钱包与链上确认"><p>输入已参与的任务 ID，或使用任务工作台里的资金面板。资金参与权限与任务文件权限分别核对。</p>
      <label>任务 ID<input value={settlementTaskId} onChange={event => setSettlementTaskId(event.target.value.trim())} /></label>
      {settlementTaskId && <SettlementPanel key={settlementTaskId} taskId={settlementTaskId} token={token} act={act} />}</Card>}
    </main></div>;
}

function Card({title,children}:{title:string;children:ReactNode}) { return <section className="card"><h2>{title}</h2>{children}</section>; }
function Field({label,name,area=false,optional=false,value='',type='text',pattern}:{label:string;name:string;area?:boolean;optional?:boolean;value?:string;type?:string;pattern?:string}) {
  return <label>{label}{area ? <textarea name={name} required={!optional} defaultValue={value} rows={3} /> : <input name={name} type={type} autoComplete="off" required={!optional} defaultValue={value} pattern={pattern} />}</label>;
}
function safeHttpLink(value:string) { try { return ['http:','https:'].includes(new URL(value).protocol); } catch { return false; } }
createRoot(document.getElementById('root')!).render(<App />);
