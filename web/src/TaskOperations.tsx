import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { request } from './api';
import type { Artifact, Execution, ExecutionEvent, Review, Task } from './api';
import { FilePreviewButton } from './TaskFiles';
import { ModelCallsPanel } from './ModelCallsPanel';

type Props = {
  task: Task;
  token: string;
  act: (work: () => Promise<void>) => Promise<void>;
  refreshTask: () => Promise<void>;
  canWrite: boolean;
  administrator: boolean;
};

// 同一正文重试复用原键；修改正文后换键。密钥和访问令牌均不写浏览器持久存储。
function useRequestKey() {
  const current = useRef({ body: '', key: crypto.randomUUID() });
  return (body: unknown) => {
    const serialized = JSON.stringify(body);
    if (current.current.body !== serialized) {
      current.current = { body: serialized, key: crypto.randomUUID() };
    }
    return current.current.key;
  };
}

export function TaskOperations({ task, token, act, refreshTask, canWrite, administrator }: Props) {
  const [artifacts, setArtifacts] = useState<Artifact[]>([]);
  const [reviews, setReviews] = useState<Review[]>([]);
  const [executions, setExecutions] = useState<Execution[]>([]);
  const [events, setEvents] = useState<ExecutionEvent[]>([]);
  const [feedback, setFeedback] = useState('');
  const [checked, setChecked] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState('');
  const generation = useRef(0);
  const requestKey = useRequestKey();

  async function load() {
    const currentGeneration = ++generation.current;
    const base = `/tasks/${task.task_id}`;
    const [files, history, runs, timeline] = await Promise.all([
      request<Artifact[]>(token, `${base}/artifacts`),
      request<Review[]>(token, `${base}/reviews`),
      request<Execution[]>(token, `${base}/executions`),
      request<ExecutionEvent[]>(token, `${base}/events`),
    ]);
    if (currentGeneration !== generation.current) return;
    setArtifacts(files); setReviews(history); setExecutions(runs); setEvents(timeline);
    setChecked(false); setLoaded(true); setError('');
  }

  useEffect(() => {
    let disposed = false;
    setLoaded(false);
    // 切换任务时卸载组件，旧请求返回后不影响新的任务验收。
    void load().catch(reason => { if (!disposed) setError(String(reason)); });
    return () => { disposed = true; generation.current += 1; };
  }, [task.task_id, task.status, token]);

  function review(decision: 'approve' | 'revision') {
    void act(async () => {
      const body = {
        task_version_id: task.task_version_id, expected_review_count: reviews.length,
        decision, artifact_ids: artifacts.map(file => file.artifact_id), feedback,
      };
      await request(token, `/tasks/${task.task_id}/review`, 'POST', body, requestKey(body));
      await load(); await refreshTask();
    });
  }

  return <div className="task-operations">
    <h3>交付物与验收</h3>
    {error && <p role="alert">{error}</p>}
    {!loaded && <p>等待读取当前交付版本…</p>}
    {artifacts.map(file => <div className="list-item" key={file.artifact_id}>
      <strong>{file.name || file.file_id}</strong>
      <p><code>{file.file_id}</code></p><p>SHA-256：<code>{file.sha256}</code></p>
      <FilePreviewButton taskId={task.task_id} fileId={file.file_id} token={token} act={act} />
    </div>)}
    {loaded && artifacts.length === 0 && <p className="muted">本轮没有文件交付物。</p>}
    {canWrite && ['Submitted', 'UnderReview'].includes(task.status) && <>
      <label>验收意见或返工要求<textarea value={feedback} maxLength={8192} onChange={event => setFeedback(event.target.value)} /></label>
      <label className="check"><input type="checkbox" checked={checked} onChange={event => setChecked(event.target.checked)} />
        已查看本轮全部交付物与摘要，确认验收第 {reviews.length + 1} 轮</label>
      <button disabled={!loaded || !checked} onClick={() => review('approve')}>通过验收</button>
      <button disabled={!loaded || !checked || !feedback.trim()} onClick={() => review('revision')}>退回并附返工要求</button>
      <p className="muted">这里记录链下验收；付款以钱包交易及链上确认为准。</p>
    </>}
    <details><summary>验收历史（{reviews.length}）</summary>
      {reviews.map((item, index) => <p key={item.review_id}>第 {index + 1} 轮 · {item.decision === 'approve' ? '通过' : '返工'} · {item.feedback}</p>)}
    </details>
    <h3>执行记录</h3>
    {executions.map(run => <div className="list-item" key={run.execution_id}>
      <code>{run.execution_id}</code><p>第 {run.attempt} 次 · {run.status} · {run.failure_code}</p>
      <ExecutionInput executionId={run.execution_id} token={token} act={act} />
      {canWrite && task.task_version_id && ['Assigned', 'Running'].includes(run.status) && <CancellationForm
        run={run} taskVersionId={task.task_version_id} token={token} act={act}
        keyFor={requestKey} reload={async () => { await load(); await refreshTask(); }}
      />}
      {canWrite && ['Unknown', 'Failed', 'WaitingInput'].includes(run.status) &&
        <RecoveryForm run={run} token={token} act={act} reload={async () => { await load(); await refreshTask(); }} />}
    </div>)}
    <details><summary>最近执行事件（最多 200 条）</summary>
      {events.map(event => <div className="list-item" key={event.event_id}><strong>{event.event_type}</strong>
        <p><code>{event.execution_id}</code></p><pre>{JSON.stringify(event.data, null, 2)}</pre></div>)}
    </details>
    <button onClick={() => void act(load)}>刷新交付与执行</button>
    <ModelCallsPanel key={task.task_id} taskId={task.task_id} token={token} administrator={administrator} />
  </div>;
}

