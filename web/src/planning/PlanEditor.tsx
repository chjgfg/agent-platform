import type { PlanStep } from './types';

export function PlanEditor({ steps, capabilities, disabled, onChange }: { steps: PlanStep[]; capabilities: string[];
  disabled: boolean; onChange: (steps: PlanStep[]) => void }) {
  function change(index: number, patch: Partial<PlanStep>) {
    onChange(steps.map((step, position) => position === index ? { ...step, ...patch } : step));
  }
  function add() {
    // 删除后新增也使用未占用的标识，避免两个步骤意外共用依赖节点。
    let number = 1;
    while (steps.some(step => step.step_key === 'step_' + number)) number += 1;
    onChange([...steps, { step_key: 'step_' + number, title: '', description: '',
      capability_key: capabilities[0] ?? '', budget_limit: '0', depends_on: [] }]);
  }
  return <fieldset disabled={disabled}><legend>审核并编辑执行步骤</legend>
    {steps.length === 0 && <p className="muted">采用模型建议，或手动新增步骤。正式保存前不会执行。</p>}
    {steps.map((step, index) => <div className="list-item" key={step.step_key}>
      <strong>步骤 {index + 1} · {step.step_key}</strong>
      <label>标题<input maxLength={500} value={step.title} onChange={event => change(index, { title: event.target.value })} /></label>
      <label>执行说明<textarea maxLength={8192} value={step.description} onChange={event => change(index, { description: event.target.value })} /></label>
      <div className="grid2"><label>所需能力<select value={step.capability_key} onChange={event => change(index, { capability_key: event.target.value })}>
        {!capabilities.includes(step.capability_key) && <option value={step.capability_key}>{step.capability_key || '请先读取能力目录'}</option>}
        {capabilities.map(capability => <option key={capability}>{capability}</option>)}
      </select></label><label>步骤报价（整数）<input inputMode="numeric" value={step.budget_limit}
        onChange={event => change(index, { budget_limit: event.target.value })} /></label></div>
      <label>前置步骤标识（逗号分隔）<input value={step.depends_on.join(',')} onChange={event =>
        change(index, { depends_on: event.target.value.split(',').map(value => value.trim()) })} /></label>
      <button type="button" onClick={() => onChange(steps.filter((_, position) => position !== index))}>删除步骤 {index + 1}</button>
    </div>)}
    <button type="button" disabled={steps.length >= 8} onClick={add}>新增步骤</button>
    <small>此表单最多 8 步。删除步骤后，请同步修改其他步骤的前置标识；后端还会检查依赖、能力与预算。</small>
  </fieldset>;
}
