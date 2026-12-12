import { useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { ApiError, request } from './api';

type Limits = { channel_id: string; max_in_flight: number; requests_per_minute: number; revision: string };
type Pending = { key: string; body: { max_in_flight: number; requests_per_minute: number; expected_revision: string } };

// 页面只编辑明确读到的版本；保存结果未知时冻结原正文和键，避免盲目覆盖新配置。
export function ChannelLimitsPanel({ channelId, token }: { channelId: string; token: string }) {
  const [limits, setLimits] = useState<Limits | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('读取后设置此渠道的共享调用额度。');
  const inFlight = useRef(false);
  const path = '/model-channels/' + encodeURIComponent(channelId) + '/limits';
  async function load() {
    if (inFlight.current || pending) return;
    inFlight.current = true; setBusy(true); setLimits(null);
    try { setLimits(await request<Limits>(token, path)); setMessage('已读取。任务执行和草稿规划共用此额度。'); }
    catch (error) { setMessage(error instanceof Error ? error.message : '读取失败'); }
    finally { inFlight.current = false; setBusy(false); }
  }
  async function save(work: Pending) {
    if (inFlight.current) return;
    inFlight.current = true; setBusy(true); setPending(work);
    try {
      await request(token, path, 'PUT', work.body, work.key);
      setPending(null); setLimits(null); setMessage('限流配置已保存，请重新读取。已有请求继续处理。');
    } catch (error) {
      // 明确拒绝后重新读取；网络/服务故障可能已提交，必须保留原请求供重试。
      if (error instanceof ApiError && [400, 401, 403, 404, 409, 422].includes(error.status)) { setPending(null); setLimits(null); }
      setMessage(error instanceof Error ? error.message : '保存结果未知，请按原请求重试');
    } finally { inFlight.current = false; setBusy(false); }
  }
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!limits || busy || pending) return;
    const data = new FormData(event.currentTarget);
    void save({ key: crypto.randomUUID(), body: { max_in_flight: Number(data.get('concurrency')),
      requests_per_minute: Number(data.get('rate')), expected_revision: limits.revision } });
  }
  return <details><summary>渠道并发与速率</summary>
    <button disabled={busy || !!pending} onClick={() => void load()}>读取限流配置</button>
    <p role="status">{message}</p>
    {pending && <button disabled={busy} onClick={() => void save(pending)}>按原请求重试限流保存</button>}
    {limits && <form key={limits.revision} onSubmit={submit}><fieldset disabled={busy || !!pending}>
      <legend>共享调用额度</legend>
      <label>最多在途调用<input name="concurrency" type="number" required min="1" max="128" step="1" defaultValue={limits.max_in_flight} /></label>
      <label>每六十秒最多登记<input name="rate" type="number" required min="1" max="100000" step="1" defaultValue={limits.requests_per_minute} /></label>
      <p className="muted">同一渠道的所有 Agent 与草稿规划共用。登记后失败也计入六十秒窗口；满额拒绝新调用。降低额度不会取消已有请求。</p>
      <button>保存限流配置</button>
    </fieldset></form>}
  </details>;
}
