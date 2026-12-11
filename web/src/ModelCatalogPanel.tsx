import { useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { ApiError, request } from './api';
import type { ChannelModel, ModelDefinition } from './api';

type Props = { channelId: string; token: string };
type Pending = { body: { definition: ModelDefinition; expected_revision: string | null }; key: string };

// 目录和表单直接读写后端。未知写结果保留正文及幂等键，避免重试变成第二次修改。
export function ModelCatalogPanel({ channelId, token }: Props) {
  const [models, setModels] = useState<ChannelModel[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [editing, setEditing] = useState<ChannelModel | null>(null);
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const [message, setMessage] = useState('点击读取，管理此渠道提供的模型。');
  const [formVersion, setFormVersion] = useState(0);
  const inFlight = useRef(false);
  const path = '/model-channels/' + encodeURIComponent(channelId) + '/models';

  async function load() {
    if (inFlight.current || pending) return;
    inFlight.current = true; setBusy(true); setLoaded(false); setModels([]);
    try {
      const rows = await request<ChannelModel[]>(token, path);
      setModels(rows); setLoaded(true); setEditing(null); setFormVersion(value => value + 1);
      setMessage(rows.length ? '目录已读取。能力变更后，策略与调用会重新核对。' : '尚未登记模型，请填写下方表单。');
    } catch (error) { setMessage(error instanceof Error ? error.message : '读取失败'); }
    finally { inFlight.current = false; setBusy(false); }
  }

  async function save(work: Pending) {
    if (inFlight.current) return;
    inFlight.current = true; setBusy(true); setPending(work);
    try {
      await request(token, path, 'PUT', work.body, work.key);
      setPending(null); setLoaded(false); setModels([]); setEditing(null);
      setMessage('模型已保存到数据库。请重新读取目录查看。');
    } catch (error) {
      // 明确的参数/版本拒绝没有提交；未知结果必须复用原请求，不能换键重做。
      if (error instanceof ApiError && [400, 401, 403, 404, 409, 422].includes(error.status)) setPending(null);
      setMessage(error instanceof Error ? error.message : '保存结果未知，请按原请求重试');
    } finally { inFlight.current = false; setBusy(false); }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || pending) return;
    const form = new FormData(event.currentTarget);
    const context = String(form.get('context') || '');
    const definition: ModelDefinition = {
      model_name: String(form.get('model_name')), input_modalities: ['text'], output_modalities: ['text'],
      context_tokens: context ? Number(context) : null, max_output_tokens: Number(form.get('output')),
      tool_calling: form.get('tools') === 'on', structured_output: form.get('structured') === 'on',
      status: String(form.get('status')),
    };
    void save({ body: { definition, expected_revision: editing?.revision ?? null }, key: crypto.randomUUID() });
  }

  return <details><summary>模型目录与能力</summary>
    <button disabled={busy || !!pending} onClick={() => void load()}>读取模型目录</button>
    <p role="status">{message}</p>
    {pending && <button disabled={busy} onClick={() => void save(pending)}>按原请求重试模型保存</button>}
    {loaded && <>
      <ul>{models.map(model => <li key={model.channel_model_id}>
        <strong>{model.definition.model_name}</strong> · {model.definition.status === 'active' ? '启用' : '停用'}
        {' · 输出上限 '}{model.definition.max_output_tokens}{' · '}{model.definition.tool_calling ? '支持工具' : '未启用工具能力'}
        <button disabled={busy || !!pending} onClick={() => { setEditing(model); setFormVersion(value => value + 1); }}>修改</button>
      </li>)}</ul>
      <button disabled={busy || !!pending} onClick={() => { setEditing(null); setFormVersion(value => value + 1); }}>登记新模型</button>
      <form key={formVersion} onSubmit={submit}><fieldset disabled={busy || !!pending}>
        <legend>{editing ? '修改已登记模型' : '登记模型'}</legend>
        <label>模型名（与接口精确一致）<input name="model_name" required maxLength={255} readOnly={!!editing} defaultValue={editing?.definition.model_name ?? ''} /></label>
        <label>最大输出 tokens<input name="output" type="number" required min="1" max="65536" step="1" defaultValue={editing?.definition.max_output_tokens ?? 4096} /></label>
        <label>上下文 tokens（可留空，仅展示）<input name="context" type="number" min="1" max="2147483647" step="1" defaultValue={editing?.definition.context_tokens ?? ''} /></label>
        <label className="check"><input name="tools" type="checkbox" defaultChecked={editing?.definition.tool_calling ?? false} />已确认支持工具调用</label>
        <label className="check"><input name="structured" type="checkbox" defaultChecked={editing?.definition.structured_output ?? false} />已确认支持结构化输出（登记信息）</label>
        <label>状态<select name="status" defaultValue={editing?.definition.status ?? 'active'}><option value="active">启用</option><option value="disabled">停用</option></select></label>
        <p className="muted">当前只接收文本输入和文本输出；能力由管理员核实，接口列出名称不代表能力已验证。停用会阻止后续选择，已有请求可能仍在处理。</p>
        <button>保存模型目录</button>
      </fieldset></form>
    </>}
  </details>;
}
