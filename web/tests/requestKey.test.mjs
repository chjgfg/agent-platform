import { test } from 'node:test';
import assert from 'node:assert/strict';
import { RequestIdempotencyKey } from '../src/requestKey.ts';

test('请求失败后相同正文复用原键，正文变化和成功后才生成新键', () => {
  let next = 0;
  const keys = new RequestIdempotencyKey(() => 'request-' + ++next);
  const original = { name: 'Agent A', capabilities: ['report'] };

  const first = keys.forBody(original);
  // 未调用 clear 表示第一次提交结果未知；相同表单必须使用原键重试。
  assert.equal(keys.forBody({ name: 'Agent A', capabilities: ['report'] }), first);
  assert.equal(next, 1);

  const changed = keys.forBody({ name: 'Agent B', capabilities: ['report'] });
  assert.equal(changed, 'request-2');
  assert.notEqual(changed, first);

  // 后端和页面刷新均成功后，下一次新登记才领取新键。
  keys.clear();
  assert.equal(keys.forBody(original), 'request-3');
});
