import { sha256 } from '@noble/hashes/sha256';
import { bytesToHex } from '@noble/hashes/utils';

const DOWNLOAD_CHUNK_BYTES = 1024 * 1024;
const DATABASE_NAME = 'platform-file-server-downloads';
const DATABASE_VERSION = 1;
const SESSION_STORE = 'sessions';
const CHUNK_STORE = 'chunks';

export type DownloadSession = {
  fileId: string;
  etag: string;
  totalBytes: number;
  receivedBytes: number;
  chunkCount: number;
};

type DownloadChunkRow = { fileId: string; index: number; blob: Blob };

class DownloadDigestMismatch extends Error {}

/** 测试可注入内存实现；生产实现把断点和分块保存在浏览器 IndexedDB。 */
export interface DownloadStore {
  load(fileId: string): Promise<DownloadSession | undefined>;
  start(fileId: string, etag: string, totalBytes: number): Promise<void>;
  append(fileId: string, chunk: Blob): Promise<void>;
  loadChunks(fileId: string): Promise<Blob[]>;
  clear(fileId: string): Promise<void>;
}

function requestResult<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error || new Error('读取浏览器下载记录失败'));
  });
}

function transactionDone(transaction: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    transaction.oncomplete = () => resolve();
    transaction.onerror = () => reject(transaction.error || new Error('保存浏览器下载记录失败'));
    transaction.onabort = () => reject(transaction.error || new Error('浏览器下载记录事务已取消'));
  });
}

/** 分块持久化，使刷新或网络中断后可按已保存字节数继续，不保存授权链接或管理令牌。 */
export class IndexedDbDownloadStore implements DownloadStore {
  private database?: Promise<IDBDatabase>;

  /** 页面离开时关闭连接，避免旧连接妨碍新页面打开或升级本地下载记录。 */
  async close(): Promise<void> {
    const database = this.database;
    this.database = undefined;
    if (database) (await database).close();
  }

  private open(): Promise<IDBDatabase> {
    if (this.database) return this.database;
    if (typeof indexedDB === 'undefined') {
      return Promise.reject(new Error('当前浏览器不支持本地下载恢复'));
    }
    const opening = new Promise<IDBDatabase>((resolve, reject) => {
      const request = indexedDB.open(DATABASE_NAME, DATABASE_VERSION);
      request.onupgradeneeded = () => {
        const database = request.result;
        if (!database.objectStoreNames.contains(SESSION_STORE)) {
          database.createObjectStore(SESSION_STORE, { keyPath: 'fileId' });
        }
        if (!database.objectStoreNames.contains(CHUNK_STORE)) {
          database.createObjectStore(CHUNK_STORE, { keyPath: ['fileId', 'index'] });
        }
      };
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error || new Error('无法打开浏览器下载记录'));
    });
    const ready = opening.catch(error => {
      this.database = undefined;
      throw error;
    });
    this.database = ready;
    return ready;
  }

  async load(fileId: string): Promise<DownloadSession | undefined> {
    const database = await this.open();
    const transaction = database.transaction(SESSION_STORE, 'readonly');
    const done = transactionDone(transaction);
    const value = await requestResult<DownloadSession | undefined>(
      transaction.objectStore(SESSION_STORE).get(fileId),
    );
    await done;
    return value;
  }

  async start(fileId: string, etag: string, totalBytes: number): Promise<void> {
    const database = await this.open();
    const transaction = database.transaction([SESSION_STORE, CHUNK_STORE], 'readwrite');
    const done = transactionDone(transaction);
    transaction.objectStore(SESSION_STORE).put({
      fileId, etag, totalBytes, receivedBytes: 0, chunkCount: 0,
    } satisfies DownloadSession);
    transaction.objectStore(CHUNK_STORE).delete(
      IDBKeyRange.bound([fileId, 0], [fileId, Number.MAX_SAFE_INTEGER]),
    );
    await done;
  }

  async append(fileId: string, chunk: Blob): Promise<void> {
    const database = await this.open();
    const transaction = database.transaction([SESSION_STORE, CHUNK_STORE], 'readwrite');
    const done = transactionDone(transaction);
    const sessions = transaction.objectStore(SESSION_STORE);
    const request = sessions.get(fileId);
    request.onsuccess = () => {
      const session = request.result as DownloadSession | undefined;
      if (!session) {
        transaction.abort();
        return;
      }
      transaction.objectStore(CHUNK_STORE).put({
        fileId, index: session.chunkCount, blob: chunk,
      } satisfies DownloadChunkRow);
      sessions.put({
        ...session,
        receivedBytes: session.receivedBytes + chunk.size,
        chunkCount: session.chunkCount + 1,
      } satisfies DownloadSession);
    };
    await done;
  }

  async loadChunks(fileId: string): Promise<Blob[]> {
    const database = await this.open();
    const transaction = database.transaction(CHUNK_STORE, 'readonly');
    const done = transactionDone(transaction);
    const rows = await requestResult<DownloadChunkRow[]>(
      transaction.objectStore(CHUNK_STORE).getAll(
        IDBKeyRange.bound([fileId, 0], [fileId, Number.MAX_SAFE_INTEGER]),
      ),
    );
    await done;
    return rows.sort((left, right) => left.index - right.index).map(row => row.blob);
  }

  async clear(fileId: string): Promise<void> {
    const database = await this.open();
    const transaction = database.transaction([SESSION_STORE, CHUNK_STORE], 'readwrite');
    const done = transactionDone(transaction);
    transaction.objectStore(SESSION_STORE).delete(fileId);
    transaction.objectStore(CHUNK_STORE).delete(
      IDBKeyRange.bound([fileId, 0], [fileId, Number.MAX_SAFE_INTEGER]),
    );
    await done;
  }
}

