import 'fake-indexeddb/auto';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { sha256 } from '@noble/hashes/sha256';
import { bytesToHex } from '@noble/hashes/utils';
import { IndexedDbDownloadStore, resumeDownload } from '../src/download.ts';

const asBytes = value => new Uint8Array(Buffer.from(value));
const etagFor = bytes => '"sha256:' + bytesToHex(sha256(bytes)) + '"';

class MemoryDownloadStore {
  sessions = new Map();
  chunks = new Map();

  async load(fileId) {
    const session = this.sessions.get(fileId);
    return session ? { ...session } : undefined;
  }

  async start(fileId, etag, totalBytes) {
    this.sessions.set(fileId, { fileId, etag, totalBytes, receivedBytes: 0, chunkCount: 0 });
    this.chunks.set(fileId, []);
  }

  async append(fileId, chunk) {
    const session = this.sessions.get(fileId);
    assert.ok(session, '分块写入前必须先登记下载摘要');
    this.chunks.get(fileId).push(chunk);
    session.receivedBytes += chunk.size;
    session.chunkCount += 1;
  }

  async loadChunks(fileId) {
    return [...(this.chunks.get(fileId) || [])];
  }

  async clear(fileId) {
    this.sessions.delete(fileId);
    this.chunks.delete(fileId);
  }
}

test('IndexedDB 断点在新页面实例中保留，并从已保存位置继续下载', async () => {
  const content = asBytes('persisted download after page refresh');
  const prefixLength = 12;
  const etag = etagFor(content);
  const fileId = 'file_idb_reopen_' + crypto.randomUUID();

  // 第一页只保存已收到的前缀；新 Store 实例模拟刷新后重新打开页面。
  const firstPage = new IndexedDbDownloadStore();
  await firstPage.start(fileId, etag, content.length);
  await firstPage.append(fileId, new Blob([content.slice(0, prefixLength)]));
  await firstPage.close();

  const refreshedPage = new IndexedDbDownloadStore();
  assert.deepEqual(await refreshedPage.load(fileId), {
    fileId, etag, totalBytes: content.length, receivedBytes: prefixLength, chunkCount: 1,
  });
  assert.deepEqual(
    new Uint8Array(await new Blob(await refreshedPage.loadChunks(fileId)).arrayBuffer()),
    content.slice(0, prefixLength),
  );

  let receivedRange;
  const result = await resumeDownload({
    fileId, url: '/share/new-temporary-grant',
    signal: new AbortController().signal, store: refreshedPage,
    fetcher: async (_url, init) => {
      const headers = new Headers(init.headers);
      receivedRange = headers.get('Range');
      assert.equal(headers.get('If-Range'), etag);
      return new Response(content.slice(prefixLength), {
        status: 206,
        headers: {
          ETag: etag,
          'Content-Range': 'bytes ' + prefixLength + '-' + (content.length - 1) + '/' + content.length,
          'Content-Length': String(content.length - prefixLength),
        },
      });
    },
    onProgress() {},
  });

  assert.equal(receivedRange, 'bytes=' + prefixLength + '-');
  assert.deepEqual(new Uint8Array(await result.arrayBuffer()), content);
  const verificationPage = new IndexedDbDownloadStore();
  assert.equal(await verificationPage.load(fileId), undefined);
  await verificationPage.close();
  await refreshedPage.close();
});

test('IndexedDB 并发追加不会丢失文件分块或累计长度', async () => {
  const fileId = 'file_idb_parallel_' + crypto.randomUUID();
  const store = new IndexedDbDownloadStore();
  await store.start(fileId, etagFor(asBytes('abc')), 3);

  // 两个接收回调可能同时完成；事务必须让每块各占一个序号并累计一次。
  await Promise.all([
    store.append(fileId, new Blob([asBytes('a')])),
    store.append(fileId, new Blob([asBytes('bc')])),
  ]);

  const session = await store.load(fileId);
  const chunks = await store.loadChunks(fileId);
  assert.equal(session?.receivedBytes, 3);
  assert.equal(session?.chunkCount, 2);
  assert.deepEqual(chunks.map(chunk => chunk.size).sort(), [1, 2]);
  assert.equal(new Blob(chunks).size, 3);

  await store.clear(fileId);
  assert.equal(await store.load(fileId), undefined);
  await store.close();
});

