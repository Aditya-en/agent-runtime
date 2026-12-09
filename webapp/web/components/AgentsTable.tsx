"use client";

import Link from "next/link";
import type { AgentInfo } from "@/lib/types";
import { StatusBadge } from "./StatusBadge";

function relativeTime(ms: number): string {
  const secs = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (secs < 60) return `${secs}s ago`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  return `${hrs}h ago`;
}

export function AgentsTable({ agents }: { agents: AgentInfo[] }) {
  return (
    <div className="overflow-x-auto rounded-lg border border-slate-200 bg-white shadow-sm">
      <table className="w-full text-left text-sm">
        <thead>
          <tr className="border-b border-slate-200 bg-slate-50 text-xs uppercase text-slate-500">
            <th className="px-4 py-2.5">ID</th>
            <th className="px-4 py-2.5">Tenant</th>
            <th className="px-4 py-2.5">Status</th>
            <th className="px-4 py-2.5 text-right">Turns</th>
            <th className="px-4 py-2.5 text-right">Retries</th>
            <th className="px-4 py-2.5">Created</th>
            <th className="px-4 py-2.5">Error</th>
          </tr>
        </thead>
        <tbody>
          {agents.length === 0 ? (
            <tr>
              <td
                colSpan={7}
                className="px-4 py-8 text-center text-slate-500"
              >
                No agents found.
              </td>
            </tr>
          ) : (
            agents.map((a) => (
              <tr
                key={a.id}
                className="border-b border-slate-100 hover:bg-slate-50"
              >
                <td className="px-4 py-2 font-mono">
                  <Link
                    href={`/agent?id=${a.id}`}
                    className="text-blue-600 hover:underline"
                  >
                    #{a.id}
                  </Link>
                </td>
                <td className="px-4 py-2 text-slate-800">{a.tenant_id}</td>
                <td className="px-4 py-2">
                  <StatusBadge status={a.status} />
                </td>
                <td className="px-4 py-2 text-right tabular-nums">{a.turns}</td>
                <td className="px-4 py-2 text-right tabular-nums">
                  {a.retry_count}
                </td>
                <td className="px-4 py-2 text-slate-500">
                  {relativeTime(a.created_at)}
                </td>
                <td className="max-w-xs truncate px-4 py-2 text-xs text-red-600">
                  {a.error ?? ""}
                </td>
              </tr>
            ))
          )}
        </tbody>
      </table>
    </div>
  );
}
