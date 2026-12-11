import { useRef, useState } from 'react';
import { request } from './api';
import type { Agent, Channel, ChannelModel, ModelCandidate } from './api';

type Props = { agent: Agent; channels: Channel[]; token: string; act: (work: () => Promise<void>) => Promise<void> };

// 候选顺序即数据库优先级。模型来自目录，变更后每次调用仍由后端复核。
export function ModelPolicyForm({ agent, channels, token, act }: Props) {
  const [candidates, setCandidates] = useState<ModelCandidate[]>([]);
  const [catalog, setCatalog] = useState<Record<string, ChannelModel[]>>({});
  const [loaded, setLoaded] = useState(false);
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);
  const inFlight = useRef(false);
  const activeModels = (channelId: string) => (catalog[channelId] ?? []).filter(model => model.definition.status === 'active');
  const valid = candidates.length > 0 && candidates.every(candidate => activeModels(candidate.channel_id)
    .some(model => model.definition.model_name === candidate.model_name));

  // 刷新策略时同时重读目录；任何读取失败都清掉旧选项，避免继续显示过期能力。
  async function load() {
    if (inFlight.current) return;
    inFlight.current = true; setBusy(true); setLoaded(false); setSaved(false); setCatalog({}); setCandidates([]);
    try {
      await act(async () => {
        const [policy, catalogs] = await Promise.all([
          request<{ candidates: ModelCandidate[] }>(token, '/agents/' + agent.agent_id + '/model-policy'),
          Promise.all(channels.map(async channel => [channel.channel_id, await request<ChannelModel[]>(token,
            '/model-channels/' + encodeURIComponent(channel.channel_id) + '/models')] as const)),
        ]);
        setCatalog(Object.fromEntries(catalogs)); setCandidates(policy.candidates); setLoaded(true);
      });
    } finally { inFlight.current = false; setBusy(false); }
  }
  function change(index: number, field: keyof ModelCandidate, value: string) {
    setSaved(false);
    setCandidates(rows => rows.map((row, position) => position === index
      ? { ...row, [field]: value, ...(field === 'channel_id' ? { model_name: '' } : {}) } : row));
  }
  function move(index: number, offset: number) {
    const next = [...candidates];
    [next[index], next[index + offset]] = [next[index + offset], next[index]];
    setCandidates(next); setSaved(false);
  }
  async function save() {
    if (!valid || inFlight.current) return;
    inFlight.current = true; setBusy(true); setSaved(false);
    try {
      await act(async () => {
        await request(token, '/agents/' + agent.agent_id + '/model-policy', 'PUT', { candidates });
        setSaved(true);
      });
    } finally { inFlight.current = false; setBusy(false); }
  }
  return <details><summary>模型渠道选择策略</summary>
    <button disabled={busy} onClick={() => void load()}>读取已保存策略和模型目录</button>
    {loaded && <form onSubmit={event => { event.preventDefault(); void save(); }}><fieldset disabled={busy}>
      <legend>按候选顺序选择</legend>
      {candidates.map((candidate, index) => {
        const models = activeModels(candidate.channel_id);
        const selected = models.find(model => model.definition.model_name === candidate.model_name);
        return <fieldset key={index}><legend>优先级 {index + 1}</legend>
          <label>渠道<select value={candidate.channel_id} required onChange={event => change(index, 'channel_id', event.target.value)}>
            <option value="" disabled>选择渠道</option>
            {!channels.some(channel => channel.channel_id === candidate.channel_id) && candidate.channel_id &&
              <option disabled value={candidate.channel_id}>原渠道已不可用</option>}
            {channels.map(channel => <option key={channel.channel_id} value={channel.channel_id}>{channel.name}</option>)}
          </select></label>
          <label>模型<select required value={candidate.model_name} onChange={event => change(index, 'model_name', event.target.value)}>
            <option value="" disabled>从已启用目录选择模型</option>
            {!selected && candidate.model_name && <option disabled value={candidate.model_name}>{candidate.model_name}（未登记或已停用）</option>}
            {models.map(model => <option key={model.channel_model_id} value={model.definition.model_name}>{model.definition.model_name}</option>)}
          </select></label>
          {!models.length && <p>该渠道没有启用的模型，请先在模型渠道页面登记，再重新读取目录。</p>}
          {selected && <p className="muted">输出上限 {selected.definition.max_output_tokens} tokens；{selected.definition.tool_calling ? '可选工具调用' : '未启用工具能力'}。</p>}
          <label>单次费用预留<input required pattern="[1-9][0-9]*" value={candidate.max_cost} onChange={event => change(index, 'max_cost', event.target.value)} /></label>
          <button type="button" disabled={index === 0} onClick={() => move(index, -1)}>上移</button>
          <button type="button" disabled={index === candidates.length - 1} onClick={() => move(index, 1)}>下移</button>
          <button type="button" onClick={() => { setCandidates(rows => rows.filter((_, position) => position !== index)); setSaved(false); }}>移除</button>
        </fieldset>;
      })}
      <button type="button" disabled={candidates.length >= 16 || !channels.length} onClick={() => {
        setCandidates(rows => [...rows, { channel_id: channels[0].channel_id, model_name: '', max_cost: '1' }]); setSaved(false);
      }}>添加候选</button>
      <button disabled={!valid}>保存到数据库</button>
      {saved && <p role="status">模型选择策略已保存。</p>}
      <p className="muted">请求前按顺序筛选模型能力、隐私、健康及预算。请求发出后超时，保留未知状态等待核对。</p>
    </fieldset></form>}
  </details>;
}
