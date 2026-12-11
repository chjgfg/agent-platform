// 生产组件配显式内存 API 夹具，验收目录表单与策略选择；不连接钱包、MySQL 或模型。
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';

const channels = [{ channel_id: 'primary', name: '目录夹具 A' }, { channel_id: 'secondary', name: '目录夹具 B' }];
const models = { primary: [], secondary: [{ channel_model_id: 'fixture-secondary', channel_id: 'secondary', revision: 'revision-secondary',
  definition: { model_name: 'fixture-tools', input_modalities: ['text'], output_modalities: ['text'], context_tokens: null,
    max_output_tokens: 4096, tool_calling: true, structured_output: false, status: 'active' } }] };
let policy = { candidates: [{ channel_id: 'primary', model_name: 'old-unregistered', max_cost: '1' }] };
let revision = 0;
let pending;
let writes = 0;
let sameRetry = false;
let failRead = false;
const server = await createServer({ configFile: false, root: fileURLToPath(new URL('..', import.meta.url)),
  cacheDir: 'node_modules/.vite-model-catalog', optimizeDeps: { include: ['react', 'react-dom/client'] },
  server: { host: '127.0.0.1', port: 5175, strictPort: true },
  plugins: [{ name: 'catalog-preview', configureServer(vite) {
    vite.middlewares.use(async (req, res, next) => {
      const url = new URL(req.url, 'http://127.0.0.1');
      if (!url.pathname.startsWith('/api/v1/') && !url.pathname.startsWith('/fixture/')) return next();
      res.setHeader('Content-Type', 'application/json; charset=utf-8'); res.setHeader('Cache-Control', 'no-store');
      const send = (status, body) => { res.statusCode = status; res.end(body === undefined ? undefined : JSON.stringify(body)); };
      if (url.pathname === '/fixture/state') return send(200, { writes, sameRetry, failRead, models, policy });
      if (url.pathname === '/fixture/toggle-read') { failRead = !failRead; return send(200, { failRead }); }
      const match = url.pathname.match(/^\/api\/v1\/model-channels\/(primary|secondary)\/models$/);
      if (match && req.method === 'GET') {
        if (failRead) return send(503, { code: 'fixture_read_failure', message: '目录读取失败（夹具），旧选项应清空' });
        return send(200, models[match[1]]);
      }
      let content = '';
      for await (const chunk of req) content += chunk;
      const body = content ? JSON.parse(content) : null;
      if (match && req.method === 'PUT') {
        writes += 1;
        const key = req.headers['idempotency-key'];
        if (!pending) { pending = { content, key }; return send(503, { code: 'fixture_retry', message: '首次保存结果未知（夹具），请按原请求重试' }); }
        if (writes === 2) {
          sameRetry = pending.content === content && pending.key === key;
          if (!sameRetry) return send(409, { code: 'conflict', message: '重试正文或键变化（夹具）' });
        }
        const rows = models[match[1]];
        const current = rows.find(row => row.definition.model_name === body.definition.model_name);
        if ((current?.revision ?? null) !== body.expected_revision) return send(409, { code: 'conflict', message: '目录版本已变化（夹具）' });
        revision += 1;
        const saved = { channel_model_id: current?.channel_model_id ?? 'fixture-primary', channel_id: match[1],
          definition: body.definition, revision: 'fixture-revision-' + revision };
        if (current) rows[rows.indexOf(current)] = saved; else rows.push(saved);
        console.log('Catalog preview saved:', { writes, sameRetry, model: body.definition.model_name, status: body.definition.status });
        return send(204);
      }
      if (url.pathname === '/api/v1/agents/fixture-agent/model-policy') {
        if (req.method === 'GET') return send(200, policy);
        if (req.method === 'PUT') {
          policy = body; console.log('Catalog preview policy:', policy); return send(204);
        }
      }
      return send(404, { code: 'not_found', message: '夹具没有该接口' });
    });
    vite.middlewares.use(async (req, res, next) => {
      if (req.url !== '/') return next();
      const source = '<html lang="zh-CN"><head><meta charset="utf-8"><title>模型目录验收夹具</title></head><body><div id="root"></div><script type="module">' +
        'import React from "react";import{createRoot}from"react-dom/client";' +
        'import{ModelCatalogPanel}from"/src/ModelCatalogPanel.tsx";import{ModelPolicyForm}from"/src/ModelPolicyForm.tsx";import"/src/style.css";' +
        'function Preview(){const[message,setMessage]=React.useState("");const[state,setState]=React.useState("");' +
        'const act=async work=>{try{await work()}catch(error){setMessage(error.message)}};' +
        'return React.createElement("main",null,React.createElement("h1",null,"模型目录验收夹具"),' +
        'React.createElement("p",null,"内存模拟 API，不连接真实模型或数据库。"),' +
        'React.createElement(ModelCatalogPanel,{channelId:"primary",token:"fixture-only"}),' +
        'React.createElement(ModelPolicyForm,{agent:{agent_id:"fixture-agent"},channels:' + JSON.stringify(channels) + ',token:"fixture-only",act}),' +
        'React.createElement("button",{onClick:async()=>{await fetch("/fixture/toggle-read");setMessage("已切换目录读取故障夹具")}},"切换目录读取故障"),' +
        'React.createElement("button",{onClick:async()=>setState(JSON.stringify(await(await fetch("/fixture/state")).json()))},"读取夹具状态"),' +
        'React.createElement("p",{role:"alert"},message),React.createElement("pre",null,state));}' +
        'createRoot(document.getElementById("root")).render(React.createElement(Preview));</script></body></html>';
      res.setHeader('Content-Type', 'text/html; charset=utf-8'); res.end(await vite.transformIndexHtml('/', source));
    });
  } }],
});
await server.listen(); server.printUrls();
