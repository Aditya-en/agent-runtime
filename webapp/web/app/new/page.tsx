"use client";

import { useRouter } from "next/navigation";
import { useState } from "react";
import { launchAgents, useBackend } from "@/lib/api";

const EXAMPLES = [
  "Watch https://example.com and tell me when its title changes; check every 30 seconds",
  "Fetch https://example.com and summarize it in one sentence",
  "Ask me what my favorite color is, then say it back to me in a poem",
];

export default function NewAgentPage() {
  const router = useRouter();
  const { data: backend } = useBackend();
  const [tenant, setTenant] = useState("demo");
  const [goal, setGoal] = useState(EXAMPLES[1]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    setError(null);
    setBusy(true);
    try {
      const res = await launchAgents({ tenant, count: 1, goal });
      if (res.first_id !== null) {
        router.push(`/agent?id=${res.first_id}`);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to launch agent");
      setBusy(false);
    }
  }

  return (
    <div className="mx-auto max-w-2xl space-y-6">
      <h1 className="text-xl font-bold text-slate-900">New Agent</h1>

      {backend?.mode === "mock" && (
        <div className="rounded-md border border-amber-200 bg-amber-50 px-4 py-2.5 text-sm text-amber-800">
          Mock mode ignores your goal and runs a simulated agent.
        </div>
      )}

      <form
        onSubmit={handleSubmit}
        className="space-y-4 rounded-lg border border-slate-200 bg-white p-5 shadow-sm"
      >
        <div>
          <label className="block text-sm font-medium text-slate-700">
            Tenant
          </label>
          <input
            type="text"
            value={tenant}
            onChange={(e) => setTenant(e.target.value)}
            className="mt-1 w-48 rounded-md border border-slate-300 px-3 py-1.5 text-sm"
            required
          />
        </div>

        <div>
          <label className="block text-sm font-medium text-slate-700">
            Goal
          </label>
          <textarea
            rows={4}
            maxLength={2000}
            value={goal}
            onChange={(e) => setGoal(e.target.value)}
            className="mt-1 w-full rounded-md border border-slate-300 px-3 py-2 text-sm"
          />
          <div className="mt-1 text-right text-xs text-slate-400">
            {goal.length} / 2000
          </div>
        </div>

        <div className="space-y-1.5">
          <div className="text-xs font-medium text-slate-500">Examples</div>
          <div className="flex flex-col gap-1.5">
            {EXAMPLES.map((ex) => (
              <button
                key={ex}
                type="button"
                onClick={() => setGoal(ex)}
                className="rounded-md border border-slate-200 bg-slate-50 px-3 py-1.5 text-left text-xs text-slate-700 hover:bg-slate-100"
              >
                {ex}
              </button>
            ))}
          </div>
        </div>

        {error && (
          <div className="rounded bg-red-50 px-3 py-2 text-sm text-red-700">
            {error}
          </div>
        )}

        <button
          type="submit"
          disabled={busy}
          className="rounded-md bg-slate-900 px-5 py-2 text-sm font-medium text-white hover:bg-slate-800 disabled:opacity-50"
        >
          {busy ? "Creating..." : "Create agent"}
        </button>
      </form>
    </div>
  );
}
