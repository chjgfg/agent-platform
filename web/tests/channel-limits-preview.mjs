// 生产限流组件配显式内存 API；随机端口，不连接数据库、钱包或模型。
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';
import { createServer as reservePort } from 'node:net';
const reservation = reservePort();
await new Promise(resolve => reservation.listen(0, '127.0.0.1', resolve));
const port = reservation.address().port;
await new Promise(resolve => reservation.close(resolve));
let limits = { channel_id: 'fixture', max_in_flight: 4, requests_per_minute: 60, revision: 'default' };
let writes = 0, revision = 0, first = false, sameRetry = false, failRead = false;
const remembered = new Map();
const server = await createServer({ configFile: false, root: fileURLToPath(new URL('..', import.meta.url)),
  cacheDir: 'node_modules/.vite-channel-limits', optimizeDeps: { include: ['react', 'react-dom/client'] },
  server: { host: '127.0.0.1', port, strictPort: true },
  plugins: [{ name: 'channel-limits-preview', configureServer(vite) {
    vite.middlewares.use(async (req, res, next) => {
      const path = new URL(req.url, 'http://127.0.0.1').pathname;
      if (!path.startsWith('/fixture/') && !path.startsWith('/api/')) return next();
      res.setHeader('Content-Type', 'application/json; charset=utf-8'); res.setHeader('Cache-Control', 'no-store');
      const send = (status, body) => { res.statusCode = status; res.end(body === undefined ? undefined : JSON.stringify(body)); };
      if (path === '/fixture/state') return send(200, { limits, writes, sameRetry, failRead });
      if (path === '/fixture/stale') { limits = { ...limits, revision: 'external-' + (++revision) }; return send(200, {}); }
      if (path === '/fixture/read-failure') { failRead = !failRead; return send(200, {}); }
      if (path !== '/api/v1/model-channels/fixture/limits') return send(404, {});
      if (req.method === 'GET') return failRead ? send(503, { code: 'fixture_failure', message: '限流读取失败（夹具）' }) : send(200, limits);
      if (req.method !== 'PUT') return send(405, {});
      let content = ''; for await (const chunk of req) content += chunk;
      const body = JSON.parse(content); const key = req.headers['idempotency-key']; writes++;
      if (remembered.has(key)) {
        sameRetry = remembered.get(key) === content;
        return sameRetry ? send(204) : send(409, { code: 'conflict', message: '原键正文变化（夹具）' });
      }
      if (body.expected_revision !== limits.revision) return send(409, { code: 'conflict', message: '限流配置已变化，请重新读取后修改（夹具）' });
      remembered.set(key, content);
      limits = { channel_id: 'fixture', max_in_flight: body.max_in_flight, requests_per_minute: body.requests_per_minute, revision: 'saved-' + (++revision) };
      // 数据库已经提交而响应失败；生产表单必须保留原键与原正文重试。
      if (!first) { first = true; return send(503, { code: 'fixture_unknown', message: '首次保存结果未知（夹具），请按原请求重试' }); }
      return send(204);
    });
    vite.middlewares.use(async (req, res, next) => {
      if (req.url !== '/') return next();
      const html = '<html lang="zh-CN"><head><meta charset="utf-8"><title>渠道限流验收夹具</title></head><body><div id="root"></div><script type="module">' +
        'import React from "react";import{createRoot}from"react-dom/client";import{ChannelLimitsPanel}from"/src/ChannelLimitsPanel.tsx";import"/src/style.css";' +
        'function Preview(){const[state,setState]=React.useState("");return React.createElement("main",null,' +
        'React.createElement("h1",null,"渠道限流验收夹具"),React.createElement("p",null,"显式内存 API，不连接数据库或模型。"),' +
        'React.createElement(ChannelLimitsPanel,{channelId:"fixture",token:"fixture-only"}),' +
        'React.createElement("button",{onClick:()=>fetch("/fixture/stale")},"模拟其他管理员修改"),' +
        'React.createElement("button",{onClick:()=>fetch("/fixture/read-failure")},"切换读取故障"),' +
        'React.createElement("button",{onClick:async()=>setState(JSON.stringify(await(await fetch("/fixture/state")).json()))},"读取夹具状态"),' +
        'React.createElement("pre",null,state));}createRoot(document.getElementById("root")).render(React.createElement(Preview));</script></body></html>';
      res.setHeader('Content-Type', 'text/html; charset=utf-8'); res.end(await vite.transformIndexHtml('/', html));
    });
  } }],
});
await server.listen(); server.printUrls();
