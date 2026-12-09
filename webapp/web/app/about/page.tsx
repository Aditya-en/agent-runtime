export default function AboutPage() {
  return (
    <div className="mx-auto max-w-3xl space-y-6 rounded-lg border border-slate-200 bg-white p-6 shadow-sm">
      <h1 className="text-2xl font-bold text-slate-900">About Agent Runtime</h1>

      <section className="space-y-2">
        <h2 className="text-lg font-semibold text-slate-800">The Problem</h2>
        <p className="text-sm leading-relaxed text-slate-600">
          LLM providers enforce strict concurrency limits, yet autonomous agents
          spend most of their wall-clock lifetime waiting on tools, timers, or
          human input. Holding a thread, task, or inference slot per alive agent
          caps how many agents can run at once.
        </p>
      </section>

      <section className="space-y-2">
        <h2 className="text-lg font-semibold text-slate-800">How It Works</h2>
        <ul className="list-disc space-y-1.5 pl-5 text-sm text-slate-600">
          <li>
            <strong>Agents are rows:</strong> A sleeping agent is just rows in
            SQLite—no thread, no async task, no LLM slot.
          </li>
          <li>
            <strong>Bounded LLM concurrency:</strong> A semaphore caps how many
            agents are in the <code>thinking</code> state at once.
          </li>
          <li>
            <strong>Two-level tenant round-robin:</strong> The scheduler rotates
            across tenants so a large batch in one tenant cannot starve smaller
            tenants.
          </li>
          <li>
            <strong>Crash recovery:</strong> On restart, interrupted{" "}
            <code>thinking</code> agents return to <code>ready</code>, and
            pending tool calls are either re-dispatched (if idempotent) or
            marked failed.
          </li>
        </ul>
      </section>

      <section className="space-y-2">
        <h2 className="text-lg font-semibold text-slate-800">
          Scale Test Numbers
        </h2>
        <p className="text-sm text-slate-600">
          5,000 agents across 5 tenants with{" "}
          <code>max_in_flight_llm = 32</code> (<code>cargo test --release scale_decoupling</code>):
        </p>
        <ul className="list-disc space-y-1 pl-5 font-mono text-sm text-slate-700">
          <li>peak_waiting: 336 (more than 10x the LLM slot cap)</li>
          <li>elapsed: 10.38s</li>
          <li>avg_llm_latency_ms: 8.42 ms</li>
          <li>failed: 0 / 5,000</li>
        </ul>
      </section>

      <section className="space-y-2">
        <h2 className="text-lg font-semibold text-slate-800">
          What This Is Not
        </h2>
        <ul className="list-disc space-y-1 pl-5 text-sm text-slate-600">
          <li>Not a replacement for Temporal or distributed workflow engines.</li>
          <li>Single-node SQLite only (no multi-node clustering).</li>
          <li>No authentication, multi-user accounts, or billing.</li>
          <li>No KV-cache or prefix-cache-aware scheduling.</li>
        </ul>
      </section>
    </div>
  );
}
