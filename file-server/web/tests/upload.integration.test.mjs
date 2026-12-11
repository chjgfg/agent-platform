import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createConnection, createServer } from 'node:net';
import { mkdir } from 'node:fs/promises';
import { resolve } from 'node:path';
import { newUploadKey, resumeUpload } from '../src/upload.ts';

// 使用独立服务和数据目录，不停止 8090，也不读取真实管理令牌。
const project = resolve(import.meta.dirname, '../../..');
const executable = process.env.FILE_SERVER_TEST_BINARY || resolve(project, 'target/verify-download-recovery/debug/platform-file-server.exe');
const token = 'integration-only-file-token';
const headers = { Authorization: 'Bearer ' + token };

async function freePort() {
  const server = createServer();
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const port = server.address().port;
  await new Promise(done => server.close(done));
  return port;
}

async function startService(data, port) {
  const child = spawn(executable, [], { cwd: project, windowsHide: true, env: { ...process.env,
    FILE_SERVER_BIND: '127.0.0.1:' + port, FILE_SERVER_DATABASE: resolve(data, 'files.sqlite'),
    FILE_SERVER_OBJECTS: resolve(data, 'objects'), FILE_SERVER_WEB_ROOT: resolve(project, 'file-server/web/dist'),
    FILE_SERVER_ADMIN_TOKEN: token, FILE_SERVER_MAX_UPLOAD_BYTES: '10485760', FILE_SERVER_MAX_STORAGE_BYTES: '',
  } });
  let diagnostic = '';
  let spawnError;
  child.stdout.on('data', chunk => { diagnostic += chunk.toString(); });
  child.stderr.on('data', chunk => { diagnostic += chunk.toString(); });
  child.on('error', error => { spawnError = error; });
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (spawnError || child.exitCode !== null) throw new Error('服务启动失败：' + (spawnError || diagnostic));
    try {
      if ((await fetch('http://127.0.0.1:' + port + '/health')).ok) return child;
    } catch {}
    await new Promise(done => setTimeout(done, 50));
  }
  child.kill();
  throw new Error('服务未在期限内启动：' + diagnostic);
}

async function stopService(child) {
  if (child.exitCode !== null || child.signalCode !== null) return;
  const exited = once(child, 'exit');
  child.kill();
  await exited;
}

