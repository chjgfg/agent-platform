import { sha256 } from '@noble/hashes/sha256';
import { bytesToHex } from '@noble/hashes/utils';

// 上传和摘要都按 1 MiB 分块，内存占用不随文件大小增加。
export const UPLOAD_CHUNK_BYTES = 1024 * 1024;
export type UploadProgress = {
  status: string;
  offset_bytes: number;
  expected_size_bytes: number | null;
  prefix_sha256?: string;
};

// 普通 IP 的 HTTP 页面也能使用，不依赖仅安全上下文提供的 randomUUID/subtle。
export function newUploadKey(): string {
  return bytesToHex(crypto.getRandomValues(new Uint8Array(16)));
}

function checkCancelled(signal: AbortSignal) {
  if (signal.aborted) throw new DOMException('上传已暂停', 'AbortError');
}

export async function hashFilePrefix(file: Blob, length: number, signal: AbortSignal): Promise<string> {
  if (!Number.isSafeInteger(length) || length < 0 || length > file.size) {
    throw new Error('服务器返回的续传位置不合法');
  }
  const hash = sha256.create();
  for (let start = 0; start < length; start += UPLOAD_CHUNK_BYTES) {
    checkCancelled(signal);
    hash.update(new Uint8Array(await file.slice(start, Math.min(start + UPLOAD_CHUNK_BYTES, length)).arrayBuffer()));
  }
  checkCancelled(signal);
  return bytesToHex(hash.digest());
}

type TransferOptions = {
  file: Blob;
  signal: AbortSignal;
  getProgress: () => Promise<UploadProgress>;
  sendChunk: (offset: number, chunk: Blob) => Promise<void>;
  onProgress: (offset: number) => void;
};

// 每次恢复先查服务端真实偏移并校验前缀；写入响应丢失时留给下次查询确认，不能盲目重发。
export async function resumeUpload(options: TransferOptions): Promise<void> {
  const { file, signal, getProgress, sendChunk, onProgress } = options;
  checkCancelled(signal);
  const progress = await getProgress();
  if (!['open', 'completed', 'finalizing'].includes(progress.status)) {
    throw new Error(`上传会话不可继续：${progress.status}，请新建上传`);
  }
  if (progress.expected_size_bytes !== null && progress.expected_size_bytes !== file.size) {
    throw new Error('当前文件大小与原上传会话不匹配');
  }
  const prefix = await hashFilePrefix(file, progress.offset_bytes, signal);
  if (prefix !== progress.prefix_sha256) {
    throw new Error('所选文件与上次上传的内容不同，已停止续传；请重新选择原文件或新建上传');
  }
  let offset = progress.offset_bytes;
  onProgress(offset);
  if (progress.status !== 'open' && offset !== file.size) {
    throw new Error('已完成文件的长度不匹配，不能追加数据');
  }
  while (progress.status === 'open' && offset < file.size) {
    checkCancelled(signal);
    const end = Math.min(offset + UPLOAD_CHUNK_BYTES, file.size);
    await sendChunk(offset, file.slice(offset, end));
    offset = end;
    onProgress(offset);
  }
  checkCancelled(signal);
}
