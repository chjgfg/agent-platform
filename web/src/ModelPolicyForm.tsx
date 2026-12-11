import { useState } from 'react';
import { request } from './api';
import type { Agent, Channel, ModelCandidate } from './api';

type Props = { agent: Agent; channels: Channel[]; token: string; act: (work: () => Promise<void>) => Promise<void> };

// 候选顺序即数据库里的优先级。新增、移除和排序都通过接口保存，不创建 Agent 代码目录。
export function ModelPolicyForm({ agent, channels, token, act }: Props) {
  const [candidates, setCandidates] = useState<ModelCandidate[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [saved, setSaved] = useState(false);
  function change(index: number, field: keyof ModelCandidate, value: string) {
    setSaved(false);
    setCandidates(rows => rows.map((row, position) => position === index ? { ...row, [field]: value } : row));
  }
  function move(index: number, offset: number) {
    const next = [...candidates];
    [next[index], next[index + offset]] = [next[index + offset], next[index]];
    setCandidates(next); setSaved(false);
  }
  return <details><summary>模型渠道选择策略</summary>
    <button onClick={() => void act(async () => {
      const policy = await request<{ candidates: ModelCandidate[] }>(token, `/agents/${agent.agent_id}/model-policy`);
      setCandidates(policy.candidates); setLoaded(true); setSaved(false);
    })}>读取已保存策略</button>
    {loaded && <form onSubmit={event => { event.preventDefault(); void act(async () => {
      await request(token, `/agents/${agent.agent_id}/model-policy`, 'PUT', { candidates }); setSaved(true);
    }); }}>
      {candidates.map((candidate, index) => <fieldset key={index}><legend>优先级 {index + 1}</legend>
        <label>渠道<select value={candidate.channel_id} required onChange={event => change(index, 'channel_id', event.target.value)}>
          <option value="" disabled>选择渠道</option>
          {channels.map(channel => <option key={channel.channel_id} value={channel.channel_id}>{channel.name}</option>)}
        </select></label>
        <label>模型名<input required value={candidate.model_name} onChange={event => change(index, 'model_name', event.target.value)} /></label>
        <label>单次费用预留<input required pattern="[0-9]+" value={candidate.max_cost} onChange={event => change(index, 'max_cost', event.target.value)} /></label>
        <button type="button" disabled={index === 0} onClick={() => move(index, -1)}>上移</button>
        <button type="button" disabled={index === candidates.length - 1} onClick={() => move(index, 1)}>下移</button>
        <button type="button" onClick={() => { setCandidates(rows => rows.filter((_, position) => position !== index)); setSaved(false); }}>移除</button>
      </fieldset>)}
      <button type="button" disabled={candidates.length >= 16 || !channels.length} onClick={() => {
        setCandidates(rows => [...rows, { channel_id: channels[0].channel_id, model_name: '', max_cost: '1' }]); setSaved(false);
      }}>添加候选</button>
      <button disabled={!candidates.length}>保存到数据库</button>
      {saved && <p role="status">模型选择策略已保存。</p>}
      <p className="muted">调用前按顺序选择符合条件的渠道。请求发出后超时，保留未知状态等待核对。</p>
    </form>}
  </details>;
}
