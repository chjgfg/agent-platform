import { useState } from 'react';
import { request } from './api';
import type { Agent, AgentHealth } from './api';

type Props = {
  agent: Agent;
  token: string;
  act: (work: () => Promise<void>) => Promise<void>;
};

function healthLabel(status: string): string {
  return ({ unknown: '未探测', healthy: '正常', unhealthy: '异常' } as Record<string, string>)[status] || status;
}

export function AgentHealthPanel({ agent, token, act }: Props) {
  const [health, setHealth] = useState<AgentHealth | null>(null);
  const [loaded, setLoaded] = useState(false);

  async function load() {
    setHealth(await request<AgentHealth>(token, '/agents/' + agent.agent_id + '/health'));
    setLoaded(true);
  }

  async function probe() {
    setHealth(await request<AgentHealth>(token, '/agents/' + agent.agent_id + '/health', 'POST', undefined, crypto.randomUUID()));
    setLoaded(true);
  }

  return <details>
    <summary>健康状态</summary>
    <p className="muted">健康探测要求公网 HTTPS endpoint，不跟随重定向，不发送任务内容、平台令牌或模型凭证。异常 Agent 不会被新调度选中；已有执行继续收尾。</p>
    <button onClick={() => void act(load)}>{loaded ? '刷新状态' : '读取状态'}</button>
    <button onClick={() => void act(probe)}>立即探测</button>
    {health && <div className="health-item">
      <strong>{healthLabel(health.status)}</strong><span className="pill">连续失败 {health.consecutive_failures} 次</span>
      <p>版本：{health.agent_version_id || '未绑定'} · endpoint：{health.checked_endpoint}</p>
      <small>最近探测：{health.last_probe_at || '无'} · 最近成功：{health.last_success_at || '无'} · 延迟：{health.latency_ms == null ? '无' : String(health.latency_ms) + ' ms'}</small>
      {health.error_message && <p className="muted">{health.error_code}: {health.error_message}</p>}
    </div>}
  </details>;
}
