import { useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { newUploadKey, resumeUpload } from './upload';
import type { UploadProgress } from './upload';
import { IndexedDbDownloadStore, resumeDownload } from './download';
import { formatGrantExpiry } from './display';
import './style.css';

type FileRecord = { file_id: string; safe_display_name: string; file_state: string; sha256?: string; content_type?: string };
type Grant = { grant_id: string; url: string; expires_at: string; file_id: string };
type StorageUsage = { used_bytes: number; limit_bytes: number | null; remaining_bytes: number | null; max_upload_bytes: number };
const downloadStore = new IndexedDbDownloadStore();

function FileApp() {
  // 管理令牌只放当前组件内存，不写 localStorage、URL 或文件。
  const [token, setToken] = useState('');
  const [selected, setSelected] = useState<File | null>(null);
  const [files, setFiles] = useState<FileRecord[]>([]);
  const [fileId, setFileId] = useState('');
  const [message, setMessage] = useState('请选择文件或输入文件 ID');
  const [busy, setBusy] = useState(false);
  const [grant, setGrant] = useState<Grant | null>(null);
  const [preview, setPreview] = useState<string | null>(null);
  const [usage, setUsage] = useState<StorageUsage | null>(null);
  const [uploadKey, setUploadKey] = useState<string | null>(null);
  const [uploadStorageKey, setUploadStorageKey] = useState<string | null>(null);
  const [uploadActive, setUploadActive] = useState(false);
  const [uploadedBytes, setUploadedBytes] = useState(0);
  const [downloadActive, setDownloadActive] = useState(false);
  const [downloadFileId, setDownloadFileId] = useState<string | null>(null);
  const [downloadProgress, setDownloadProgress] = useState<{ fileId: string; received: number; total: number } | null>(null);
  const [downloadLink, setDownloadLink] = useState<{ fileId: string; name: string; url: string } | null>(null);
  const uploadController = useRef<AbortController | null>(null);
  const downloadController = useRef<AbortController | null>(null);
  const downloadObjectUrl = useRef<string | null>(null);
  // 原 File 对象与 file_id 一起保留；重试不能误把后来选择的另一个文件拼接到旧内容。
  const pendingUpload = useRef<{ fileId: string; file: File } | null>(null);
  const actionRunning = useRef(false);

  useEffect(() => () => {
    // 离开页面时中止网络读取；已经保存的分块留在浏览器，重新进入后可续传。
    downloadController.current?.abort();
    if (downloadObjectUrl.current) URL.revokeObjectURL(downloadObjectUrl.current);
  }, []);

  async function api<T>(path: string, method = 'GET', body?: unknown, extraHeaders: Record<string, string> = {}, signal?: AbortSignal): Promise<T> {
    const response = await fetch(path, { method, headers: { Authorization: `Bearer ${token}`,
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }), ...extraHeaders },
      body: body === undefined ? undefined : JSON.stringify(body), cache: 'no-store', signal });
    if (!response.ok) {
      const error = await response.json().catch(() => ({}));
      throw new Error(error.message || `请求失败（${response.status}）`);
    }
    return (response.status === 204 ? undefined : await response.json()) as T;
  }

  async function act(work: () => Promise<void>) {
    if (actionRunning.current) return;
    actionRunning.current = true;
    setBusy(true);
    try { await work(); } catch (error) { setMessage(error instanceof Error ? error.message : '操作失败'); }
    finally { actionRunning.current = false; setBusy(false); }
  }

  function selectFile(file: File | null) {
    pendingUpload.current = null;
    setUploadedBytes(0);
    setSelected(file);
    if (!file) {
      setUploadKey(null);
      setUploadStorageKey(null);
      return;
    }

    // 只把恢复标识保存在浏览器；刷新后用户重新选择同一文件即可找回服务端会话。
    const storageKey = `platform-file-server:upload:${encodeURIComponent(file.name)}:${file.size}:${file.lastModified}:${encodeURIComponent(file.type)}`;
    const savedKey = localStorage.getItem(storageKey) || newUploadKey();
    localStorage.setItem(storageKey, savedKey);
    setUploadStorageKey(storageKey);
    setUploadKey(savedKey);
  }

  async function upload() {
    const controller = new AbortController();
    uploadController.current = controller;
    setUploadActive(true);
    try {
      if (!pendingUpload.current) {
        if (!selected || !uploadKey) throw new Error('请先选择文件');
        const created = await api<{file_id: string}>('/api/v1/files', 'POST', {
          filename: selected.name, content_type: selected.type || 'application/octet-stream', size_bytes: selected.size,
        }, { 'Idempotency-Key': uploadKey }, controller.signal);
        pendingUpload.current = { fileId: created.file_id, file: selected };
      }
      const pending = pendingUpload.current;
      setFileId(pending.fileId);
      setMessage('正在核对已有内容并上传，可随时暂停');
      await resumeUpload({
        file: pending.file, signal: controller.signal,
        getProgress: () => api<UploadProgress>(`/api/v1/files/${pending.fileId}/upload?include_prefix_digest=true`, 'GET', undefined, {}, controller.signal),
        sendChunk: async (offset, chunk) => {
          const response = await fetch(`/api/v1/files/${pending.fileId}/content`, {
            method: 'PUT', headers: { Authorization: `Bearer ${token}`, 'Upload-Offset': String(offset) },
            body: chunk, signal: controller.signal,
          });
          if (!response.ok) throw new Error(`内容上传失败（${response.status}），点击继续上传即可核对并恢复`);
        },
        onProgress: setUploadedBytes,
      });
      const completed = await api<{record: FileRecord}>(`/api/v1/files/${pending.fileId}/complete`, 'POST', undefined, {}, controller.signal);
      pendingUpload.current = null;
      if (uploadStorageKey) localStorage.removeItem(uploadStorageKey);
      setUploadKey(null);
      setUploadStorageKey(null);
      setSelected(null);
      setFiles(previous => [completed.record, ...previous.filter(item => item.file_id !== completed.record.file_id)]);
      setMessage(`上传完成：${pending.fileId}`);
      setUsage(await api<StorageUsage>('/api/v1/storage/usage'));
    } catch (error) {
      if (controller.signal.aborted) {
        setMessage('上传已暂停，点击继续上传；刷新后重新选择原文件也可恢复');
      } else {
        throw error;
      }
    } finally {
      uploadController.current = null;
      setUploadActive(false);
    }
  }

  async function share(record: FileRecord, action: 'read' | 'download') {
    const issued = await api<Omit<Grant, 'file_id'>>(`/api/v1/files/${record.file_id}/grant`, 'POST', { action, ttl_seconds: 900 });
    // 链接必须来自当前文件服务的 share 路径。仅白名单预览，其他文件提供下载。
    if (!issued.url.startsWith('/share/')) throw new Error('文件服务返回无效分享地址');
    setGrant({ ...issued, file_id: record.file_id });
    if (action === 'read') setPreview(issued.url);
    setMessage(`已生成授权，有效至 ${formatGrantExpiry(issued.expires_at)}`);
  }

  async function download(record: FileRecord) {
    const controller = new AbortController();
    downloadController.current = controller;
    setDownloadActive(true);
    setDownloadFileId(record.file_id);
    try {
      // 每次恢复都重新签发短期下载权限；临时 URL 只在当前请求内存中使用。
      const issued = await api<Omit<Grant, 'file_id'>>(
        '/api/v1/files/' + record.file_id + '/grant', 'POST', { action: 'download', ttl_seconds: 900 },
        {}, controller.signal,
      );
      if (!issued.url.startsWith('/share/')) throw new Error('文件服务返回无效下载地址');
      // 刷新后先显示已保存字节数；正式续传仍由下载模块重新核对 ETag 和服务器偏移。
      const saved = await downloadStore.load(record.file_id);
      if (saved) setDownloadProgress({
        fileId: record.file_id, received: saved.receivedBytes, total: saved.totalBytes,
      });
      setMessage('正在下载，可暂停后继续；中断内容暂存于此浏览器');
      const content = await resumeDownload({
        fileId: record.file_id,
        url: issued.url,
        signal: controller.signal,
        store: downloadStore,
        onProgress: (received, total) => setDownloadProgress({
          fileId: record.file_id, received, total,
        }),
      });
      // 生成用户点击保存的本地链接，不依赖浏览器直接下载器是否支持断点续传。
      if (downloadObjectUrl.current) URL.revokeObjectURL(downloadObjectUrl.current);
      const url = URL.createObjectURL(content);
      downloadObjectUrl.current = url;
      setDownloadLink({ fileId: record.file_id, name: record.safe_display_name, url });
      setMessage('下载完成；点击“保存到电脑”写入文件');
    } catch (error) {
      if (controller.signal.aborted) {
        setMessage('下载已暂停；点击“断点下载”可继续，已收内容仍保留');
      } else {
        throw error;
      }
    } finally {
      downloadController.current = null;
      setDownloadActive(false);
      setDownloadFileId(null);
    }
  }

  return <main className="page">
    <header><span className="badge">独立服务</span><h1>文件与交付物</h1><p>上传、限时分享、在线查看和权限撤销。</p></header>
    <section className="card"><label>管理令牌<input type="password" value={token} autoComplete="off" onChange={e => { setToken(e.target.value); setUsage(null); }} /></label>
      <button disabled={busy || !token} onClick={() => void act(async () => {
        setUsage(await api<StorageUsage>('/api/v1/storage/usage'));
        setMessage('存储用量已更新');
      })}>刷新存储用量</button>
      {usage && <p>已用 {usage.used_bytes.toLocaleString()} 字节 · 总配额 {usage.limit_bytes === null ? '未启用' : `${usage.limit_bytes.toLocaleString()} 字节`} · 单文件上限 {usage.max_upload_bytes.toLocaleString()} 字节
        {usage.remaining_bytes !== null && ` · 剩余 ${usage.remaining_bytes.toLocaleString()} 字节`}
        <br /><small>统计服务管理的文件和未完成上传；不包含数据库、日志和隔离对象的磁盘占用。</small></p>}
      <label>上传文件<input type="file" disabled={busy} onChange={e => selectFile(e.target.files?.[0] || null)} /></label>
      <button disabled={busy || !token || (!selected && !pendingUpload.current)} onClick={() => void act(upload)}>{pendingUpload.current ? '继续上传 / 重试完成' : '上传文件 / 恢复上传'}</button>
      {uploadActive && <button onClick={() => uploadController.current?.abort()}>暂停上传</button>}
      {selected && <p>已确认 {uploadedBytes.toLocaleString()} / {selected.size.toLocaleString()} 字节</p>}
      {pendingUpload.current && <p>待完成：{pendingUpload.current.file.name} · {pendingUpload.current.fileId}。刷新后重新选择原文件并点击恢复上传。</p>}
      {selected && uploadStorageKey && <button disabled={busy} onClick={() => {
        // 新建只更换浏览器恢复标识，原未完成会话由服务端到期清理。
        const freshKey = newUploadKey();
        localStorage.setItem(uploadStorageKey, freshKey);
        setUploadKey(freshKey);
        pendingUpload.current = null;
        setUploadedBytes(0);
        setMessage('已准备新上传，旧会话不会被拼接');
      }}>放弃续传并新建上传</button>}
      <p>网络中断后点击继续上传；关闭或刷新页面后，重新选择原文件即可恢复。未完成会话保留一小时，超时后请新建上传。</p>
      <label>查询文件 ID<input value={fileId} onChange={e => setFileId(e.target.value)} /></label>
      <button disabled={busy || !token || !fileId} onClick={() => void act(async () => {
        const record = await api<FileRecord>(`/api/v1/files/${encodeURIComponent(fileId)}`);
        setFiles(previous => [record, ...previous.filter(item => item.file_id !== record.file_id)]);
      })}>查询</button>
    </section>
    <p role="status">{message}</p>
    {files.map(record => <section className="card" key={record.file_id}>
      <h2>{record.safe_display_name}</h2><p>{record.file_id} · {record.file_state}</p><code>{record.sha256}</code>
      <div className="actions">
        <button disabled={busy || record.file_state !== 'available'} onClick={() => void act(() => share(record, 'read'))}>在线查看</button>
        <button disabled={busy || record.file_state !== 'available'} onClick={() => void act(() => share(record, 'download'))}>生成下载链接</button>
        <button disabled={busy || !token || record.file_state !== 'available'} onClick={() => void act(() => download(record))}>断点下载</button>
        <button className="danger" disabled={busy} onClick={() => {
          if (window.confirm(`删除 ${record.safe_display_name}？现有授权会撤销，仍有业务引用时会拒绝。`)) void act(async () => {
            await api(`/api/v1/files/${record.file_id}`, 'DELETE');
            // 删除成功后顺便清除浏览器里的未完成下载副本；本地清理失败不能误报服务端删除失败。
            try { await downloadStore.clear(record.file_id); } catch { /* 服务端状态已经提交 */ }
            if (downloadLink?.fileId === record.file_id) {
              if (downloadObjectUrl.current) URL.revokeObjectURL(downloadObjectUrl.current);
              downloadObjectUrl.current = null;
              setDownloadLink(null);
            }
            if (downloadProgress?.fileId === record.file_id) setDownloadProgress(null);
            // 服务确认受理后移除旧卡片，物理对象仍由后台清理任务删除。
            setFiles(previous => previous.filter(item => item.file_id !== record.file_id));
            // 删除文件后清掉该文件的分享卡片和 iframe，避免继续展示已失效的授权链接。
            if (grant?.file_id === record.file_id) {
              setGrant(null);
              setPreview(null);
            }
            setMessage('删除已受理，物理清理由服务处理');
            try {
              setUsage(await api<StorageUsage>('/api/v1/storage/usage'));
            } catch {
              // 删除已经成功；用量接口短暂失败不能把它伪报成删除失败。
              setUsage(null);
              setMessage('删除已受理；用量暂时未能刷新，请稍后手动刷新');
            }
          });
        }}>删除</button>
      </div>
      {downloadProgress?.fileId === record.file_id && <p>下载进度：{downloadProgress.received.toLocaleString()} / {downloadProgress.total.toLocaleString()} 字节</p>}
      {downloadActive && downloadFileId === record.file_id && <button onClick={() => downloadController.current?.abort()}>暂停下载</button>}
      {downloadLink?.fileId === record.file_id && <p><a href={downloadLink.url} download={downloadLink.name}>保存到电脑</a></p>}
    </section>)}
    {grant && <section className="card"><a href={grant.url} target="_blank" rel="noreferrer">打开授权链接</a>
      <p className="muted">链接持有者可在有效期内执行该动作，请按文件敏感程度分享。</p>
      <button disabled={busy} onClick={() => void act(async () => {
        // 直接使用签发时保存的 file_id，文件名或 token 都不参与归属判断。
        await api(`/api/v1/files/${grant.file_id}/revoke`, 'POST', { grant_id: grant.grant_id });
        setGrant(null); setPreview(null); setMessage('授权已撤销');
      })}>撤销当前授权</button></section>}
    {preview && <iframe title="授权文件预览" src={preview} sandbox="allow-same-origin" referrerPolicy="no-referrer" />}
  </main>;
}

createRoot(document.getElementById('root')!).render(<FileApp />);
