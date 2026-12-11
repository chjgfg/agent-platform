import { useState } from 'react';
import type { Task } from '../api';
import { PlanEditor } from './PlanEditor';
import { ProposalHistory } from './ProposalHistory';
import { usePlanRequests } from './usePlanRequests';
import type { Plan, PlanStep } from './types';

export function PlanPanel({ task, token, canWrite, hasPlan, onSaved }: { task: Task; token: string; canWrite: boolean;
  hasPlan: boolean; onSaved: () => Promise<void> }) {
  const api = usePlanRequests(task.task_id, token, onSaved);
  const [planner, setPlanner] = useState('');
  const [maximum, setMaximum] = useState('');
  const [authorized, setAuthorized] = useState(false);
  const [steps, setSteps] = useState<PlanStep[]>([]);
  const [reviewed, setReviewed] = useState(false);
  const capabilities = [...new Set(api.agents.flatMap(agent => agent.capabilities))];
  const editable = canWrite && task.status === 'Draft' && !!task.task_version_id && !hasPlan && !api.saved;
  const disabled = !editable || api.busy || !!api.pending;
  function edit(next: PlanStep[]) { setSteps(next); setReviewed(false); }
  function adopt(plan: Plan) {
    if (plan.task_version_id === task.task_version_id) edit(plan.steps.map(step => ({ ...step, depends_on: [...step.depends_on] })));
  }
  function generate() {
    if (!task.task_version_id || !authorized) return;
    setAuthorized(false);
    void api.send({ kind: 'generate', key: crypto.randomUUID(), body: { task_version_id: task.task_version_id,
      planner_agent_id: planner, max_cost: maximum } });
  }
  function save() {
    if (!task.task_version_id || !reviewed) return;
    // 空依赖输入代表没有前置项；其余标识原样提交，由后端检查环和缺失节点。
    void api.send({ kind: 'save', key: crypto.randomUUID(), body: { task_version_id: task.task_version_id,
      steps: steps.map(step => ({ ...step, depends_on: step.depends_on.filter(Boolean) })) } });
  }
  return <section aria-label="任务规划"><h3>任务规划</h3>
    <p>根据目标和输出要求生成步骤建议。当前规划不读取文件正文；采用后仍需审核并保存，才成为正式计划。</p>
    <button disabled={api.busy} onClick={() => void api.load()}>读取能力与历史建议</button>
    {api.message && <p role="status">{api.message}</p>}
    {api.pending && <button disabled={api.busy} onClick={() => api.pending && void api.send(api.pending)}>按原请求查询或重试</button>}
    {editable && <><fieldset disabled={disabled}><legend>授权一次模型规划</legend>
      <label>规划 Agent<select value={planner} onChange={event => { setPlanner(event.target.value); setAuthorized(false); }}>
        <option value="">请先读取目录并选择</option>{api.agents.map(agent => <option key={agent.agent_id} value={agent.agent_id}>{agent.name}</option>)}
      </select></label>
      <label>单次规划费用上限（platform_units 整数）<input inputMode="numeric" value={maximum}
        onChange={event => { setMaximum(event.target.value); setAuthorized(false); }} /></label>
      <label className="check"><input type="checkbox" checked={authorized} onChange={event => setAuthorized(event.target.checked)} />
        我同意按所选 Agent 的模型策略调用一次，费用占用任务平台预算</label>
      <button disabled={!authorized || !api.agents.some(agent => agent.agent_id === planner) || !/^[0-9]*[1-9][0-9]*$/.test(maximum)}
        onClick={generate}>生成计划建议</button>
      <small>平台额度不等于链上扣款。私有任务仅可使用批准的渠道；失败与未知结果请先核对原调用记录。</small>
    </fieldset>
      <PlanEditor steps={steps} capabilities={capabilities} disabled={disabled} onChange={edit} />
      <label className="check"><input type="checkbox" disabled={disabled || steps.length === 0} checked={reviewed}
        onChange={event => setReviewed(event.target.checked)} />我已审核步骤、依赖和报价，同意保存为正式计划</label>
      <button disabled={disabled || !reviewed || steps.length === 0} onClick={save}>确认保存正式计划</button>
    </>}
    {!editable && <p className="muted">当前仅查看建议记录；创建新计划需有草稿写权限且尚未保存正式步骤。</p>}
    <ProposalHistory rows={api.history} canAdopt={!disabled} onAdopt={adopt} />
  </section>;
}
