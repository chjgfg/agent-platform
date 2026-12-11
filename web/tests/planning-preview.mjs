// 内存 API 验收生产组件；模拟写入成功但响应丢失，不连接模型、数据库或钱包。
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';

const agents = [{ agent_id: 'planner', agent_version_id: 'version-current', name: '动态规划 Agent', version_label: '1', capabilities: ['text.dynamic'] }];
const plan = { task_version_id: 'version-1', steps: [
  { step_key: 'research', title: '整理常识', description: '只整理公开常识', capability_key: 'text.dynamic', budget_limit: '2', depends_on: [] },
  { step_key: 'report', title: '汇总报告', description: '汇总上游结果', capability_key: 'text.dynamic', budget_limit: '3', depends_on: ['research'] },
] };
const proposal = { proposal_id: 'proposal-current', task_version_id: 'version-1', planner_agent_id: 'planner', call_id: 'call-fixture',
  status: 'ready', usage_status: 'pending_reconciliation', error_code: null, available_budget: '98', stale: false, plan };
const old = { ...proposal, proposal_id: 'proposal-old', task_version_id: 'version-old', stale: true,
  plan: { ...plan, task_version_id: 'version-old' } };
let history = [old];
let generated, saved;
let generateRequests = 0, saveRequests = 0, generateSame = false, saveSame = false;
const server = await createServer({ configFile: false, root: fileURLToPath(new URL('..', import.meta.url)),
  cacheDir: 'node_modules/.vite-planning', optimizeDeps: { include: ['react', 'react-dom/client'] },
  server: { host: '127.0.0.1', port: 5176, strictPort: true },
  plugins: [{ name: 'planning-preview', configureServer(vite) {
    vite.middlewares.use(async (req, res, next) => {
      const url = new URL(req.url, 'http://127.0.0.1');
      if (!url.pathname.startsWith('/api/v1/') && url.pathname !== '/fixture/state') return next();
      res.setHeader('Content-Type', 'application/json; charset=utf-8'); res.setHeader('Cache-Control', 'no-store');
      const send = (status, body) => { res.statusCode = status; res.end(JSON.stringify(body)); };
      if (url.pathname === '/fixture/state') return send(200, { generateRequests, saveRequests, generateSame, saveSame, saved: saved?.body });
      if (url.pathname === '/api/v1/agent-catalog') return send(200, agents);
      if (req.method === 'GET') return send(200, history);
      let content = '';
      for await (const chunk of req) content += chunk;
      const key = req.headers['idempotency-key'];
      const body = JSON.parse(content);
      if (url.pathname.endsWith('/plan-proposals')) {
        generateRequests += 1;
        if (!generated) {
          generated = { content, key }; history = [proposal, old];
          return send(503, { code: 'fixture_lost_response', message: '首次规划响应丢失，请保留原请求' });
        }
        generateSame = generated.content === content && generated.key === key;
        if (!generateSame) return send(409, { code: 'conflict', message: '原规划正文或键被改变' });
        return send(200, proposal);
      }
      if (url.pathname.endsWith('/steps')) {
        saveRequests += 1;
        if (!saved) {
          saved = { content, key, body };
          return send(503, { code: 'fixture_lost_response', message: '正式计划响应丢失，请保留原请求' });
        }
        saveSame = saved.content === content && saved.key === key;
        if (!saveSame) return send(409, { code: 'conflict', message: '原保存正文或键被改变' });
        return send(200, null);
      }
      return send(404, { code: 'not_found', message: '夹具没有该接口' });
    });
    vite.middlewares.use(async (req, res, next) => {
      if (req.url !== '/') return next();
      const source = '<html lang="zh-CN"><head><meta charset="utf-8"><title>任务规划验收夹具</title></head><body><div id="root"></div><script type="module">' +
        'import React from "react";import{createRoot}from"react-dom/client";import{PlanPanel}from"/src/planning/PlanPanel.tsx";import"/src/style.css";' +
        'function Preview(){const[readonly,setReadonly]=React.useState(false);const[saved,setSaved]=React.useState(false);const[state,setState]=React.useState("");' +
        'return React.createElement("main",null,React.createElement("h1",null,"任务规划验收夹具"),React.createElement("p",null,"内存 API；不连接真实模型、数据库或钱包。"),' +
        'React.createElement("button",{onClick:()=>setReadonly(!readonly)},"切换只读权限"),' +
        'React.createElement(PlanPanel,{task:{task_id:"fixture-task",task_version_id:"version-1",status:"Draft",budget_total:"100"},token:"fixture-only",canWrite:!readonly,hasPlan:saved,onSaved:async()=>setSaved(true)}),' +
        'React.createElement("button",{onClick:async()=>setState(JSON.stringify(await(await fetch("/fixture/state")).json()))},"读取夹具状态"),' +
        'React.createElement("pre",null,state));}createRoot(document.getElementById("root")).render(React.createElement(Preview));</script></body></html>';
      res.setHeader('Content-Type', 'text/html; charset=utf-8'); res.end(await vite.transformIndexHtml('/', source));
    });
  } }],
});
await server.listen(); server.printUrls();