test('连接中断后按已持久化断点续传并核对完整 SHA-256', async () => {
  const content = asBytes('download recovery payload');
  const etag = etagFor(content);
  const store = new MemoryDownloadStore();
  const requests = [];
  let firstRequest = true;
  const fetcher = async (_url, init) => {
    const headers = new Headers(init.headers);
    requests.push({ range: headers.get('Range'), ifRange: headers.get('If-Range') });
    if (firstRequest) {
      firstRequest = false;
      let deliveredPrefix = false;
      const interrupted = new ReadableStream({
        pull(controller) {
          if (!deliveredPrefix) {
            deliveredPrefix = true;
            controller.enqueue(content.slice(0, 7));
          } else {
            controller.error(new Error('connection dropped'));
          }
        },
      });
      return new Response(interrupted, {
        status: 200,
        headers: { ETag: etag, 'Content-Length': String(content.length) },
      });
    }
    const offset = Number(headers.get('Range')?.match(/^bytes=(\d+)-$/)?.[1]);
    return new Response(content.slice(offset), {
      status: 206,
      headers: {
        ETag: etag,
        'Content-Range': 'bytes ' + offset + '-' + (content.length - 1) + '/' + content.length,
        'Content-Length': String(content.length - offset),
      },
    });
  };

  const options = {
    fileId: 'file_resume', url: '/share/temporary/download',
    signal: new AbortController().signal, store, fetcher, onProgress() {},
  };
  await assert.rejects(resumeDownload(options), /connection dropped/);
  assert.equal((await store.load('file_resume')).receivedBytes, 7);

  const result = await resumeDownload(options);
  assert.deepEqual(new Uint8Array(await result.arrayBuffer()), content);
  assert.deepEqual(requests, [
    { range: null, ifRange: null },
    { range: 'bytes=7-', ifRange: etag },
  ]);
  assert.equal(await store.load('file_resume'), undefined);
});

test('If-Range 不匹配时用服务器全文替换旧断点，不混接两个版本', async () => {
  const oldBytes = asBytes('old');
  const currentBytes = asBytes('new server content');
  const store = new MemoryDownloadStore();
  await store.start('file_changed', etagFor(oldBytes), 10);
  await store.append('file_changed', new Blob([oldBytes]));
  let sentRange;
  const result = await resumeDownload({
    fileId: 'file_changed', url: '/share/new-grant',
    signal: new AbortController().signal, store,
    fetcher: async (_url, init) => {
      sentRange = new Headers(init.headers).get('Range');
      return new Response(currentBytes, {
        status: 200,
        headers: { ETag: etagFor(currentBytes), 'Content-Length': String(currentBytes.length) },
      });
    },
    onProgress() {},
  });

  assert.equal(sentRange, 'bytes=3-');
  assert.deepEqual(new Uint8Array(await result.arrayBuffer()), currentBytes);
  assert.equal(await store.load('file_changed'), undefined);
});

test('续传偏移与服务端 Content-Range 不匹配时拒绝追加', async () => {
  const content = asBytes('original content');
  const store = new MemoryDownloadStore();
  await store.start('file_bad_range', etagFor(content), content.length);
  await store.append('file_bad_range', new Blob([content.slice(0, 4)]));

  await assert.rejects(resumeDownload({
    fileId: 'file_bad_range', url: '/share/grant',
    signal: new AbortController().signal, store,
    fetcher: async () => new Response(content.slice(5), {
      status: 206,
      headers: {
        ETag: etagFor(content),
        'Content-Range': 'bytes 5-' + (content.length - 1) + '/' + content.length,
      },
    }),
    onProgress() {},
  }), /续传位置或 ETag/);
  assert.equal((await store.load('file_bad_range')).receivedBytes, 4);
});

test('完整断点摘要不符时丢弃损坏副本并从服务器全文恢复', async () => {
  const content = asBytes('verified server content');
  const store = new MemoryDownloadStore();
  await store.start('file_corrupt_cache', etagFor(content), content.length);
  await store.append('file_corrupt_cache', new Blob([asBytes('corrupted local bytes!!')]));
  let range;

  const result = await resumeDownload({
    fileId: 'file_corrupt_cache', url: '/share/fresh-grant',
    signal: new AbortController().signal, store,
    fetcher: async (_url, init) => {
      range = new Headers(init.headers).get('Range');
      return new Response(content, {
        status: 200,
        headers: { ETag: etagFor(content), 'Content-Length': String(content.length) },
      });
    },
    onProgress() {},
  });

  assert.equal(range, null);
  assert.deepEqual(new Uint8Array(await result.arrayBuffer()), content);
  assert.equal(await store.load('file_corrupt_cache'), undefined);
});

test('本地断点存储读取失败时保留原会话且不发起新请求', async () => {
  const content = asBytes('already persisted bytes');
  const store = new MemoryDownloadStore();
  await store.start('file_storage_error', etagFor(content), content.length);
  await store.append('file_storage_error', new Blob([content]));
  store.loadChunks = async () => { throw new Error('storage temporarily unavailable'); };
  let requests = 0;

  await assert.rejects(resumeDownload({
    fileId: 'file_storage_error', url: '/share/grant',
    signal: new AbortController().signal, store,
    fetcher: async () => { requests += 1; throw new Error('should not fetch'); },
    onProgress() {},
  }), /storage temporarily unavailable/);
  assert.equal(requests, 0);
  assert.equal((await store.load('file_storage_error')).receivedBytes, content.length);
});