type DownloadOptions = {
  fileId: string;
  url: string;
  signal: AbortSignal;
  store: DownloadStore;
  fetcher?: typeof fetch;
  onProgress: (receivedBytes: number, totalBytes: number) => void;
};

function cancelled(signal: AbortSignal) {
  if (signal.aborted) throw new DOMException('下载已暂停', 'AbortError');
}

function parseTotalBytes(value: string | null): number | undefined {
  if (!value || !/^[0-9]+$/.test(value)) return undefined;
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) ? parsed : undefined;
}

function parseContentRange(value: string | null): { start: number; end: number; total: number } | undefined {
  const match = value?.match(/^bytes ([0-9]+)-([0-9]+)\/([0-9]+)$/);
  if (!match) return undefined;
  const [, startText, endText, totalText] = match;
  const start = Number(startText);
  const end = Number(endText);
  const total = Number(totalText);
  if (![start, end, total].every(Number.isSafeInteger) || start > end || end >= total) return undefined;
  return { start, end, total };
}

function strongSha256Etag(value: string | null): string {
  if (!value || !/^"sha256:[a-f0-9]{64}"$/.test(value)) {
    throw new Error('下载响应缺少有效的强 ETag，不能安全续传');
  }
  return value;
}

async function collectCompleted(store: DownloadStore, session: DownloadSession): Promise<Blob> {
  if (session.receivedBytes !== session.totalBytes) {
    throw new Error('下载尚未完整：' + session.receivedBytes + ' / ' + session.totalBytes + ' 字节');
  }
  const chunks = await store.loadChunks(session.fileId);
  const hash = sha256.create();
  for (const chunk of chunks) hash.update(new Uint8Array(await chunk.arrayBuffer()));
  const expected = session.etag.slice(8, -1);
  if (bytesToHex(hash.digest()) !== expected) {
    throw new DownloadDigestMismatch('下载内容摘要与服务端 ETag 不一致，已清除损坏断点');
  }
  return new Blob(chunks, { type: 'application/octet-stream' });
}

