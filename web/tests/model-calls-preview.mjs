// 仅用于浏览器验收模型账本组件。API 数据是明确夹具，不连接 MySQL、模型或钱包。
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';

let server;
function configurePreview(activeServer) {
  server = activeServer;
  const record = (id, status, usage, actual = null) => ({
    call_id: id, request_id: 'fixture-' + id, task_id: 'populated', task_version_id: 'fixture-version',
    step_id: 'fixture-step', execution_id: 'fixture-execution', agent_id: 'fixture-agent',
    channel_id: 'fixture-private-approved', model_name: '浏览器协议夹具', status,
    input_tokens: status === 'completed' ? '9007199254740993' : null, output_tokens: null,
    estimated_cost: null, actual_cost: actual, usage_status: usage,
    error_code: status === 'unknown' ? 'missing_model_message' : null,
    started_at: '2026-12-11T10:00:00Z', finished_at: status === 'pending' ? null : '2026-12-11T10:00:01Z', selection_id: 'fixture-selection',
    policy_id: 'fixture-policy', selection_reason: 'policy_priority', privacy_check: 'passed',
    budget_check: 'passed', reserved_amount: '2', accounted_amount: '2', reservation_status: status === 'failed' ? 'released' : 'reserved',
  });
  const rows = [record('1', 'completed', 'pending_reconciliation'), record('2', 'unknown', 'unknown'),
    record('3', 'failed', 'not_applicable'), record('4', 'pending', 'unknown')];
  let previousRequest;
  let reconciliationRequests = 0;
  // 首次写请求返回明确失败，第二次检查同正文、同幂等键。仅模拟接口，不伪装真实费用证据。
  server.middlewares.use(async (req, res, next) => {
    if (!req.url.startsWith('/api/v1/model-calls/') || req.method !== 'POST') return next();
    let content = '';
    for await (const part of req) content += part;
    const key = req.headers['idempotency-key'];
    reconciliationRequests += 1;
    res.setHeader('Content-Type', 'application/json; charset=utf-8');
    if (!previousRequest) {
      previousRequest = { content, key };
      res.statusCode = 503;
      res.end(JSON.stringify({ code: 'fixture_retry', message: '首次写入失败（夹具），请原正文重试' }));
      return;
    }
    const sameKey = previousRequest.content === content && previousRequest.key === key;
    if (!sameKey) {
      res.statusCode = 409; res.end(JSON.stringify({ message: '重试必须同正文、同幂等键（夹具）' })); return;
    }
    const row = rows.find(item => req.url.includes('/' + item.call_id + '/reconciliation'));
    const body = JSON.parse(content);
    row.actual_cost = body.actual_cost; row.accounted_amount = body.actual_cost;
    row.usage_status = 'reconciled'; row.reservation_status = body.actual_cost === '0' ? 'released' : 'spent';
    console.log('Preview reconciliation:', { requests: reconciliationRequests, sameKey, actual_cost: body.actual_cost });
    res.statusCode = 204; res.end();
  });
  server.middlewares.use((req, res, next) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    if (!url.pathname.startsWith('/api/v1/tasks/')) return next();
    res.setHeader('Content-Type', 'application/json; charset=utf-8');
    res.setHeader('Cache-Control', 'no-store');
    if (url.pathname.includes('/denied/')) {
      res.statusCode = 404; res.end(JSON.stringify({ code: 'not_found', message: '任务不存在或无权访问（夹具）' })); return;
    }
    const empty = url.pathname.includes('/empty/');
    const before = url.searchParams.get('before');
    res.end(JSON.stringify({ items: empty ? [] : before ? rows.slice(3) : rows.slice(0, 3),
      next_cursor: empty || before ? null : '3' }));
  });
  server.middlewares.use(async (req, res, next) => {
    if (req.url !== '/') return next();
    const html = await server.transformIndexHtml('/', '<html lang="zh-CN"><head><meta charset="utf-8"><title>模型调用浏览器夹具</title></head><body><div id="root"></div><script type="module">' +
      'import React from "react"; import {createRoot} from "react-dom/client";' +
      'import {ModelCallsPanel} from "/src/ModelCallsPanel.tsx"; import "/src/style.css";' +
      'function Preview(){ const [task,setTask]=React.useState("populated"); const [admin,setAdmin]=React.useState(false);return React.createElement("main",null,' +
      'React.createElement("p",null,"浏览器验收夹具：不连接真实数据库或模型。"),' +
      '...[ ["populated","有记录"],["empty","空任务"],["denied","无权限"] ].map(([id,label])=>React.createElement("button",{key:id,onClick:()=>setTask(id)},label)),' +
      'React.createElement("button",{onClick:()=>setAdmin(!admin)},admin?"切换普通用户夹具":"切换管理员夹具"),' +
      'React.createElement(ModelCallsPanel,{key:task,taskId:task,token:"fixture-only",administrator:admin}));}' +
      'createRoot(document.getElementById("root")).render(React.createElement(Preview));</script></body></html>');
    res.setHeader('Content-Type', 'text/html; charset=utf-8'); res.end(html);
  });
}
server = await createServer({ configFile: false, root: fileURLToPath(new URL('..', import.meta.url)), cacheDir: 'node_modules/.vite-model-history', plugins: [{ name: 'model-history-preview', configureServer: configurePreview }],
  server: { host: '127.0.0.1', port: 5174, strictPort: true }, optimizeDeps: { include: ['react', 'react-dom/client'] } });
await server.listen();
server.printUrls();
// 测试由调用方结束；不创建系统计划任务，也不写配置或凭证。
