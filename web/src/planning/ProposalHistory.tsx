import type { Plan, Proposal } from './types';

const labels: Record<string, string> = { pending: '正在规划', ready: '可供审核', invalid: '建议不符合规则',
  failed: '发送前已拒绝', unknown: '调用结果待核对' };
export function ProposalHistory({ rows, canAdopt, onAdopt }: { rows: Proposal[]; canAdopt: boolean; onAdopt: (plan: Plan) => void }) {
  return <div><h3>最近的计划建议</h3>{rows.length === 0 && <p className="muted">尚未读取记录，或当前没有建议。</p>}
    {rows.map(row => <div className="list-item" key={row.proposal_id}>
      <strong>{labels[row.status] ?? row.status}{row.stale ? ' · 旧约定版本' : ''}</strong>
      <p>生成时剩余执行额度：{row.available_budget} · 规划 Agent：{row.planner_agent_id}</p>
      <small>调用记录：{row.call_id}</small>
      {row.usage_status !== 'reconciled' && row.status !== 'failed' && <p>调用费用尚未核对，请查看任务的模型调用账本。</p>}
      {row.status === 'unknown' && <p>请先核对原调用；读取记录不会再次请求模型。</p>}
      {row.error_code && <small>记录状态码：{row.error_code}</small>}
      {row.plan && <button disabled={!canAdopt || row.stale || row.status !== 'ready'}
        onClick={() => row.plan && onAdopt(row.plan)}>采用并编辑建议</button>}
    </div>)}
  </div>;
}
