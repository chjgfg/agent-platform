import { useState } from 'react';
import { request } from './api';
import type { Agent, AgentCapability, AgentTool, AgentVersion } from './api';

type Props = {
  agent: Agent;
  token: string;
  act: (work: () => Promise<void>) => Promise<void>;
  refresh: () => Promise<void>;
};

const emptyCapabilities: AgentCapability[] = [{
  capability_key: '', input_schema: null, output_schema: null, quality_signals: null,
}];
const emptyTools: AgentTool[] = [];

function prettyJson(value: unknown): string {
  return JSON.stringify(value ?? [], null, 2);
}

function parseJson<T>(text: string, label: string): T {
  try {
    return JSON.parse(text) as T;
  } catch {
    throw new Error(label + '必须是有效的 JSON');
  }
}

function statusLabel(status: string): string {
  return ({ active: '当前可用', draining: '收尾中', retired: '已退役' } as Record<string, string>)[status] || status;
}

export function AgentVersionPanel({ agent, token, act, refresh }: Props) {
  const [versions, setVersions] = useState<AgentVersion[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [versionLabel, setVersionLabel] = useState('');
  const [endpoint, setEndpoint] = useState('');
  const [publicKey, setPublicKey] = useState('');
  const [capabilitiesText, setCapabilitiesText] = useState(prettyJson(emptyCapabilities));
  const [toolsText, setToolsText] = useState(prettyJson(emptyTools));

  async function load() {
    const rows = await request<AgentVersion[]>(token, '/agents/' + agent.agent_id + '/versions');
    setVersions(rows);
    setLoaded(true);
    const current = rows.find(row => row.is_current);
    if (current) {
      // 新版本表单默认沿用当前版本的连接信息，用户只需修改有变化的字段。
      setEndpoint(current.endpoint);
      setPublicKey(current.public_key);
    }
  }

  async function publish() {
    if (!agent.current_version_id) throw new Error('当前 Agent 没有可替换的版本');
    const capabilities = parseJson<AgentCapability[]>(capabilitiesText, '能力列表');
    const tools = parseJson<AgentTool[]>(toolsText, '工具列表');
    if (!versionLabel.trim()) throw new Error('版本标签不能为空');
    if (!endpoint.trim() || !publicKey.trim()) throw new Error('endpoint 和公钥不能为空');
    await request<AgentVersion>(token, '/agents/' + agent.agent_id + '/versions', 'POST', {
      expected_current_version_id: agent.current_version_id,
      version_label: versionLabel.trim(),
      endpoint: endpoint.trim(),
      public_key: publicKey.trim(),
      capabilities,
      tools,
    }, crypto.randomUUID());
    setVersionLabel('');
    await load();
    await refresh();
  }

  return <details>
    <summary>版本历史与发布</summary>
    <p className="muted">版本只追加不覆盖。已绑定任务继续使用冻结版本，新版本用于后续调度。</p>
    <button onClick={() => void act(load)}>{loaded ? '刷新版本列表' : '读取版本列表'}</button>
    {loaded && versions.length === 0 && <p className="muted">暂无版本记录。</p>}
    {versions.map(version => <div className="version-item" key={version.agent_version_id}>
      <div className="version-heading"><strong>{version.version_label}</strong>
        <span className="pill">{version.is_current ? '当前版本' : statusLabel(version.status)}</span></div>
      <code>{version.agent_version_id}</code>
      <p>{version.endpoint}</p>
      <small>能力 {version.capabilities.length} 项 · 工具 {version.tools.length} 项 · 公钥 {version.public_key}</small>
    </div>)}
    <fieldset>
      <legend>发布新版本</legend>
      <label>版本标签<input value={versionLabel} onChange={event => setVersionLabel(event.target.value)} placeholder="例如 1.1.0" /></label>
      <label>服务 endpoint<input value={endpoint} onChange={event => setEndpoint(event.target.value)} placeholder="https://agent.example.com" /></label>
      <label>Ed25519 公钥（hex）<input value={publicKey} onChange={event => setPublicKey(event.target.value)} /></label>
      <label>能力列表（JSON）<textarea rows={5} value={capabilitiesText} onChange={event => setCapabilitiesText(event.target.value)} /></label>
      <label>工具白名单（JSON）<textarea rows={6} value={toolsText} onChange={event => setToolsText(event.target.value)} /></label>
      <button disabled={!agent.current_version_id} onClick={() => void act(publish)}>发布版本</button>
    </fieldset>
  </details>;
}
