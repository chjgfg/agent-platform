import { useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { request } from './api';

type Props = { callId: string; token: string; onSaved: () => Promise<void> };

// 按外部账单证据做最终人工核对；模型结果和链上付款各自独立。
export function ModelCostForm({ callId, token, onSaved }: Props) {
  const [cost, setCost] = useState('');
  const [evidence, setEvidence] = useState('');
  const [pricing, setPricing] = useState('');
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState('');
  const previous = useRef({ body: '', key: '' });

  async function submit(event: FormEvent) {
    event.preventDefault();
    setError('');
    const body = { actual_cost: cost.trim(), evidence_sha256: evidence.trim(), pricing_sha256: pricing.trim() };
    if (!confirmed || !/^(0|[1-9][0-9]{0,19})$/.test(body.actual_cost) ||
      !/^[0-9a-f]{64}$/.test(body.evidence_sha256) || !/^[0-9a-f]{64}$/.test(body.pricing_sha256)) {
      setError('请填写最小单位整数、两份有效摘要，并确认已核对原件。');
      return;
    }
    // 响应丢失时原正文复用原键，改正文才换键；Token 和账单不写浏览器存储。
    const serialized = JSON.stringify(body);
    if (previous.current.body !== serialized) previous.current = { body: serialized, key: crypto.randomUUID() };
    setBusy(true);
    try {
      await request(token, '/model-calls/' + encodeURIComponent(callId) + '/reconciliation', 'POST', body, previous.current.key);
      setSaved(true);
      await onSaved();
    } catch (reason) {
      setError(String(reason));
    } finally { setBusy(false); }
  }

  return <details><summary>核对费用（管理员）</summary>
    <p>按原始账单和计价依据填写平台最小单位。每次调用只能最终核对一次，请保存证据原件及其摘要。</p>
    <p>实际费用超过预留时会如实记账，可能阻止任务继续支出。填写零也必须有无扣费证据。</p>
    {saved && <p role="status">费用已核对。</p>}
    {error && <p role="alert">{error}</p>}
    {!saved && <form onSubmit={event => void submit(event)}>
      <fieldset disabled={busy}>
        <label>实际费用（最小单位整数）<input value={cost} onChange={event => setCost(event.target.value)} inputMode="numeric" required /></label>
        <label>账单或无扣费证据 SHA-256<input value={evidence} onChange={event => setEvidence(event.target.value)} minLength={64} maxLength={64} required /></label>
        <label>计价与换算依据 SHA-256<input value={pricing} onChange={event => setPricing(event.target.value)} minLength={64} maxLength={64} required /></label>
        <label className="check"><input type="checkbox" checked={confirmed} onChange={event => setConfirmed(event.target.checked)} />我已核对证据原件、费用和计价单位，确认提交最终记录</label>
        <button disabled={!confirmed || busy} type="submit">{busy ? '正在提交…' : '提交最终费用核对'}</button>
      </fieldset>
    </form>}
  </details>;
}
