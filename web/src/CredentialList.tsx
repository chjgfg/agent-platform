import { useState } from 'react';
import { request } from './api';

type Credential = { credential_id: string; channel_id: string; key_version: string; key_fingerprint: string | null; status: string };

export function CredentialList({ token, act }: { token: string; act: (work: () => Promise<void>) => Promise<void> }) {
  const [rows, setRows] = useState<Credential[]>([]);
  async function load() { setRows(await request<Credential[]>(token, '/model-credentials')); }
  // 列表只接收后端选出的公开管理字段，不接收明文、密文或环境引用。
  return <details><summary>已有凭证与撤销</summary>
    <button disabled={!token} onClick={() => void act(load)}>读取凭证标签</button>
    {rows.map(row => <div className="list-item" key={row.credential_id}>
      <p><code>{row.channel_id}</code> · {row.key_version} · {row.key_fingerprint || '无指纹'} · {row.status}</p>
      <button disabled={row.status !== 'active'} onClick={() => void act(async () => {
        await request(token, `/model-credentials/${row.credential_id}`, 'DELETE'); await load();
      })}>撤销此模型凭证</button>
    </div>)}
  </details>;
}
