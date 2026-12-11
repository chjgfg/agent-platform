export type Task = { task_id: string; task_version_id: string | null; title: string; status: string; organization_id: string | null; creator_user_id: string;
  goal?: string | null; budget_total: string; settlement_asset?: string | null };
export type Agent = { agent_id: string; name: string; status: string; current_version_id: string | null; capabilities: string[] };
export type AgentCapability = { capability_key: string; input_schema: unknown | null; output_schema: unknown | null; quality_signals: unknown | null };
export type AgentTool = { tool_key: string; description: string; permission_level: string; input_schema: unknown };
export type AgentVersion = {
  agent_version_id: string;
  agent_id: string;
  version_label: string;
  endpoint: string;
  public_key: string;
  capabilities: AgentCapability[];
  tools: AgentTool[];
  status: string;
  is_current: boolean;
};
export type AgentHealth = {
  agent_id: string;
  agent_version_id: string | null;
  status: string;
  checked_endpoint: string;
  last_probe_at: string | null;
  last_success_at: string | null;
  latency_ms: number | null;
  http_status: number | null;
  consecutive_failures: number;
  error_code: string | null;
  error_message: string | null;
};
export type Channel = { channel_id: string; name: string; base_url: string; protocol_type: string; health_status: string; allow_private_data: boolean };
export type Step = { step_id: string; step_key: string; title: string; status: string; capability_key: string; depends_on: string[]; assigned_agent_id?: string };
export type Artifact = { artifact_id: string; file_id: string; step_id: string; execution_id: string; sha256: string; name?: string };
export type Review = { review_id: string; decision: string; feedback?: string; artifact_ids: string[] };
export type Execution = { execution_id: string; step_id: string; agent_id: string; attempt: number; status: string; failure_code?: string };
export type ExecutionEvent = { event_id: string; execution_id: string; event_type: string; data: unknown };
export type ModelCandidate = { channel_id: string; model_name: string; max_cost: string };
// 模型能力由管理员登记；上下文仅展示，后端当前没有供应商精确 tokenizer。
export type ModelDefinition = { model_name: string; input_modalities: string[]; output_modalities: string[];
  context_tokens: number | null; max_output_tokens: number; tool_calling: boolean; structured_output: boolean; status: string };
export type ChannelModel = { channel_model_id: string; channel_id: string; definition: ModelDefinition; revision: string };
// 费用及 token 都是文本，不能经 Number 转换损失精度；null 表示尚未核实。
export type ModelCallRecord = {
  call_id: string; request_id: string; task_id: string; task_version_id: string | null;
  step_id: string | null; execution_id: string | null; agent_id: string; channel_id: string;
  model_name: string; status: string; input_tokens: string | null; output_tokens: string | null;
  estimated_cost: string | null; actual_cost: string | null; usage_status: string; error_code: string | null;
  started_at: string | null; finished_at: string | null; selection_id: string; policy_id: string | null;
  selection_reason: string | null; privacy_check: string | null; budget_check: string | null;
  reserved_amount: string | null; accounted_amount: string | null; reservation_status: string | null;
};
export type ModelCallPage = { items: ModelCallRecord[]; next_cursor: string | null };
export type Principal = { user_id: string; role: 'administrator' | 'user' };
export type Session = { token: string; principal: Principal };
export type Organization = { organization_id: string; name: string; owner_user_id: string; status: string; version: string; my_role: string };
export type OrganizationMember = { user_id: string; display_name: string; role: string; status: string };
export type OrganizationInvitation = { invitation_id: string; organization_id: string; organization_name: string; inviter_user_id: string;
  recipient_user_id: string; role: string; status: string; expires_at_unix: string };
export type OrganizationDetail = { organization: Organization; members: OrganizationMember[]; invitations: OrganizationInvitation[] };
export type Agreement = { task_version_id: string; version_no: string; goal: string; budget_total: string;
  settlement_asset: string | null; input_file_ids: string[]; output_requirements: unknown;
  privacy_policy: string | null; plan_hash: string | null; terms_hash: string | null; status: string };

export class ApiError extends Error {
  constructor(public code: string, message: string, public status: number) { super(message); }
}

// 凭证只存在于应用内存，刷新页面后重新输入；重试必须由调用方复用同一个幂等键。
export async function request<T>(token: string, path: string, method = 'GET', body?: unknown, key?: string): Promise<T> {
  const response = await fetch(`/api/v1${path}`, { method, cache: 'no-store',
    headers: { ...(token ? { Authorization: `Bearer ${token}` } : {}), ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
      ...(key ? { 'Idempotency-Key': key } : {}) }, body: body === undefined ? undefined : JSON.stringify(body) });
  if (!response.ok) {
    const error = await response.json().catch(() => ({}));
    throw new ApiError(error.code || 'request_failed', error.message || `请求失败：HTTP ${response.status}`, response.status);
  }
  return (response.status === 204 ? undefined : await response.json()) as T;
}