/** 使用强 ETag 核对断点；服务器返回 200 时丢弃旧分块，避免把不同版本文件拼接。 */
export async function resumeDownload(options: DownloadOptions): Promise<Blob> {
  const { fileId, url, signal, store, onProgress } = options;
  const fetcher = options.fetcher || fetch;
  cancelled(signal);
  let session = await store.load(fileId);

  // 已完整落盘但上次页面在生成保存链接前关闭时，先校验并直接恢复结果。
  if (session && session.receivedBytes === session.totalBytes) {
    try {
      const completed = await collectCompleted(store, session);
      await store.clear(fileId);
      return completed;
    } catch (error) {
      // 只有实际摘要不符才删除断点；IndexedDB 暂时不可读时要保留数据并报告错误。
      if (!(error instanceof DownloadDigestMismatch)) throw error;
      await store.clear(fileId);
      session = undefined;
    }
  }

  cancelled(signal);
  const headers = new Headers();
  if (session && session.receivedBytes > 0) {
    headers.set('Range', 'bytes=' + session.receivedBytes + '-');
    headers.set('If-Range', session.etag);
  }
  const response = await fetcher(url, { method: 'GET', headers, signal, cache: 'no-store' });
  cancelled(signal);
  if (!response.ok && response.status !== 206) {
    throw new Error('下载请求失败（HTTP ' + response.status + '）');
  }

  const etag = strongSha256Etag(response.headers.get('ETag'));
  let totalBytes: number;
  if (response.status === 206) {
    const range = parseContentRange(response.headers.get('Content-Range'));
    if (!session || !range || range.start !== session.receivedBytes || etag !== session.etag) {
      throw new Error('服务器返回的续传位置或 ETag 与本地断点不一致');
    }
    totalBytes = range.total;
    if (totalBytes !== session.totalBytes) {
      throw new Error('续传文件总长度与本地记录不一致');
    }
  } else {
    totalBytes = parseTotalBytes(response.headers.get('Content-Length')) ?? -1;
    if (totalBytes < 0) throw new Error('下载响应缺少有效文件长度');
    // If-Range 不匹配时服务端返回 200 全文；旧前缀必须整体清空后再接收。
    await store.start(fileId, etag, totalBytes);
    session = await store.load(fileId);
  }
  if (!session) throw new Error('无法建立下载断点记录');
  if (!response.body) throw new Error('下载响应没有可读取的内容');

  const reader = response.body.getReader();
  let pending: Uint8Array[] = [];
  let pendingBytes = 0;
  const flush = async () => {
    if (!pendingBytes) return;
    const joined = new Uint8Array(pendingBytes);
    let offset = 0;
    for (const part of pending) {
      joined.set(part, offset);
      offset += part.byteLength;
    }
    await store.append(fileId, new Blob([joined]));
    session = await store.load(fileId);
    if (!session) throw new Error('下载断点记录丢失');
    onProgress(session.receivedBytes, totalBytes);
    pending = [];
    pendingBytes = 0;
  };

  try {
    while (true) {
      cancelled(signal);
      const { done, value } = await reader.read();
      if (done) break;
      let start = 0;
      while (start < value.byteLength) {
        const capacity = DOWNLOAD_CHUNK_BYTES - pendingBytes;
        const end = Math.min(start + capacity, value.byteLength);
        const part = value.slice(start, end);
        pending.push(part);
        pendingBytes += part.byteLength;
        start = end;
        if (pendingBytes === DOWNLOAD_CHUNK_BYTES) await flush();
      }
    }
    await flush();
  } catch (error) {
    // 连接断开前已经收到的尾块也先持久化；恢复偏移只依据真正保存成功的字节数。
    await flush();
    throw error;
  } finally {
    reader.releaseLock();
  }

  session = await store.load(fileId);
  if (!session) throw new Error('下载断点记录丢失');
  onProgress(session.receivedBytes, totalBytes);
  let completed: Blob;
  try {
    completed = await collectCompleted(store, session);
  } catch (error) {
    if (error instanceof DownloadDigestMismatch) await store.clear(fileId);
    throw error;
  }
  await store.clear(fileId);
  return completed;
}
