import { useRef, useState } from 'react';
import { request } from './api';
import type { Agreement, Task } from './api';

export function AgreementPanel({ task, token, act, refresh, canWrite }: {
  task: Task; token: string; act: (work: () => Promise<void>) => Promise<void>; refresh: () => Promise<void>; canWrite: boolean;
}) {
  const [agreement, setAgreement] = useState<Agreement | null>(null);
  const [editor, setEditor] = useState('');
  const retry = useRef({ body: '', key: crypto.randomUUID() });
  const canRevise = canWrite && ['Draft', 'Published'].includes(task.status);
  async function load() {
    const current = await request<Agreement>(token, `/tasks/${task.task_id}/agreement`);
    setAgreement(current);
    // 编辑器仅包含新版本允许变更的字段，服务端摘要和资金状态不能由页面填写。
    setEditor(JSON.stringify({ expected_task_version_id: current.task_version_id, goal: current.goal,
      budget_total: current.budget_total, settlement_asset: current.settlement_asset,
      input_file_ids: current.input_file_ids, output_requirements: current.output_requirements, privacy_policy: current.privacy_policy }, null, 2));
  }
  return <details><summary>约定摘要与版本</summary>
    <button onClick={() => void act(load)}>读取当前约定</button>
    {agreement && <>
      <p>约定第 {agreement.version_no} 版 · {agreement.status}</p>
      <p>计划摘要：<code>{agreement.plan_hash || '尚未保存计划'}</code></p>
      <p>发布摘要：<code>{agreement.terms_hash || '尚未发布'}</code></p>
      {canRevise && <form onSubmit={event => { event.preventDefault(); void act(async () => {
        const body: unknown = JSON.parse(editor);
        const serialized = JSON.stringify(body);
        if (serialized !== retry.current.body) retry.current = { body: serialized, key: crypto.randomUUID() };
        await request(token, `/tasks/${task.task_id}/versions`, 'POST', body, retry.current.key);
        await refresh(); await load();
      }); }}>
        <label>新版本内容<textarea rows={10} value={editor} onChange={event => setEditor(event.target.value)} /></label>
        <p className="muted">新版本会保留旧约定，释放旧报价预留并返回草稿；需要重新保存计划与发布。已冻结资金条款或存在资金交易时后端拒绝修改。</p>
        <button>创建新约定版本</button>
      </form>}
    </>}
  </details>;
}
