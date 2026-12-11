import { useState } from 'react';
import { request } from './api';
import type { Agent } from './api';

type TokenView = { token_id: string; status: string };
type Props = { agent: Agent; token: string; act: (work: () => Promise<void>) => Promise<void>; refresh: () => Promise<void> };

export function AgentAccess({ agent, token, act, refresh }: Props) {
  const [tokens, setTokens] = useState<TokenView[]>([]);
  const [issued, setIssued] = useState('');
  async function load() {
    setTokens(await request<TokenView[]>(token, `/agents/${agent.agent_id}/tokens`));
  }
  return <details><summary>启用状态与接入凭证</summary>
    <button onClick={() => void act(async () => {
      await request(token, `/agents/${agent.agent_id}/availability`, 'PUT', { enabled: agent.status !== 'active' });
      await refresh();
    })}>{agent.status === 'active' ? '暂停新任务分配' : '恢复新任务分配'}</button>
    <p className="muted">暂停后，已有任务继续按原版本收尾。泄露的接入令牌应单独撤销。</p>
    <button onClick={() => void act(load)}>读取凭证列表</button>
    <button disabled={agent.status !== 'active' || !!issued} onClick={() => void act(async () => {
      // 原始令牌只返回这一次；页面刷新或隐藏后不能从数据库回读。
      const result = await request<{ token_id: string; token: string }>(token, `/agents/${agent.agent_id}/tokens`, 'POST');
      setIssued(result.token); await load();
    })}>签发新的 Agent 令牌</button>
    {issued && <div role="status"><p>请立即保存到 Agent 进程环境，原令牌只显示本次。</p>
      <input aria-label="新签发的 Agent 令牌" readOnly value={issued} autoComplete="off" />
      <button onClick={() => setIssued('')}>已保存，隐藏令牌</button></div>}
    {tokens.map(item => <p key={item.token_id}><code>{item.token_id}</code> · {item.status}
      <button disabled={item.status !== 'active'} onClick={() => void act(async () => {
        await request(token, `/agents/${agent.agent_id}/tokens/${item.token_id}`, 'DELETE'); await load();
      })}>撤销该令牌</button></p>)}
  </details>;
}
