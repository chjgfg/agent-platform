// 生产整页配模拟钱包/API；仅验权限缓存，不连接数据库、模型或链。
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';

// 只读上个提交的同名组件作反例，不覆盖工作区或生成中间源码文件。
const baseline = process.env.PLATFORM_PREVIEW_BASELINE === '1';
const baselineRevision = '3e4093590edd64f827d3a75b75e48fd72ac068c2';
const root = fileURLToPath(new URL('..',import.meta.url));

let role = 'owner', denied = false, failRefresh = false, version = 1;
let taskReads = 0, organizationReads = 0, transferRequests = 0, previousTransfer;
const organization = () => ({organization_id:'fixture-org',name:'权限联调组织',
  owner_user_id:role === 'owner' ? 'fixture-user' : 'fixture-other',status:'active',version:String(version),my_role:role});
const task = {task_id:'fixture-task',task_version_id:'fixture-version',title:'组织缓存验收任务',
  goal:'权限改变后旧任务详情必须清除',status:'Draft',organization_id:'fixture-org',creator_user_id:'fixture-user',budget_total:'0',settlement_asset:null};
const detail = () => ({organization:organization(),members:[
  {user_id:'fixture-user',display_name:'当前测试用户',role,status:'active'},
  {user_id:'fixture-other',display_name:'接任所有者',role:role === 'owner' ? 'member' : 'owner',status:'active'},
],invitations:[]});

const server = await createServer({configFile:false,root,
  cacheDir:'node_modules/.vite-organizations',optimizeDeps:{include:['react','react-dom/client','@solana/web3.js']},
  server:{host:'127.0.0.1',port:5174,strictPort:true},plugins:[{name:'organizations-preview',enforce:'pre',
    load(id) {
      const name = id.replaceAll('\\','/').split('/').at(-1);
      if (baseline && ['main.tsx','OrganizationPanel.tsx'].includes(name)) {
        return execFileSync('git',['show',baselineRevision+':web/src/'+name],{cwd:root,encoding:'utf8'});
      }
    },configureServer(activeServer) {
    activeServer.middlewares.use(async (req,res,next) => {
      const path = new URL(req.url,'http://127.0.0.1').pathname;
      const json = (value,status=200) => {res.statusCode=status;res.setHeader('Content-Type','application/json; charset=utf-8');
        res.setHeader('Cache-Control','no-store');res.end(JSON.stringify(value));};
      if (path === '/fixture/reset') {role='owner';denied=false;failRefresh=false;version=1;taskReads=0;organizationReads=0;transferRequests=0;previousTransfer=undefined;return json({message:'夹具已重置'});}
      if (path === '/fixture/viewer') {role='viewer';version++;return json({message:'夹具已降为只读，请读取组织权限'});}
      if (path === '/fixture/denied') {denied=true;return json({message:'夹具已撤权，详情返回 404'});}
      if (path === '/fixture/fail-refresh') {failRefresh=true;return json({message:'下一次父工作台刷新失败'});}
      if (path === '/fixture/stats') return json({taskReads,organizationReads,transferRequests,role,denied,baseline});
      if (path === '/health' || path === '/ready') return json({database:'available'});
      if (path === '/api/v1/auth/wallet/challenge') {
        const expires = String(Math.floor(Date.now()/1000)+300);
        return json({challenge_id:'fixture-challenge',network:'fixture',expires_at_unix:expires,
          message:['Agent Platform Login v1','Origin: http://127.0.0.1:5174','Wallet: fixture-wallet',
            'Challenge: fixture-challenge','Network: fixture','Expires-At-Unix: '+expires].join('\n')});
      }
      if (path === '/api/v1/auth/wallet/login') return json({token:'fixture-only',user_id:'fixture-user',expires_in_seconds:3600});
      if (path === '/api/v1/auth/me') return json({user_id:'fixture-user',role:'user'});
      if (path === '/api/v1/auth/logout') {res.statusCode=204;return res.end();}
      if (path === '/api/v1/organizations') {
        organizationReads++;
        return json(denied ? [] : [organization()]);
      }
      if (path === '/api/v1/organizations/invitations') return json([]);
      if (path === '/api/v1/organizations/fixture-org') return denied
        ? json({code:'not_found',message:'组织不存在或无权访问（夹具）'},404) : json(detail());
      if (path === '/api/v1/organizations/fixture-org/owner' && req.method === 'POST') {
        let body='';for await (const part of req) body+=part;
        transferRequests++;
        const key=req.headers['idempotency-key'];
        if (!previousTransfer) {previousTransfer={body,key};return json({code:'fixture_retry',message:'转移首次响应失败（夹具），请按原请求重试'},503);}
        if (previousTransfer.body !== body || previousTransfer.key !== key) return json({code:'fixture_changed',message:'重试必须使用原正文与原键'},409);
        role='admin';version++;res.statusCode=204;return res.end();
      }
      if (path === '/api/v1/tasks') {
        taskReads++;
        if (failRefresh) {failRefresh=false;return json({code:'fixture_failure',message:'工作台同步失败（夹具）'},503);}
        return json(denied ? [] : [task]);
      }
      if (path === '/api/v1/tasks/fixture-task') return denied
        ? json({code:'not_found',message:'任务不存在或无权访问（夹具）'},404) : json(task);
      if (path === '/api/v1/tasks/fixture-task/model-calls') return json({items:[],next_cursor:null});
      if (path.startsWith('/api/v1/tasks/fixture-task/')) return json([]);
      if (path.startsWith('/api/')) return json({code:'fixture_unimplemented',message:'夹具未实现此操作'},404);
      if (path !== '/') return next();
      const html = await activeServer.transformIndexHtml('/', '<html lang="zh-CN"><head><meta charset="utf-8"><title>组织权限浏览器夹具</title></head>' +
        '<body><div style="padding:12px;background:#fff4cc;color:#302400">明确夹具：模拟钱包和 API，无真实资金或权限变化。' +
        '<button data-mode="reset">重置夹具</button><button data-mode="viewer">模拟外部降为只读</button>' +
        '<button data-mode="denied">模拟外部撤权</button><button data-mode="fail-refresh">模拟父级刷新失败</button>' +
        '<button data-mode="stats">读取夹具计数</button><span id="fixture-status"></span></div><div id="root"></div><script>' +
        'const publicKey={toString:()=>"fixture-wallet"};window.phantom={solana:{connect:async()=>({publicKey}),' +
        'signMessage:async()=>({publicKey,signature:new Uint8Array(64)}),signTransaction:async()=>{throw new Error("夹具禁止交易")}}};' +
        'document.querySelectorAll("[data-mode]").forEach(button=>button.onclick=async()=>{' +
        'const response=await fetch("/fixture/"+button.dataset.mode);document.getElementById("fixture-status").textContent=JSON.stringify(await response.json());});' +
        '</script><script type="module" src="/src/main.tsx"></script></body></html>');
      res.setHeader('Content-Type','text/html; charset=utf-8');res.end(html);
    });
  }}]});
await server.listen();
server.printUrls();
