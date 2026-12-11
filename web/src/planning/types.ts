// 金额保留十进制文本，避免浏览器浮点数改变正式报价。
export type PlanStep = { step_key: string; title: string; description: string; capability_key: string;
  budget_limit: string; depends_on: string[] };
export type Plan = { task_version_id: string; steps: PlanStep[] };
export type Proposal = { proposal_id: string; task_version_id: string; planner_agent_id: string; call_id: string;
  status: string; usage_status: string; error_code: string | null; available_budget: string; stale: boolean; plan: Plan | null };
export type CatalogAgent = { agent_id: string; agent_version_id: string; name: string; version_label: string; capabilities: string[] };
export type GenerateBody = { task_version_id: string; planner_agent_id: string; max_cost: string };
// 未知结果必须保留原正文与原键；不能由当前编辑框重新拼接一次收费请求。
export type Pending = { kind: 'generate'; body: GenerateBody; key: string } | { kind: 'save'; body: Plan; key: string };