function CancellationForm({ run, taskVersionId, token, act, keyFor, reload }: {
  run: Execution; taskVersionId: string; token: string; act: Props['act'];
  keyFor: (body: unknown) => string; reload: () => Promise<void>;
}) {
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    void act(async () => {
      const reason = String(form.get('reason') || '').trim();
      if (new TextEncoder().encode(reason).length > 512) {
        throw new Error('停止原因不能超过 512 字节');
      }
      const body = { expected_task_version_id: taskVersionId, reason: reason || null };
      // 固定当前任务版本并复用幂等键，避免页面重试时针对新版本重复发起操作。
      await request(token, '/executions/' + run.execution_id + '/cancel', 'POST', body, keyFor(body));
      await reload();
    });
  }
  return <details><summary>请求停止当前 Agent 执行</summary>
    <form onSubmit={submit}>
      <label>停止原因（可选，最多 512 字节）
        <textarea name="reason" maxLength={512} />
      </label>
      <button type="submit">请求停止并转入待核对</button>
    </form>
    <p className="muted">平台会在 Agent 下次心跳时发送停止信号；执行结果需要人工核对。此操作不会退款或解除链上资金锁定。</p>
  </details>;
}

function ExecutionInput({ executionId, token, act }: { executionId: string; token: string; act: Props['act'] }) {
  const [snapshot, setSnapshot] = useState<{ input_sha256: string; manifest: unknown } | null>(null);
  return <details><summary>本次执行的冻结输入</summary>
    <button onClick={() => void act(async () => setSnapshot(await request<{ input_sha256: string; manifest: unknown }>(token, '/executions/' + executionId + '/input')))}>读取并校验输入快照</button>
    {snapshot && <><p>SHA-256：<code>{snapshot.input_sha256}</code></p><pre>{JSON.stringify(snapshot.manifest, null, 2)}</pre></>}
  </details>;
}

function RecoveryForm({ run, token, act, reload }: {
  run: Execution; token: string; act: Props['act']; reload: () => Promise<void>;
}) {
  const key = useRequestKey();
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    void act(async () => {
      const body = { expected_attempt: run.attempt, side_effects_verified_safe: true, evidence: form.get('evidence') };
      await request(token, `/executions/${run.execution_id}/retry`, 'POST', body, key(body));
      await reload();
    });
  }
  return <details><summary>核对后创建新执行代次</summary><form onSubmit={submit}>
    <label>副作用核对证据<textarea name="evidence" required minLength={8} maxLength={8192} /></label>
    <label className="check"><input type="checkbox" required />已核对模型、文件和外部操作，可以安全重试</label>
    <button>保留旧执行并重新排队</button>
  </form></details>;
}
