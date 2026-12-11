import { useRef, useState } from 'react';
import { ApiError, request } from './api';
import type { Agreement, Task } from './api';

type Props = { task: Task; token: string; act: (work: () => Promise<void>) => Promise<void>; refresh: () => Promise<void>; canWrite: boolean };

// 预览先向平台核对任务权限，再取得文件服务的短期授权，不接触文件服务管理令牌。
export function FilePreviewButton({ taskId, fileId, token, act }: {
  taskId: string; fileId: string; token: string; act: Props['act'];
}) {
  const [grant, setGrant] = useState<{ read_url: string; expires_at: string } | null>(null);
  return <span>
    <button onClick={() => void act(async () => {
      const current = await request<{ read_url: string; expires_at: string }>(token,
        '/tasks/' + taskId + '/files/' + encodeURIComponent(fileId) + '/grant', 'POST');
      const parsed = new URL(current.read_url);
      if (!['http:', 'https:'].includes(parsed.protocol)) throw new Error('文件服务授权地址无效');
      setGrant(current);
    })}>获取查看授权</button>
    {grant && <a className="button" href={grant.read_url} target="_blank" rel="noreferrer" referrerPolicy="no-referrer">打开或下载文件</a>}
  </span>;
}

export function TaskFiles({ task, token, act, refresh, canWrite }: Props) {
  const [agreement, setAgreement] = useState<Agreement | null>(null);
  const [chosen, setChosen] = useState<File | null>(null);
  const [uploadKey, setUploadKey] = useState<string | null>(null);
  const [uploadStorageKey, setUploadStorageKey] = useState<string | null>(null);
  const [pending, setPending] = useState<{ fileId: string; agreement: Agreement } | null>(null);
  const versionKey = useRef(crypto.randomUUID());

  function chooseFile(file: File | null) {
    setChosen(file);
    if (!file) {
      setUploadKey(null);
      setUploadStorageKey(null);
      return;
    }
    // 文件元信息作为本地索引；稳定键放在浏览器里，刷新后重新选择同一文件即可恢复。
    const storageKey = `agent-platform:upload:${task.task_id}:${file.name}:${file.size}:${file.lastModified}`;
    const savedKey = localStorage.getItem(storageKey) || crypto.randomUUID();
    localStorage.setItem(storageKey, savedKey);
    setUploadStorageKey(storageKey);
    setUploadKey(savedKey);
  }

  async function upload() {
    if (!chosen || !uploadKey || !uploadStorageKey) throw new Error('请先选择文件');
    // 固定上传前的约定版本，加入文件时不覆盖另一个页面已经修改的约定。
    const before = await request<Agreement>(token, '/tasks/' + task.task_id + '/agreement');
    const query = new URLSearchParams({ filename: chosen.name, content_type: chosen.type || 'application/octet-stream' });
    const response = await fetch('/api/v1/tasks/' + task.task_id + '/files?' + query, {
      method: 'POST', cache: 'no-store', headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/octet-stream', 'Idempotency-Key': uploadKey }, body: chosen,
    });
    if (!response.ok) {
      const error = await response.json().catch(() => ({}));
      throw new ApiError(error.code || 'upload_failed', error.message || '上传失败；网络状态不确定时请先核对文件记录', response.status);
    }
    const file: { file_id: string } = await response.json();
    localStorage.removeItem(uploadStorageKey);
    setUploadKey(null);
    setUploadStorageKey(null);
    setPending({ fileId: file.file_id, agreement: before });
  }

  async function attach() {
    if (!pending) return;
    const current = pending.agreement;
    await request(token, '/tasks/' + task.task_id + '/versions', 'POST', {
      expected_task_version_id: current.task_version_id, goal: current.goal, budget_total: current.budget_total,
      settlement_asset: current.settlement_asset, output_requirements: current.output_requirements,
      privacy_policy: current.privacy_policy, input_file_ids: [...current.input_file_ids, pending.fileId],
    }, versionKey.current);
    versionKey.current = crypto.randomUUID();
    setPending(null); await refresh();
  }

  return <details><summary>任务输入文件与上传</summary>
    <button onClick={() => void act(async () => setAgreement(await request<Agreement>(token, '/tasks/' + task.task_id + '/agreement')))}>读取输入文件</button>
    {agreement?.input_file_ids.map(fileId => <div className="list-item" key={fileId}><p><code>{fileId}</code></p>
      <FilePreviewButton taskId={task.task_id} fileId={fileId} token={token} act={act} />
    </div>)}
    {canWrite && task.status === 'Draft' && <>
      <label>上传到此任务<input type="file" disabled={!!pending} onChange={event => chooseFile(event.target.files?.[0] || null)} /></label>
      <button disabled={!chosen || !!pending} onClick={() => void act(upload)}>上传文件</button>
      {chosen && uploadStorageKey && <button type="button" disabled={!!pending} onClick={() => {
        const freshKey = crypto.randomUUID();
        localStorage.setItem(uploadStorageKey, freshKey);
        setUploadKey(freshKey);
      }}>放弃续传并新建上传</button>}
      {pending && <p>已上传 <code>{pending.fileId}</code>。<button onClick={() => void act(attach)}>加入新约定版本</button></p>}
      <p className="muted">网络中断或刷新后重新选择同一文件可续传；如果要改用不同内容，请先新建上传。上传完成后再单独确认加入，失败时保留文件 ID 便于核对。</p>
    </>}
  </details>;
}
