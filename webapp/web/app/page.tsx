"use client";

import { useState } from "react";
import { ActivityChart } from "@/components/ActivityChart";
import { BackendSwitch } from "@/components/BackendSwitch";
import { LaunchPanel } from "@/components/LaunchPanel";
import { StatCard } from "@/components/StatCard";
import { TenantTable } from "@/components/TenantTable";
import {
  launchAgents,
  useHistory,
  useStats,
  useTenants,
} from "@/lib/api";

export default function DashboardPage() {
  const { data: statsRes, error: statsErr, mutate: mutateStats } = useStats();
  const { data: historyRes } = useHistory();
  const { data: tenantsRes, mutate: mutateTenants } = useTenants();
  const [ctaBusy, setCtaBusy] = useState(false);
  const [ctaError, setCtaError] = useState<string | null>(null);

  const stats = statsRes?.stats;
  const points = historyRes?.points ?? [];
  const tenants = tenantsRes?.tenants ?? [];

  async function launch500() {
    setCtaError(null);
    setCtaBusy(true);
    try {
      await launchAgents({ tenant: "demo", count: 500 });
      await Promise.all([mutateStats(), mutateTenants()]);
    } catch (err) {
      setCtaError(err instanceof Error ? err.message : "Launch failed");
    } finally {
      setCtaBusy(false);
    }
  }

  return (
    <div className="space-y-6">
      {statsErr && (
        <div className="rounded-md border border-red-200 bg-red-50 px-4 py-2 text-sm text-red-700">
          API unreachable: {statsErr.message}
        </div>
      )}

      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h1 className="text-xl font-bold text-slate-900">Dashboard</h1>
          {stats ? (
            <>
              <div className="mt-2 flex flex-wrap items-baseline gap-8">
                <div>
                  <span className="text-sm text-slate-500">Agents alive: </span>
                  <span className="text-3xl font-bold tabular-nums text-slate-900">
                    {stats.total}
                  </span>
                </div>
                <div>
                  <span className="text-sm text-slate-500">
                    On the LLM now:{" "}
                  </span>
                  <span className="text-3xl font-bold tabular-nums text-blue-700">
                    {stats.thinking} / {stats.max_in_flight_llm}
                  </span>
                </div>
              </div>
              <p className="mt-1 text-sm text-violet-700">
                {stats.waiting} sleeping with no resources held
              </p>
            </>
          ) : (
            <div className="mt-2 h-14 w-80 animate-pulse rounded bg-slate-200" />
          )}
        </div>
        <BackendSwitch />
      </div>

      {!stats ? (
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-6">
          {Array.from({ length: 6 }).map((_, i) => (
            <div
              key={i}
              className="h-20 animate-pulse rounded-lg bg-slate-200"
            />
          ))}
        </div>
      ) : stats.total === 0 ? (
        <div className="rounded-lg border border-dashed border-slate-300 bg-white p-10 text-center">
          <h2 className="text-lg font-semibold text-slate-800">
            Nothing running yet
          </h2>
          <p className="mt-1 text-sm text-slate-500">
            Launch a batch of agents to watch them flow through ready, thinking,
            and waiting while LLM concurrency stays capped.
          </p>
          <button
            type="button"
            disabled={ctaBusy}
            onClick={launch500}
            className="mt-4 rounded-md bg-slate-900 px-5 py-2.5 text-sm font-semibold text-white hover:bg-slate-800 disabled:opacity-50"
          >
            {ctaBusy ? "Launching..." : "Launch 500 agents"}
          </button>
          {ctaError && (
            <p className="mt-2 text-xs text-red-600">{ctaError}</p>
          )}
        </div>
      ) : (
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-6">
          <StatCard label="Ready" value={stats.ready} accent="amber" />
          <StatCard label="Thinking" value={stats.thinking} accent="blue" />
          <StatCard label="Waiting" value={stats.waiting} accent="violet" />
          <StatCard label="Done" value={stats.done} accent="green" />
          <StatCard label="Failed" value={stats.failed} accent="red" />
          <StatCard
            label="Pending tools"
            value={stats.pending_tool_calls}
            accent="slate"
          />
        </div>
      )}

      <LaunchPanel
        onLaunched={() => {
          void mutateStats();
          void mutateTenants();
        }}
      />

      <ActivityChart points={points} />

      <TenantTable tenants={tenants} />
    </div>
  );
}
