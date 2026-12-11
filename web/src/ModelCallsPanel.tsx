import { useEffect, useRef, useState } from 'react';
import { request } from './api';
import type { ModelCallPage, ModelCallRecord } from './api';
import { ModelCostForm } from './ModelCostForm';

const callLabels: Record<string, string> = {
  pending: '处理中，尚未确认', completed: '模型已返回', unknown: '结果待核对', failed: '调用失败',
};
const usageLabels: Record<string, string> = {
  unknown: '用量待核对', pending_reconciliation: '费用待对账', not_applicable: '未发送，无供应商用量', reconciled: '费用已人工核对',
};
const budgetLabels: Record<string, string> = { reserved: '预留中', unknown: '占用待核对', spent: '已记实际支出', released: '已释放' };

export function ModelCallsPanel({ taskId, token, administrator = false }: { taskId: string; token: string; administrator?: boolean }) {
  const [items, setItems] = useState<ModelCallRecord[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const generation = useRef(0);

  async function load(before?: string) {
    const current = ++generation.current;
    setBusy(true); setError('');
    try {
      const query = new URLSearchParams({ limit: '30' });
      if (before) query.set('before', before);
      const page = await request<ModelCallPage>(token, '/tasks/' + encodeURIComponent(taskId) + '/model-calls?' + query);
      // 切换任务/刷新后丢弃旧分页响应，不能把另一个任务记录拼到当前列表。
      if (current !== generation.current) return;
      setItems(previous => before ? [...previous, ...page.items] : page.items);
      setCursor(page.next_cursor); setLoaded(true);
    } catch (reason) {
      if (current === generation.current) setError(String(reason));
    } finally {
      if (current === generation.current) setBusy(false);
    }
  }

  useEffect(() => {
    setItems([]); setCursor(null); setLoaded(false);
    void load();
    return () => { generation.current += 1; };
  }, [taskId, token]);

  return <section aria-label="模型调用记录">
    <h3>模型调用与费用核对</h3>
    <p className="muted">额度按平台最小计费单位展示。预留上限不代表实际费用，缺失用量显示“待核对”。</p>
    {error && <p role="alert">{error}</p>}
    {!loaded && busy && <p>正在读取模型调用…</p>}
    {loaded && items.length === 0 && <p>当前任务还没有模型调用记录。</p>}
    {items.map(item => <article className="list-item" key={item.call_id}>
      <strong>{item.model_name}</strong><span className="pill">{callLabels[item.status] || item.status}</span>
      <p>渠道：<code>{item.channel_id}</code></p>
      <p>请求：<code>{item.request_id}</code></p>
      <p>执行：<code>{item.execution_id || '未绑定'}</code></p>
      <p>输入 token：{item.input_tokens ?? '待核对'} · 输出 token：{item.output_tokens ?? '待核对'}</p>
      <p>预留上限：{item.reserved_amount ?? '待核对'} · 实际费用：{item.actual_cost ?? '待核对'}</p>
      <p>预算账面金额：{item.accounted_amount ?? '待核对'} · {usageLabels[item.usage_status] || item.usage_status} · {budgetLabels[item.reservation_status || ''] || '待核对'}</p>
      {item.error_code && <p>错误码：<code>{item.error_code}</code></p>}
      {item.started_at && <p>开始：<time dateTime={item.started_at}>{new Date(item.started_at).toLocaleString()}</time></p>}
      <details><summary>选择与追溯信息</summary>
        <p>Agent：<code>{item.agent_id}</code></p>
        <p>任务版本：<code>{item.task_version_id || '未记录'}</code></p>
        <p>选择：<code>{item.selection_id}</code> · 策略：<code>{item.policy_id || '未记录'}</code></p>
        <p>原因：{item.selection_reason || '未记录'} · 隐私：{item.privacy_check || '未记录'} · 预算：{item.budget_check || '未记录'}</p>
      </details>
      {administrator && item.finished_at && item.actual_cost === null &&
        ((item.status === 'completed' && item.usage_status === 'pending_reconciliation') || (item.status === 'unknown' && item.usage_status === 'unknown')) &&
        <ModelCostForm callId={item.call_id} token={token} onSaved={() => load()} />}
    </article>)}
    <button disabled={busy} onClick={() => void load()}>刷新模型调用</button>
    {cursor && <button disabled={busy} onClick={() => void load(cursor)}>加载更早调用</button>}
  </section>;
}
