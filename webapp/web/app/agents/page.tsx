"use client";

import { useState } from "react";
import { AgentsTable } from "@/components/AgentsTable";
import { useAgents } from "@/lib/api";

const PAGE_SIZE = 50;

export default function AgentsPage() {
  const [tenant, setTenant] = useState("");
  const [status, setStatus] = useState("");
  const [page, setPage] = useState(0);

  const { data, error, isLoading } = useAgents({
    tenant: tenant.trim() || undefined,
    status: status || undefined,
    limit: PAGE_SIZE,
    offset: page * PAGE_SIZE,
  });

  const agents = data?.agents ?? [];

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h1 className="text-xl font-bold text-slate-900">Agents</h1>
        <div className="flex flex-wrap items-center gap-2">
          <input
            type="text"
            value={tenant}
            onChange={(e) => {
              setTenant(e.target.value);
              setPage(0);
            }}
            placeholder="Filter tenant..."
            className="w-40 rounded-md border border-slate-300 bg-white px-3 py-1.5 text-sm"
          />
          <select
            value={status}
            onChange={(e) => {
              setStatus(e.target.value);
              setPage(0);
            }}
            className="rounded-md border border-slate-300 bg-white px-3 py-1.5 text-sm"
          >
            <option value="">All statuses</option>
            <option value="ready">ready</option>
            <option value="thinking">thinking</option>
            <option value="waiting">waiting</option>
            <option value="done">done</option>
            <option value="failed">failed</option>
          </select>
        </div>
      </div>

      {error && (
        <div className="rounded-md border border-red-200 bg-red-50 px-4 py-2 text-sm text-red-700">
          API unreachable: {error.message}
        </div>
      )}

      {isLoading && !data ? (
        <div className="h-64 animate-pulse rounded-lg bg-slate-200" />
      ) : (
        <AgentsTable agents={agents} />
      )}

      <div className="flex items-center justify-between text-sm text-slate-600">
        <span>Page {page + 1}</span>
        <div className="flex gap-2">
          <button
            type="button"
            disabled={page === 0}
            onClick={() => setPage((p) => Math.max(0, p - 1))}
            className="rounded-md border border-slate-300 bg-white px-3 py-1 disabled:opacity-40"
          >
            Prev
          </button>
          <button
            type="button"
            disabled={agents.length < PAGE_SIZE}
            onClick={() => setPage((p) => p + 1)}
            className="rounded-md border border-slate-300 bg-white px-3 py-1 disabled:opacity-40"
          >
            Next
          </button>
        </div>
      </div>
    </div>
  );
}
