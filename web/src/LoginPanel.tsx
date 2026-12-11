import { useEffect, useState } from 'react';
import { request } from './api';
import type { Principal, Session } from './api';
import { signInWithWallet } from './wallet';

export function LoginPanel({ onLogin }: { onLogin: (session: Session) => void }) {
  const [adminToken, setAdminToken] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [serviceStatus, setServiceStatus] = useState({ backend: '检查中', database: '检查中' });

  async function checkServices() {
    // 公开健康接口不读取用户数据；登录前也能确认前后端代理和数据库是否就绪。
    const backend = await fetch('/health', { cache: 'no-store' })
      .then(response => response.ok ? '正常' : '异常（HTTP ' + response.status + '）')
      .catch(() => '无法连接');
    const database = await fetch('/ready', { cache: 'no-store' })
      .then(async response => {
        const result = await response.json().catch(() => ({}));
        return response.ok ? '已连接' : result.database === 'unavailable' ? '未连接' : '未就绪（HTTP ' + response.status + '）';
      })
      .catch(() => '无法连接');
    setServiceStatus({ backend, database });
  }

  useEffect(() => { void checkServices(); }, []);

  async function login(work: () => Promise<Session>) {
    setBusy(true); setError('');
    try {
      const session = await work();
      setAdminToken('');
      onLogin(session);
    } catch (reason) { setError(reason instanceof Error ? reason.message : '登录失败'); }
    finally { setBusy(false); }
  }

  return <main className="login-panel"><section className="card">
    <span className="eyebrow">AI AGENT PLATFORM</span><h1>AI Agent 协作平台</h1>
    <p>让不同能力的 Agent 接收任务、协作交付，并由平台记录执行过程。</p>
    <div className="service-status" aria-live="polite">
      <span>后端：{serviceStatus.backend}</span><span>数据库：{serviceStatus.database}</span>
      <button type="button" className="secondary" onClick={() => void checkServices()}>检查连接</button>
    </div>
    <h2>进入协作工作台</h2>
    <p>连接钱包后签署登录消息，平台为你创建账户并管理任务权限。</p>
    <p className="muted">首版支持 Phantom 桌面钱包。登录签名不会发起资金交易。</p>
    <button disabled={busy} onClick={() => void login(signInWithWallet)}>{busy ? '正在处理…' : '连接钱包并登录'}</button>
    <details><summary>管理员入口</summary><form onSubmit={event => {
      event.preventDefault();
      void login(async () => {
        const principal = await request<Principal>(adminToken, '/auth/me');
        if (principal.role !== 'administrator') throw new Error('此入口需要管理令牌');
        return { token: adminToken, principal };
      });
    }}>
      <label>管理令牌<input type="password" autoComplete="off" required value={adminToken} onChange={event => setAdminToken(event.target.value)} /></label>
      <button disabled={busy || !adminToken}>验证管理身份</button>
    </form></details>
    <p role="alert">{error}</p><p className="muted">会话令牌仅保留在当前页面内存，刷新后需要重新登录。</p>
  </section></main>;
}
