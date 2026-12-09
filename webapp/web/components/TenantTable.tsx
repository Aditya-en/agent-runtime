"use client";

import type { TenantStats } from "@/lib/types";

export function TenantTable({ tenants }: { tenants: TenantStats[] }) {
  if (tenants.length === 0) return null;

  return (
    <div className="rounded-lg border border-slate-200 bg-white p-4 shadow-sm">
      <h3 className="mb-3 text-sm font-semibold text-slate-800">
        Tenants (Round-Robin Fairness)
      </h3>
      <div className="overflow-x-auto">
        <table className="w-full text-left text-sm">
          <thead>
            <tr className="border-b border-slate-200 text-xs uppercase text-slate-500">
              <th className="py-2 pr-4">Tenant</th>
              <th className="py-2 pr-4 w-1/3">Progress</th>
              <th className="py-2 pr-3 text-right text-amber-700">Ready</th>
              <th className="py-2 pr-3 text-right text-blue-700">Thinking</th>
              <th className="py-2 pr-3 text-right text-violet-700">Waiting</th>
              <th className="py-2 pr-3 text-right text-green-700">Done</th>
              <th className="py-2 text-right text-red-700">Failed</th>
            </tr>
          </thead>
          <tbody>
            {tenants.map((t) => {
              const total =
                t.ready + t.thinking + t.waiting + t.done + t.failed || 1;
              const pct = (n: number) => `${((n / total) * 100).toFixed(2)}%`;
              return (
                <tr key={t.tenant_id} className="border-b border-slate-100">
                  <td className="py-2 pr-4 font-medium text-slate-900">
                    {t.tenant_id}
                  </td>
                  <td className="py-2 pr-4">
                    <div className="flex h-3 w-full overflow-hidden rounded-full bg-slate-100">
                      <div
                        style={{ width: pct(t.done) }}
                        className="bg-green-500"
                        title={`done: ${t.done}`}
                      />
                      <div
                        style={{ width: pct(t.thinking) }}
                        className="bg-blue-500"
                        title={`thinking: ${t.thinking}`}
                      />
                      <div
                        style={{ width: pct(t.waiting) }}
                        className="bg-violet-500"
                        title={`waiting: ${t.waiting}`}
                      />
                      <div
                        style={{ width: pct(t.ready) }}
                        className="bg-amber-400"
                        title={`ready: ${t.ready}`}
                      />
                      <div
                        style={{ width: pct(t.failed) }}
                        className="bg-red-500"
                        title={`failed: ${t.failed}`}
                      />
                    </div>
                  </td>
                  <td className="py-2 pr-3 text-right tabular-nums">
                    {t.ready}
                  </td>
                  <td className="py-2 pr-3 text-right tabular-nums">
                    {t.thinking}
                  </td>
                  <td className="py-2 pr-3 text-right tabular-nums">
                    {t.waiting}
                  </td>
                  <td className="py-2 pr-3 text-right tabular-nums">
                    {t.done}
                  </td>
                  <td className="py-2 text-right tabular-nums">{t.failed}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}
