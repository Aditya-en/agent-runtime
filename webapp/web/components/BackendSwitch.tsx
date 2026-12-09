"use client";

import { useState } from "react";
import { setBackendMode, useBackend } from "@/lib/api";
import type { BackendMode } from "@/lib/types";

export function BackendSwitch() {
  const { data, mutate } = useBackend();
  const [error, setError] = useState<string | null>(null);
  const [switching, setSwitching] = useState(false);

  const mode = data?.mode ?? "mock";
  const configured = data?.real_configured ?? false;
  const healthy = data?.real_healthy ?? null;

  async function handleSelect(next: BackendMode) {
    if (next === mode || switching) return;
    setError(null);
    setSwitching(true);
    try {
      await setBackendMode(next);
      await mutate();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Switch failed");
    } finally {
      setSwitching(false);
    }
  }

  return (
    <div className="flex flex-col items-end gap-1">
      <div className="flex items-center gap-2 rounded-lg border border-slate-200 bg-white p-1 text-sm">
        <button
          type="button"
          onClick={() => handleSelect("mock")}
          disabled={switching}
          className={`rounded-md px-3 py-1 font-medium transition ${
            mode === "mock"
              ? "bg-slate-900 text-white"
              : "text-slate-600 hover:bg-slate-100"
          }`}
        >
          Mock
        </button>
        <button
          type="button"
          onClick={() => handleSelect("gpu")}
          disabled={!configured || switching}
          title={configured ? data?.model ?? "GPU" : "not configured"}
          className={`flex items-center gap-1.5 rounded-md px-3 py-1 font-medium transition ${
            mode === "gpu"
              ? "bg-slate-900 text-white"
              : configured
                ? "text-slate-600 hover:bg-slate-100"
                : "cursor-not-allowed text-slate-400"
          }`}
        >
          <span
            className={`h-2 w-2 rounded-full ${
              !configured
                ? "bg-slate-300"
                : healthy
                  ? "bg-green-500"
                  : "bg-red-500"
            }`}
          />
          GPU {!configured && <span className="text-xs">(not configured)</span>}
        </button>
      </div>
      {error && <div className="text-xs text-red-600">{error}</div>}
    </div>
  );
}