test('真实连接中断后重启服务，网页上传逻辑恢复原文件并正确下载', { timeout: 30000 }, async () => {
  const data = resolve(project, 'target/file-server-e2e', newUploadKey());
  await mkdir(data, { recursive: true });
  const port = await freePort();
  const base = 'http://127.0.0.1:' + port;
  let child = await startService(data, port);
  const content = Buffer.alloc(2 * 1024 * 1024 + 31, 79);
  const key = newUploadKey();
  const create = () => fetch(base + '/api/v1/files', { method: 'POST', headers: { ...headers, 'Content-Type': 'application/json', 'Idempotency-Key': key },
    body: JSON.stringify({ filename: '断点恢复.txt', content_type: 'text/plain', size_bytes: content.length }) });
  try {
    assert.equal((await fetch(base)).status, 200);
    const first = await (await create()).json();
    // 声明完整长度，只写入 13 字节后断开 TCP；服务端须保留已收到的前缀。
    const socket = createConnection({ host: '127.0.0.1', port });
    await once(socket, 'connect');
    socket.write('PUT /api/v1/files/' + first.file_id + '/content HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer ' + token + '\r\nUpload-Offset: 0\r\nContent-Length: ' + content.length + '\r\n\r\n');
    socket.write(content.subarray(0, 13));
    await new Promise(done => setTimeout(done, 100));
    const closed = once(socket, 'close');
    socket.destroy();
    await closed;
    const readProgress = async () => {
      const response = await fetch(base + '/api/v1/files/' + first.file_id + '/upload?include_prefix_digest=true', { headers });
      assert.equal(response.status, 200);
      return response.json();
    };
    assert.equal((await readProgress()).offset_bytes, 13);
    await stopService(child);
    child = await startService(data, port);
    const replay = await (await create()).json();
    assert.equal(replay.file_id, first.file_id);
    assert.equal(replay.upload_session_id, first.upload_session_id);
    assert.equal((await readProgress()).offset_bytes, 13);
    const offsets = [];
    await resumeUpload({ file: new Blob([content]), signal: new AbortController().signal, getProgress: readProgress, onProgress: () => {},
      sendChunk: async (offset, chunk) => {
        offsets.push(offset);
        const response = await fetch(base + '/api/v1/files/' + first.file_id + '/content', { method: 'PUT', headers: { ...headers, 'Upload-Offset': String(offset) }, body: chunk });
        assert.equal(response.status, 204);
      },
    });
    assert.equal(offsets[0], 13);
    const completed = await (await fetch(base + '/api/v1/files/' + first.file_id + '/complete', { method: 'POST', headers })).json();
    assert.equal(completed.sha256, 'sha256:' + createHash('sha256').update(content).digest('hex'));
    const grant = await (await fetch(base + '/api/v1/files/' + first.file_id + '/grant', { method: 'POST', headers: { ...headers, 'Content-Type': 'application/json' }, body: JSON.stringify({ action: 'read', ttl_seconds: 900 }) })).json();
    await stopService(child);
    child = await startService(data, port);
    const download = await fetch(base + grant.url);
    assert.equal(download.status, 200);
    assert.match(download.headers.get('content-disposition'), /^inline/);
    assert.deepEqual(Buffer.from(await download.arrayBuffer()), content);
    const partial = await fetch(base + grant.url, { headers: { Range: 'bytes=13-27' } });
    assert.equal(partial.status, 206);
    assert.deepEqual(Buffer.from(await partial.arrayBuffer()), content.subarray(13, 28));

    // 下载途中主动断开；只保留客户端实际收到的前缀，并用原 ETag 请求后缀。
    const interrupted = await fetch(base + grant.url);
    const etag = interrupted.headers.get('etag');
    assert.ok(etag);
    const reader = interrupted.body.getReader();
    const firstChunk = await reader.read();
    assert.equal(firstChunk.done, false);
    const savedPrefix = Buffer.from(firstChunk.value);
    assert.ok(savedPrefix.length > 0 && savedPrefix.length < content.length);
    await reader.cancel();
    const resumed = await fetch(base + grant.url, { headers: { Range: 'bytes=' + savedPrefix.length + '-', 'If-Range': etag } });
    assert.equal(resumed.status, 206);
    assert.equal(resumed.headers.get('content-range'), 'bytes ' + savedPrefix.length + '-' + (content.length - 1) + '/' + content.length);
    assert.deepEqual(Buffer.concat([savedPrefix, Buffer.from(await resumed.arrayBuffer())]), content);

    // 不匹配的标识、弱标识和没有可核验修改时间的日期，都必须改发全文。
    for (const validator of ['"old-file"', 'W/' + etag, 'Fri, 11 Dec 2026 00:00:00 GMT']) {
      const restarted = await fetch(base + grant.url, { headers: { Range: 'bytes=13-', 'If-Range': validator } });
      assert.equal(restarted.status, 200, 'invalid If-Range must restart the whole download');
      assert.equal(restarted.headers.get('content-range'), null);
      assert.deepEqual(Buffer.from(await restarted.arrayBuffer()), content);
    }
    const revoke = await fetch(base + '/api/v1/files/' + first.file_id + '/revoke', { method: 'POST', headers: { ...headers, 'Content-Type': 'application/json' }, body: JSON.stringify({ grant_id: grant.grant_id }) });
    assert.equal(revoke.status, 204);
    const denied = await fetch(base + grant.url, { headers: { Range: 'bytes=13-', 'If-Range': etag } });
    assert.equal(denied.status, 403, 'resume must recheck access after revocation');
    console.log('Upload resumed at 13 after restart; interrupted download resumed with matching ETag; mismatched validators restarted download; revoked grant rejected resume');
  } finally {
    await stopService(child);
  }
});
