/** 表单写请求在失败后保留原键，只有正文变化或成功完成后才生成新键。 */
export class RequestIdempotencyKey {
  private pending?: { body: string; key: string };
  private readonly createKey: () => string;

  constructor(createKey: () => string = () => crypto.randomUUID()) {
    this.createKey = createKey;
  }

  forBody(body: unknown): string {
    // 正文摘要稳定时重用同一键，避免响应丢失后的再次点击创建重复业务对象。
    const serialized = JSON.stringify(body);
    if (serialized === undefined) throw new Error('请求正文无法序列化');
    if (!this.pending || this.pending.body !== serialized) {
      this.pending = { body: serialized, key: this.createKey() };
    }
    return this.pending.key;
  }

  clear(): void {
    // 仅在业务操作及其后续刷新成功后清除，失败路径继续保留原键。
    this.pending = undefined;
  }
}
