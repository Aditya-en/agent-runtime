# Agent Runtime

## Problem

LLM inference providers enforce strict concurrency limits, yet autonomous agents spend most of their wall-clock lifetime waiting on external tools, timers, or human input. Holding a thread, async task, or inference slot per active agent tightly couples the number of alive agents to the LLM concurrency cap.

## Architecture

```
Browser
  |  (same-origin /api/*)
Next.js frontend (webapp/web)  --rewrite-->  Rust server (webapp/server, axum)
                                                 |-- agent-runtime (core/), SQLite file
                                                 |-- SwitchableLlm: Mock | OpenAI-compatible
                                                 `-- DemoTools: fetch_url, ask_human + mock tools
```

## How the Runtime Works

- **Agents are rows:** A waiting ("sleeping") agent is just rows in SQLite—it holds no thread, no Tokio task, no memory, and no LLM slot.
- **Bounded LLM concurrency:** A Tokio semaphore caps how many agents are in `thinking` at once (`max_in_flight_llm`).
- **Atomic tool completion:** When a tool finishes, `complete_tool_call` updates the tool row in one `BEGIN IMMEDIATE` transaction. Only when the last pending tool call for that turn completes are all tool-result messages inserted in `idx` order and the agent transitioned back to `ready`.
- **Two-level tenant round-robin:** The scheduler rotates across tenants lexicographically (`claim_next_ready`) so a tenant with thousands of ready agents cannot starve a smaller tenant.
- **Crash recovery:** On startup, `thinking` agents are reset to `ready`, and interrupted pending tool calls are either re-dispatched (if `is_idempotent`) or failed with `"outcome unknown after restart"`.

## Running Locally

### Core tests

```sh
cargo test --manifest-path core/Cargo.toml
cargo clippy --all-targets --manifest-path core/Cargo.toml -- -D warnings
```

### Scale test (5,000 agents, 32 LLM slots)

```sh
cargo test --release --manifest-path core/Cargo.toml scale_decoupling -- --ignored --nocapture
```

Observed output:

```text
scale_decoupling: peak_waiting=336, elapsed=10.3755787s, avg_llm_latency_ms=8.42
```

### Backend server

```sh
cargo test --manifest-path webapp/server/Cargo.toml
cargo run --manifest-path webapp/server/Cargo.toml
```

### Frontend

```sh
cd webapp/web
npm install
npm run dev
```

Open `http://localhost:3000`.

## Design Decisions & Trade-offs

- **SQLite (`rusqlite` bundled + single `Mutex<Connection>`):** Serialized `BEGIN IMMEDIATE` transactions via `spawn_blocking` eliminate lock contention and row-locking complexity (`FOR UPDATE SKIP LOCKED` is unnecessary) at the cost of being single-node.
- **Polling (SWR 1 s / 2 s) instead of WebSockets/SSE:** Keeps the server stateless across connections and trivial to proxy through Next.js rewrites.
- **Why not Temporal:** Temporal is a general-purpose distributed workflow engine with multi-service operational overhead. This crate is an embeddable, single-binary runtime tailored specifically to decoupling LLM concurrency from agent count.

## Limitations

- Single-node only (no horizontal scaling or distributed workers).
- No authentication, user accounts, or billing.
- No history truncation, summarization, or KV-cache-aware scheduling.
- Metrics history is kept in memory (lost on restart).

## Live URL

- Local development: `http://localhost:3000` (configure `BACKEND_URL` in production for Vercel/EC2 deployment).
