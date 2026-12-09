"use client";

import { useState } from "react";
import { launchAgents, useBackend } from "@/lib/api";

const PRESETS = [10, 100, 500, 1000, 5000];

export function LaunchPanel({ onLaunched }: { onLaunched?: () => void }) {
  const { data: backend } = useBackend();
  const [tenant, setTenant] = useState("demo");
  const [count, setCount] = useState<number>(100);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const isGpu = backend?.mode === "gpu";
  const maxLaunch = backend?.max_launch ?? (isGpu ? 100 : 5000);
  const visiblePresets = PRESETS.filter((p) => p <= maxLaunch);

  async function runLaunch(t: string, c: number) {
    setError(null);
    setBusy(true);
    try {
      await launchAgents({ tenant: t, count: c });
      onLaunched?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Launch failed");
    } finally {
      setBusy(false);
    }
  }

  async function handleFairnessDemo() {
    setError(null);
    setBusy(true);
    try {
      await launchAgents({ tenant: "big", count: Math.min(2000, maxLaunch) });
      await launchAgents({ tenant: "small", count: Math.min(20, maxLaunch) });
      onLaunched?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Fairness demo failed");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="rounded-lg border border-slate-200 bg-white p-4 shadow-sm">
      <div className="flex flex-wrap items-end gap-3">
        <div>
          <label className="block text-xs font-medium text-slate-600">
            Tenant
          </label>
          <input
            type="text"
            value={tenant}
            onChange={(e) => setTenant(e.target.value)}
            className="mt-1 w-36 rounded-md border border-slate-300 px-2.5 py-1.5 text-sm"
            placeholder="demo"
          />
        </div>

        <div>
          <label className="block text-xs font-medium text-slate-600">
            Count
          </label>
          <div className="mt-1 flex flex-wrap items-center gap-1.5">
            {visiblePresets.map((p) => (
              <button
                key={p}
                type="button"
                onClick={() => setCount(p)}
                className={`rounded-md border px-2.5 py-1.5 text-xs font-medium ${
                  count === p
                    ? "border-slate-900 bg-slate-900 text-white"
                    : "border-slate-300 bg-white text-slate-700 hover:bg-slate-50"
                }`}
              >
                {p}
              </button>
            ))}
            <input
              type="number"
              min={1}
              max={maxLaunch}
              value={count}
              onChange={(e) => setCount(Number(e.target.value))}
              className="w-24 rounded-md border border-slate-300 px-2.5 py-1.5 text-sm tabular-nums"
            />
          </div>
        </div>

        <button
          type="button"
          disabled={busy}
          onClick={() => runLaunch(tenant, count)}
          className="rounded-md bg-slate-900 px-4 py-1.5 text-sm font-medium text-white hover:bg-slate-800 disabled:opacity-50"
        >
          {busy ? "Launching..." : "Launch"}
        </button>

        {!isGpu && (
          <button
            type="button"
            disabled={busy}
            onClick={handleFairnessDemo}
            className="rounded-md border border-slate-300 bg-white px-4 py-1.5 text-sm font-medium text-slate-700 hover:bg-slate-50 disabled:opacity-50"
          >
            Fairness demo
          </button>
        )}
      </div>

      {isGpu && (
        <div className="mt-2 rounded bg-amber-50 px-3 py-1.5 text-xs text-amber-800">
          GPU mode active: launching sends real requests to the configured model (max {maxLaunch} per request).
        </div>
      )}

      {error && (
        <div className="mt-2 rounded bg-red-50 px-3 py-1.5 text-xs text-red-700">
          {error}
        </div>
      )}
    </div>
  );
}
