import { useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { request } from './api';
import type { Step } from './api';
import { connectWalletAddress, signPreparedTransaction } from './wallet';

type Network = { network: string; genesis_hash: string; program_id: string; mint: string };
type Milestone = { agent_id: string; agent_version_id: string; beneficiary: string; step_ids: string[]; amount: string };
type Candidate = { agent_id: string; agent_version_id: string; name: string; version_label: string;
  capabilities: string[]; beneficiary_wallets: string[] };
type Binding = { task_version_id: string; terms_hash: string; total: string; escrow_address: string; chain: Network;
  request: { publisher: string; reviewer: string; arbitrator: string; milestones: Milestone[] } };
type Operation = { kind: string; index?: number; source?: string; destination?: string;
  evidence_sha256?: string; awards?: string[]; resolution_sha256?: string };
type Intent = { intent_id: string; operation: string; status: string; signer: string; transaction_base64: string;
  transaction_signature: string | null; last_valid_block_height: string; summary: unknown };
type Settlement = { binding: Binding | null; projection_fresh: boolean; intents: Intent[]; projection: null | {
  chain_status: string; slot: string; execution_allowed: boolean; state: null | { claimed: string; refunded: string;
    vault_balance: string; milestones: { status: string; accepted: boolean; artifact_hash: string }[] } } };
type Props = { taskId: string; taskVersionId?: string | null; token: string; act: (work: () => Promise<void>) => Promise<void> };

const labels: Record<string,string> = { prepared:'待钱包签名',broadcasting:'广播结果待核对',submitted:'等待最终确认',
  unknown:'结果未知，请查询原签名',finalized:'交易已最终确认',failed:'链上执行失败',expired:'未登记签名的意图已到期',
  Created:'待资助',Funded:'等待接单',Accepted:'等待锁定计划',Executing:'可执行',Submitted:'有里程碑已提交',
  PartiallyReleased:'部分已领取',Frozen:'争议冻结',Refundable:'可按权益退款',Settled:'资金结清',Refunded:'已退款',
  Cancelled:'已取消',AccountMissing:'账户缺失，待核对' };
const operations = [['create','创建托管'],['fund','资助托管'],['accept','收款方接单'],['lock_plan','发布者锁定计划'],
  ['submit','提交里程碑证据'],['approve','批准里程碑'],['revision','要求里程碑返工'],['claim','领取已批准权益'],
  ['dispute','发起争议'],['resolve','仲裁裁决'],['timeout','触发超时规则'],['refund','发布者退款'],['cancel','资助前取消'],['close','关闭已结清托管']];

// 所有金额使用整数文本，Token 金额与平台模型预算分别展示。
export function SettlementPanel({ taskId, taskVersionId, token, act }: Props) {
  const [value, setValue] = useState<Settlement | null>(null);
  const [network, setNetwork] = useState<Network | null>(null);
  const [signer, setSigner] = useState('');
  const [kind, setKind] = useState('create');
  const [busy, setBusy] = useState(false);
  const [candidates, setCandidates] = useState<Candidate[]>([]);
  const [steps, setSteps] = useState<Step[]>([]);
  const [milestones, setMilestones] = useState<Milestone[]>([{ agent_id:'',agent_version_id:'',beneficiary:'',step_ids:[],amount:'1' }]);
  const active = useRef(false);
  // HTTP 返回丢失时保留签名，继续提交相同字节，不重新构造另一笔交易。
  const [signed, setSigned] = useState<Record<string,string>>({});
  const preparedRequest = useRef<{ fingerprint: string; key: string } | null>(null);
  const path = '/tasks/' + encodeURIComponent(taskId) + '/settlement';
  async function load() { setValue(await request<Settlement>(token,path)); }
  async function loadChoices() {
    const [catalog, graph] = await Promise.all([request<Candidate[]>(token,'/agent-catalog'),
      taskVersionId ? request<Step[]>(token,'/tasks/' + encodeURIComponent(taskId) + '/steps') : Promise.resolve([] as Step[])]);
    setCandidates(catalog); setSteps(graph);
  }
  function changeMilestone(index: number, fields: Partial<Milestone>) {
    setMilestones(previous => previous.map((item,position) => position === index ? { ...item,...fields } : item));
  }
  function run(work: () => Promise<void>) {
    if (active.current) return;
    active.current = true; setBusy(true);
    void act(work).finally(() => { active.current = false; setBusy(false); });
  }

  function freeze(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); const form = new FormData(event.currentTarget);
    run(async () => {
      if (!taskVersionId) throw new Error('需先从任务工作台选择当前约定');
      const payload = { expected_task_version_id: taskVersionId, publisher: String(form.get('publisher')),
        reviewer: String(form.get('reviewer')), arbitrator: String(form.get('arbitrator')),
        deadline: deadline(form,'deadline'),review_deadline: deadline(form,'review_deadline'),
        dispute_deadline: deadline(form,'dispute_deadline'),arbitration_deadline: deadline(form,'arbitration_deadline'),
        milestones,
      };
      await request(token,path + '/binding','POST',payload); await load();
    });
  }

  function prepare(event: FormEvent<HTMLFormElement>) {
    event.preventDefault(); const form = new FormData(event.currentTarget);
    run(async () => {
      if (!value?.binding || !signer) throw new Error('先读取资金条款并连接签名钱包');
      const operation: Operation = { kind };
      if (['submit','approve','revision','claim'].includes(kind)) {
        const index = Number(form.get('index'));
        if (!Number.isInteger(index) || index < 0 || index >= value.binding.request.milestones.length) throw new Error('里程碑索引无效');
        operation.index = index;
      }
      if (kind === 'fund') operation.source = String(form.get('token_account'));
      if (['claim','refund','close'].includes(kind)) operation.destination = String(form.get('token_account'));
      if (kind === 'dispute') operation.evidence_sha256 = String(form.get('evidence'));
      if (kind === 'resolve') { operation.resolution_sha256 = String(form.get('evidence'));
        operation.awards = String(form.get('awards')).split(',').map(amount => amount.trim()); }
      const payload = { expected_task_version_id: value.binding.task_version_id, signer, operation };
      const fingerprint = JSON.stringify(payload);
      if (preparedRequest.current?.fingerprint !== fingerprint) preparedRequest.current = { fingerprint, key: crypto.randomUUID() };
      await request<Intent>(token,path + '/intents','POST',payload,preparedRequest.current.key);
      preparedRequest.current = null;
      await load();
    });
  }

  async function signAndRelay(intent: Intent) {
    // 每个意图只使用最初保存的交易；未知结果由确认按钮或后端 worker 查询。
    if (!value?.binding) throw new Error('请重新读取冻结的资金条款');
    const encoded = signed[intent.intent_id] || await signPreparedTransaction(intent.transaction_base64,intent.signer,value.binding.chain.program_id);
    setSigned(previous => ({ ...previous, [intent.intent_id]: encoded }));
    await request(token,path + '/intents/' + intent.intent_id + '/relay','POST',{ transaction_base64: encoded });
    setSigned(previous => { const next = { ...previous }; delete next[intent.intent_id]; return next; });
    await load();
  }

  return <section className="settlement-panel"><h3>资金条款与钱包交易</h3>
    <p>任务 {taskId}。钱包承担网络手续费和账户租金，Token 按下方里程碑金额锁定。</p>
    <div className="actions"><button disabled={busy} onClick={() => run(load)}>读取资金记录</button>
      <button disabled={busy} onClick={() => run(async () => setNetwork(await request<Network>(token,'/settlement/network')))}>读取部署网络</button>
      <button disabled={busy} onClick={() => run(async () => setSigner(await connectWalletAddress()))}>连接交易钱包</button>
      <button disabled={busy || !value?.binding} onClick={() => run(async () => { await request(token,path + '/sync','POST'); await load(); })}>核验链上账户</button></div>
    {network && <p>网络：{network.network} · Program：<code>{network.program_id}</code><br />Mint：<code>{network.mint}</code><br />Genesis：<code>{network.genesis_hash}</code></p>}
    <p>当前签名钱包：<code>{signer || '未连接'}</code></p>
    {value && !value.binding && <form onSubmit={freeze}><p>条款冻结后不能修改。Agent 运维者须先用收款钱包登录验证；一个里程碑可以绑定多个步骤。</p>
      <button type="button" disabled={busy} onClick={() => run(loadChoices)}>读取可接单 Agent 和当前步骤</button>
      <label>发布者钱包<input name="publisher" defaultValue={signer} required /></label>
      <label>验收钱包<input name="reviewer" required /></label><label>仲裁钱包<input name="arbitrator" required /></label>
      <div className="grid2">{[['deadline','交付期限'],['review_deadline','验收期限'],['dispute_deadline','争议期限'],['arbitration_deadline','仲裁期限']].map(([name,label]) =>
        <label key={name}>{label}（本地时间，逐项递增）<input name={name} type="datetime-local" required /></label>)}</div>
      {milestones.map((item,index) => <fieldset key={index}><legend>里程碑 {index}</legend>
        <label>接单 Agent 版本<select value={item.agent_version_id} required onChange={event => {
          const selected = candidates.find(candidate => candidate.agent_version_id === event.target.value);
          changeMilestone(index,{agent_id:selected?.agent_id || '',agent_version_id:selected?.agent_version_id || '',beneficiary:selected?.beneficiary_wallets[0] || ''});
        }}><option value="">选择 Agent</option>{candidates.map(candidate => <option key={candidate.agent_version_id} value={candidate.agent_version_id}>
          {candidate.name} · {candidate.version_label} · {candidate.capabilities.join(', ')}</option>)}</select></label>
        <label>已验证收款钱包<select value={item.beneficiary} required onChange={event => changeMilestone(index,{beneficiary:event.target.value})}>
          <option value="">选择收款钱包</option>{candidates.find(candidate => candidate.agent_version_id === item.agent_version_id)?.beneficiary_wallets.map(wallet =>
            <option key={wallet} value={wallet}>{wallet}</option>)}</select></label>
        <label>Token 金额（最小单位正整数）<input value={item.amount} pattern="[0-9]+" required onChange={event => changeMilestone(index,{amount:event.target.value})} /></label>
        <p>绑定步骤：</p>{steps.map(step => <label className="check" key={step.step_id}><input type="checkbox" checked={item.step_ids.includes(step.step_id)}
          onChange={event => changeMilestone(index,{step_ids:event.target.checked ? [...item.step_ids,step.step_id] : item.step_ids.filter(id => id !== step.step_id)})} />{step.title} · {step.capability_key}</label>)}
        <button type="button" disabled={busy || milestones.length === 1} onClick={() => setMilestones(previous => previous.filter((_,position) => position !== index))}>移除此里程碑</button>
      </fieldset>)}
      <button type="button" disabled={busy || milestones.length >= 8} onClick={() => setMilestones(previous => [...previous,{agent_id:'',agent_version_id:'',beneficiary:'',step_ids:[],amount:'1'}])}>添加里程碑</button>
      <button disabled={busy || !taskVersionId}>冻结当前版本资金条款</button></form>}
    {value?.binding && <><p>托管：<code>{value.binding.escrow_address}</code><br />条款摘要：<code>{value.binding.terms_hash}</code></p>
      <p>总额：{value.binding.total} 最小单位 · Mint：<code>{value.binding.chain.mint}</code></p>
      <table><thead><tr><th>索引 / 步骤</th><th>Agent / 收款方</th><th>金额</th><th>链上状态</th></tr></thead><tbody>
        {value.binding.request.milestones.map((item,index) => <tr key={index}><td>{index}<br />{item.step_ids.join(', ')}</td>
          <td><code>{item.agent_id}<br />{item.agent_version_id}<br />{item.beneficiary}</code></td><td>{item.amount}</td>
          <td>{value.projection?.state?.milestones[index]?.status || '未核验'}</td></tr>)}</tbody></table>
      <p>状态：{labels[value.projection?.chain_status || ''] || '未核验'} · Slot：{value.projection?.slot || '无'} ·
        允许新增执行：{value.projection_fresh && value.projection?.execution_allowed ? '是' : '否'}</p>
      {value.projection?.state && <p>已领取：{value.projection.state.claimed} · 已退款：{value.projection.state.refunded} · 托管余额：{value.projection.state.vault_balance}</p>}
      <form onSubmit={prepare}><label>操作<select value={kind} onChange={event => setKind(event.target.value)}>{operations.map(([key,label]) => <option value={key} key={key}>{label}</option>)}</select></label>
        {['submit','approve','revision','claim'].includes(kind) && <label>里程碑索引（从 0 开始）<input name="index" type="number" min="0" max="7" required /></label>}
        {['fund','claim','refund','close'].includes(kind) && <label>{kind === 'fund' ? '发布者付款 Token 账户' : '冻结参与者收款 Token 账户'}<input name="token_account" required /></label>}
        {['dispute','resolve'].includes(kind) && <label>证据或裁决 SHA-256<input name="evidence" pattern="[0-9a-f]{64}" required /></label>}
        {kind === 'resolve' && <label>各里程碑裁决金额，逗号分隔，允许 0<input name="awards" required /></label>}
        <button disabled={busy || !signer}>准备交易并展示确认内容</button></form></>}
    {value?.intents.map(intent => <article className="list-item" key={intent.intent_id}><strong>{intent.operation} · {labels[intent.status] || intent.status}</strong>
      <p>钱包：<code>{intent.signer}</code><br />有效高度上限：{intent.last_valid_block_height}<br />签名：<code>{intent.transaction_signature || '尚未登记'}</code></p>
      <details><summary>查看钱包确认内容</summary><pre>{JSON.stringify(intent.summary,null,2)}</pre></details>
      <div className="actions">{intent.status === 'prepared' && <><button disabled={busy} onClick={() => run(() => signAndRelay(intent))}>确认内容并请求钱包签名</button>
        <button disabled={busy} onClick={() => run(async () => { await request(token,path + '/intents/' + intent.intent_id + '/expire','POST'); preparedRequest.current = null; await load(); })}>到期后释放未登记签名意图</button></>}
        {intent.transaction_signature && <button disabled={busy} onClick={() => run(async () => { await request(token,path + '/intents/' + intent.intent_id + '/confirm','POST'); await load(); })}>查询原交易最终结果</button>}</div>
    </article>)}
  </section>;
}

function deadline(form: FormData, name: string): string {
  const seconds = Math.floor(new Date(String(form.get(name))).getTime() / 1000);
  if (!Number.isSafeInteger(seconds)) throw new Error('期限日期无效');
  return String(seconds);
}
