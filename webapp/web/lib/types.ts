export type Status = "ready" | "thinking" | "waiting" | "done" | "failed";
export type Role = "system" | "user" | "assistant" | "tool";
export type BackendMode = "mock" | "gpu";

export interface ToolCall {
  id: number;
  name: string;
  args: Record<string, unknown>;
}

export interface Message {
  role: Role;
  content: string;
  tool_calls?: ToolCall[];
  tool_call_id?: number;
}

export interface AgentInfo {
  id: number;
  tenant_id: string;
  status: Status;
  retry_count: number;
  turns: number;
  error: string | null;
  created_at: number;
  updated_at: number;
}

export interface ToolCallInfo {
  id: number;
  agent_id: number;
  idx: number;
  name: string;
  args: Record<string, unknown>;
  status: "pending" | "completed" | "failed";
  result: string | null;
  created_at: number;
  completed_at: number | null;
}

export interface Stats {
  ready: number;
  thinking: number;
  waiting: number;
  done: number;
  failed: number;
  total: number;
  in_flight_llm: number;
  max_in_flight_llm: number;
  pending_tool_calls: number;
  ready_by_tenant: [string, number][];
  llm_calls_total: number;
  prompt_tokens_total: number;
  completion_tokens_total: number;
  llm_latency_ms_avg: number;
}

export interface StatsResponse {
  stats: Stats;
  mode: BackendMode;
  uptime_secs: number;
}

export interface HistoryPoint {
  t: number;
  ready: number;
  thinking: number;
  waiting: number;
  done: number;
  failed: number;
  pending_tool_calls: number;
  in_flight_llm: number;
  llm_calls_per_sec: number;
  tokens_per_sec: number;
}

export interface HistoryResponse {
  points: HistoryPoint[];
}

export interface TenantStats {
  tenant_id: string;
  ready: number;
  thinking: number;
  waiting: number;
  done: number;
  failed: number;
}

export interface TenantsResponse {
  tenants: TenantStats[];
}

export interface AgentsResponse {
  agents: AgentInfo[];
}

export interface AgentDetailResponse {
  agent: AgentInfo;
  messages: Message[];
  tool_calls: ToolCallInfo[];
}

export interface LaunchResponse {
  launched: number;
  first_id: number | null;
  last_id: number | null;
}

export interface BackendStatus {
  mode: BackendMode;
  real_configured: boolean;
  real_healthy: boolean | null;
  model: string | null;
  max_launch: number;
}

export interface InboxItem {
  tool_call_id: number;
  agent_id: number;
  question: string;
  created_at: number;
}

export interface InboxResponse {
  items: InboxItem[];
}
