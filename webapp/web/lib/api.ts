import useSWR from "swr";
import type {
  AgentDetailResponse,
  AgentsResponse,
  BackendMode,
  BackendStatus,
  HistoryResponse,
  InboxResponse,
  LaunchResponse,
  StatsResponse,
  TenantsResponse,
} from "./types";

const API_BASE = (process.env.NEXT_PUBLIC_API_BASE ?? "").replace(/\/$/, "");

function apiUrl(path: string): string {
  return `${API_BASE}${path}`;
}

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export async function fetcher<T>(url: string): Promise<T> {
  const res = await fetch(apiUrl(url));
  if (!res.ok) {
    let msg = `HTTP ${res.status}`;
    try {
      const body = (await res.json()) as { error?: string };
      if (body.error) msg = body.error;
    } catch {
      // ignore
    }
    throw new ApiError(res.status, msg);
  }
  return (await res.json()) as T;
}

async function postJson<T>(url: string, body: unknown): Promise<T> {
  const res = await fetch(apiUrl(url), {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!res.ok) {
    let msg = `HTTP ${res.status}`;
    try {
      const err = (await res.json()) as { error?: string };
      if (err.error) msg = err.error;
    } catch {
      // ignore
    }
    throw new ApiError(res.status, msg);
  }
  return (await res.json()) as T;
}

export function useStats() {
  return useSWR<StatsResponse>("/api/stats", fetcher, {
    refreshInterval: 1000,
    keepPreviousData: true,
  });
}

export function useHistory() {
  return useSWR<HistoryResponse>("/api/stats/history", fetcher, {
    refreshInterval: 3000,
    keepPreviousData: true,
  });
}

export function useTenants() {
  return useSWR<TenantsResponse>("/api/tenants", fetcher, {
    refreshInterval: 1000,
    keepPreviousData: true,
  });
}

export function useAgents(params: {
  tenant?: string;
  status?: string;
  limit?: number;
  offset?: number;
}) {
  const sp = new URLSearchParams();
  if (params.tenant) sp.set("tenant", params.tenant);
  if (params.status) sp.set("status", params.status);
  sp.set("limit", String(params.limit ?? 50));
  sp.set("offset", String(params.offset ?? 0));
  return useSWR<AgentsResponse>(`/api/agents?${sp.toString()}`, fetcher, {
    refreshInterval: 2000,
    keepPreviousData: true,
  });
}

export function useAgent(id: string | number | undefined) {
  return useSWR<AgentDetailResponse>(
    id !== undefined ? `/api/agents/${id}` : null,
    fetcher,
    {
      refreshInterval: (data) => {
        if (!data) return 1000;
        return data.agent.status === "done" || data.agent.status === "failed"
          ? 0
          : 1000;
      },
      keepPreviousData: true,
    }
  );
}

export function useInbox() {
  return useSWR<InboxResponse>("/api/inbox", fetcher, {
    refreshInterval: 1000,
    keepPreviousData: true,
  });
}

export function useBackend() {
  return useSWR<BackendStatus>("/api/backend", fetcher, {
    refreshInterval: 2000,
    keepPreviousData: true,
  });
}

export async function launchAgents(req: {
  tenant: string;
  count: number;
  goal?: string;
}): Promise<LaunchResponse> {
  return postJson<LaunchResponse>("/api/agents/launch", req);
}

export async function setBackendMode(
  mode: BackendMode
): Promise<{ mode: BackendMode }> {
  return postJson<{ mode: BackendMode }>("/api/backend/mode", { mode });
}

export async function completeToolCall(
  id: number,
  result: string
): Promise<{ ok: boolean }> {
  return postJson<{ ok: boolean }>(`/api/tool-calls/${id}/complete`, { result });
}
