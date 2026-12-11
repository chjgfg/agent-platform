import { useEffect, useRef, useState } from 'react';
import { ApiError, request } from '../api';
import type { CatalogAgent, Pending, Proposal } from './types';

// 每个任务版本单独挂载；离开页面后，迟到响应不能填回新任务。
export function usePlanRequests(taskId: string, token: string, onSaved: () => Promise<void>) {
  const alive = useRef(true);
  const locked = useRef(false);
  const pendingRef = useRef<Pending | null>(null);
  const [busy, setBusy] = useState(false);
  const [pending, setPendingState] = useState<Pending | null>(null);
  const [message, setMessage] = useState('');
  const [agents, setAgents] = useState<CatalogAgent[]>([]);
  const [history, setHistory] = useState<Proposal[]>([]);
  const [saved, setSaved] = useState(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  const path = '/tasks/' + taskId;
  function setPending(value: Pending | null) { pendingRef.current = value; setPendingState(value); }

  async function load() {
    if (locked.current) return;
    locked.current = true; setBusy(true); setMessage(''); setAgents([]); setHistory([]);
    try {
      const [catalog, rows] = await Promise.all([request<CatalogAgent[]>(token, '/agent-catalog'),
        request<Proposal[]>(token, path + '/plan-proposals')]);
      if (!alive.current) return;
      // 能力目录可能包含多个不可变版本；规划选择按当前 Agent 身份交给后端复核。
      setAgents(catalog.filter((agent, index) => catalog.findIndex(row => row.agent_id === agent.agent_id) === index));
      setHistory(rows); setMessage('能力目录与最近建议已读取');
    } catch (error) {
      if (alive.current) setMessage(error instanceof Error ? error.message : '读取失败');
    } finally { locked.current = false; if (alive.current) setBusy(false); }
  }

  async function send(operation: Pending) {
    if (locked.current || (pendingRef.current && operation !== pendingRef.current)) return;
    locked.current = true; setBusy(true); setPending(operation); setMessage('正在提交，请保留当前页面');
    try {
      if (operation.kind === 'generate') {
        const row = await request<Proposal>(token, path + '/plan-proposals', 'POST', operation.body, operation.key);
        if (!alive.current) return;
        setHistory(previous => [row, ...previous.filter(item => item.proposal_id !== row.proposal_id)].slice(0, 20));
        setPending(null); setMessage('规划记录已保存，请检查状态后采用建议');
      } else {
        await request(token, path + '/steps', 'POST', operation.body, operation.key);
        if (!alive.current) return;
        setPending(null); setSaved(true); setMessage('正式计划已保存');
        // 刷新失败不等于保存失败，不能因此自动补发一次写操作。
        try { await onSaved(); } catch { if (alive.current) setMessage('计划已保存，任务详情刷新失败，请重新加载工作台'); }
      }
    } catch (error) {
      if (!alive.current) return;
      const rejected = error instanceof ApiError && [400, 409, 422].includes(error.status);
      if (rejected) setPending(null);
      setMessage((error instanceof Error ? error.message : '请求结果未知') +
        (rejected ? '。请检查输入或重新读取任务版本。' : '。原正文与原请求键已保留，请按原请求查询或重试。'));
    } finally { locked.current = false; if (alive.current) setBusy(false); }
  }
  return { agents, history, busy, pending, message, saved, load, send };
}
