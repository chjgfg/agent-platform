import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { hashFilePrefix, newUploadKey, resumeUpload, UPLOAD_CHUNK_BYTES } from '../src/upload.ts';

const digest = bytes => createHash('sha256').update(bytes).digest('hex');

// 模拟服务端已经写入一部分后连接断开；恢复必须以服务端内容为准。
test('响应丢失后从真实偏移继续，既不重传前缀也不丢字节', async () => {
  const content = Buffer.alloc(UPLOAD_CHUNK_BYTES * 2 + 7, 61);
  let received = Buffer.alloc(0);
  let loseResponse = true;
  const offsets = [];
  const options = {
    file: new Blob([content]), signal: new AbortController().signal,
    getProgress: async () => ({ status: 'open', offset_bytes: received.length, expected_size_bytes: content.length, prefix_sha256: digest(received) }),
    sendChunk: async (offset, chunk) => {
      offsets.push(offset);
      assert.equal(offset, received.length);
      assert.ok(chunk.size <= UPLOAD_CHUNK_BYTES);
      const bytes = Buffer.from(await chunk.arrayBuffer());
      if (loseResponse) {
        loseResponse = false;
        received = Buffer.concat([received, bytes.subarray(0, 13)]);
        throw new Error('connection lost');
      }
      received = Buffer.concat([received, bytes]);
    },
    onProgress: () => {},
  };
  await assert.rejects(resumeUpload(options), /connection lost/);
  await resumeUpload(options);
  assert.equal(offsets[1], 13);
  assert.deepEqual(received, content);
});

test('同名同大小但内容变化时，在追加前拒绝', async () => {
  let sends = 0;
  await assert.rejects(resumeUpload({
    file: new Blob(['changed']), signal: new AbortController().signal,
    getProgress: async () => ({ status: 'open', offset_bytes: 3, expected_size_bytes: 7, prefix_sha256: digest('ori') }),
    sendChunk: async () => { sends += 1; }, onProgress: () => {},
  }), /内容不同/);
  assert.equal(sends, 0);
});

test('暂停后保留已确认内容，恢复使用新的请求而不重复追加', async () => {
  const content = Buffer.alloc(UPLOAD_CHUNK_BYTES + 11, 23);
  const controller = new AbortController();
  let received = Buffer.alloc(0);
  const options = {
    file: new Blob([content]), signal: controller.signal,
    getProgress: async () => ({ status: 'open', offset_bytes: received.length, expected_size_bytes: content.length, prefix_sha256: digest(received) }),
    sendChunk: async (offset, chunk) => {
      assert.equal(offset, received.length);
      received = Buffer.concat([received, Buffer.from(await chunk.arrayBuffer())]);
      controller.abort();
    }, onProgress: () => {},
  };
  await assert.rejects(resumeUpload(options), { name: 'AbortError' });
  assert.equal(received.length, UPLOAD_CHUNK_BYTES);
  await resumeUpload({ ...options, signal: new AbortController().signal });
  assert.deepEqual(received, content);
});

test('已完成的上传只校验，不再次发送数据', async () => {
  const file = new Blob(['done']);
  await resumeUpload({
    file, signal: new AbortController().signal,
    getProgress: async () => ({ status: 'completed', offset_bytes: 4, expected_size_bytes: 4, prefix_sha256: digest('done') }),
    sendChunk: async () => assert.fail('completed upload cannot append'), onProgress: () => {},
  });
});

test('越界、过期会话和缺少前缀摘要均不得发送内容', async () => {
  for (const progress of [
    { status: 'open', offset_bytes: 5, prefix_sha256: digest('data') },
    { status: 'expired', offset_bytes: 0, prefix_sha256: digest('') },
    { status: 'open', offset_bytes: 0 },
  ]) {
    await assert.rejects(resumeUpload({
      file: new Blob(['data']), signal: new AbortController().signal,
      getProgress: async () => ({ expected_size_bytes: 4, ...progress }),
      sendChunk: async () => assert.fail('invalid progress cannot append'), onProgress: () => {},
    }));
  }
});

test('流式摘要等于独立 SHA-256 实现，恢复键满足服务端格式', async () => {
  const bytes = Buffer.alloc(UPLOAD_CHUNK_BYTES + 17, 93);
  assert.equal(await hashFilePrefix(new Blob([bytes]), bytes.length, new AbortController().signal), digest(bytes));
  assert.match(newUploadKey(), /^[a-f0-9]{32}$/);
  assert.notEqual(newUploadKey(), newUploadKey());
});
