# Webapp: Implementation Spec

This document specifies everything built on top of the finished `core/` crate (`agent-runtime`). Implement exactly what is written. Do not add features, services, or dependencies that are not listed. The result must be small enough for a human to explain line by line.

## 1. Goal

A public web app that demonstrates the runtime's claim: **many more agents can be alive than can be on the LLM at once.** A visitor opens the live URL, clicks "Launch 500 agents", and watches them flow between `ready`, `thinking` and `waiting` on a live dashboard, while the number on the LLM stays at or below the cap. They can also create a real agent (backed by an OpenAI-compatible model such as vLLM) and interact with it.

## 2. Architecture

```
Browser
  |  (same-origin /api/*)
Next.js frontend (webapp/web)  --rewrite-->  Rust server (webapp/server, axum)
                                                 |-- agent-runtime (core/), SQLite file
                                                 |-- SwitchableLlm: Mock  |  OpenAI-compatible (vLLM on RunPod)
                                                 `-- DemoTools: fetch_url, ask_human (real) + mock tools
```

- The browser only talks to Next.js. `next.config.ts` rewrites `/api/:path*` to `${BACKEND_URL}/api/:path*`. No CORS code anywhere.
- The Rust server is one long-lived process holding one `Runtime`.
- The frontend uses **polling** (SWR, 1 s interval). No websockets or SSE.

### Repository layout

```
repo/
  core/                       # exists; receives the small changes in section 3
  webapp/
    server/
      Cargo.toml              # crate "agent-server", depends on agent-runtime = { path = "../../core" }
      src/main.rs             # config from env, state, router, startup
      src/api.rs              # handlers + request/response types
      src/backend.rs          # SwitchableLlm, DemoTools, tool schemas, system prompt, URL guard
      src/sampler.rs          # 1 s stats history ring buffer
      tests/api.rs
    web/                      # Next.js app, section 8
  README.md                   # section 11
```

## 3. Required changes to `core/` (do these first)

Small, with tests. Do not change any existing behavior.

1. **Serialization.** Add `serde::Serialize` derives to the public data types: `Status`, `Role`, `ToolCall`, `Message`, `AgentInfo`, `ToolCallInfo`, `Stats`. `Status` and `Role` serialize as lowercase strings (`#[serde(rename_all = "lowercase")]`). In `Message`, skip `tool_calls` when empty and `tool_call_id` when `None`. `ToolCall.args` stays a JSON value.
2. **`Runtime::list_tool_calls(status: Option<&str>, name: Option<&str>, limit: u32) -> Result<Vec<ToolCallInfo>>`** returns tool calls matching the optional filters, `ORDER BY id`, limited. Test: create agents whose tool is `Deferred`; listing `status="pending", name="ask_human"` returns them; after `complete_tool_call` they are no longer returned.
3. **`Runtime::tenant_stats() -> Result<Vec<TenantStats>>`** with `TenantStats { tenant_id: String, ready: u64, thinking: u64, waiting: u64, done: u64, failed: u64 }` (Serialize), one `GROUP BY tenant_id, status` query folded into one struct per tenant, sorted by `tenant_id`. Test: agents in 3 tenants in different states give the expected counts.

`cargo test` and `cargo clippy -- -D warnings` must still pass in `core/`.

## 4. Server configuration (environment variables)

Read once at startup in `main.rs` into a `Settings` struct. All optional unless marked.

| Variable | Default | Meaning |
|---|---|---|
| `PORT` | `8080` | listen port, bind `0.0.0.0` |
| `DB_PATH` | `./data/runtime.db` | SQLite file; create parent dir if missing |
| `MAX_IN_FLIGHT_LLM` | `16` | runtime cap |
| `MAX_TURNS` | `30` | `Config.max_turns` |
| `MAX_TOTAL_AGENTS` | `20000` | refuse launches that would exceed this total |
| `MAX_LAUNCH` | `5000` | per-request limit in mock mode |
| `MAX_LAUNCH_REAL` | `100` | per-request limit in real mode |
| `MOCK_LLM_LATENCY_MS` | `300,1200` | min,max |
| `MOCK_TOOL_MS` | `1000,6000` | min,max |
| `MOCK_SLEEP_SECS` | `1,4` | min,max |
| `OPENAI_BASE_URL` | unset | e.g. `https://xyz-8000.proxy.runpod.net/v1`. Unset means real mode unavailable |
| `OPENAI_API_KEY` | unset | optional bearer key |
| `OPENAI_MODEL` | unset | required when `OPENAI_BASE_URL` is set |
| `ADMIN_TOKEN` | unset | required for `/api/admin/reset`; unset disables that endpoint |

Runtime `Config` used by the server: `max_in_flight_llm = MAX_IN_FLIGHT_LLM`, `max_turns = MAX_TURNS`, `max_retries = 5`, `retry_backoff_ms = 2000`, everything else default.

Mock configs: `MockLlmConfig { latency_ms: MOCK_LLM_LATENCY_MS, tool_call_prob: 0.85, max_tool_rounds: 3, max_parallel_calls: 3, tool_names: ["search","fetch","sleep"], sleep_secs: MOCK_SLEEP_SECS, error_prob: 0.0, seed: None }`, `MockToolsConfig { duration_ms: MOCK_TOOL_MS, fail_prob: 0.02, seed: None }`.

## 5. Backend components (`backend.rs`)

### 5.1 `SwitchableLlm`

Implements `LlmBackend`. Holds `Arc<MockLlm>`, `Option<Arc<OpenAiBackend>>`, and an `AtomicBool` `use_real`.

- `complete()` reads the flag on every call and delegates. Switching affects only subsequent calls; in-flight calls finish on the backend they started on.
- `set_real(true)` is only allowed if the OpenAI backend is configured **and** a health check just succeeded (section 5.4); otherwise return an error and keep the flag unchanged.
- `mode() -> "mock" | "gpu"`.
- The OpenAI backend is built with `OpenAiBackend::new(base_url, api_key, model, tool_schemas())`.

### 5.2 `DemoTools`

Implements `ToolExecutor`. Holds a `MockTools` and a `reqwest::Client` (timeout 10 s, `redirect(Policy::none())`).

| Tool | Behavior | Idempotent |
|---|---|---|
| `fetch_url` `{ "url": string }` | validate with the URL guard (5.3), GET, read at most 64 KB of the body, return the first 4000 characters of text as `Done`. Non-2xx returns `Err("HTTP <status>")` | true |
| `ask_human` `{ "question": string }` | return `Deferred` immediately. The question is later answered through the API (section 7) | false |
| anything else (`search`, `fetch`, ...) | delegate to `MockTools::run` | true |

`SLEEP_TOOL` is handled by the runtime and never reaches the executor.

### 5.3 URL guard (public site, so this is mandatory)

`fetch_url` must reject: schemes other than `http`/`https`; URLs with credentials; hosts that resolve (use `tokio::net::lookup_host`, check **every** returned address) to loopback, private (10/8, 172.16/12, 192.168/16), link-local (169.254/16, including the cloud metadata address), unspecified, multicast, or IPv6 equivalents (`::1`, `fc00::/7`, `fe80::/10`). Redirects are disabled, so redirect responses are simply returned as non-2xx errors. Return `Err("blocked url")` on rejection. Put the IP classification in a pure function `is_blocked_ip(IpAddr) -> bool` so it is unit-testable.

### 5.4 Health check

`GET {OPENAI_BASE_URL}/models` with a 3 s timeout (send the bearer key if set). Healthy means a 2xx. Cache the result for 5 s. Used by `GET /api/backend` and by the mode switch.

### 5.5 Tool schemas and system prompt

`tool_schemas()` returns three OpenAI-format function tool objects:

- `sleep`: "Wait for the given number of seconds, then continue." Parameters `{ seconds: number }`, required.
- `fetch_url`: "Fetch a web page and return its text (truncated)." Parameters `{ url: string }`, required.
- `ask_human`: "Ask the human operator a question and wait for the answer." Parameters `{ question: string }`, required.

`SYSTEM_PROMPT` (constant, used for every agent created through the API):

```
You are an autonomous agent running inside a scheduler. Tools: fetch_url(url), sleep(seconds), ask_human(question).
Work toward the user's goal. To wait for something to change, call sleep instead of looping. Ask the human only when you truly need information.
When the goal is complete, reply with a short final answer and no tool calls. Be brief.
```

## 6. Sampler (`sampler.rs`)

A tokio task started in `main`. Every 1 s it calls `runtime.stats()` and pushes a `HistoryPoint` into a `VecDeque` capped at 600 entries (shared as `Arc<Mutex<VecDeque<HistoryPoint>>>`). Rates are computed from the previous sample's totals divided by the elapsed seconds.

```json
{ "t": 1765290000000, "ready": 12, "thinking": 16, "waiting": 4100, "done": 300, "failed": 2,
  "pending_tool_calls": 4300, "in_flight_llm": 16, "llm_calls_per_sec": 31.5, "tokens_per_sec": 5400.0 }
```

`tokens_per_sec` = delta of `prompt_tokens_total + completion_tokens_total`. Lost on restart; that is fine. `POST /api/admin/reset` clears it.

## 7. HTTP API (`api.rs`, axum 0.7)

Pin `axum = "0.7"` (path syntax is `/:id`). Other crates: `tokio` (full), `serde`, `serde_json`, `reqwest` (json, rustls-tls, no default features), `tracing`, `tracing-subscriber`, `tower-http` (only `trace`, optional), `anyhow`, `rand`. Dev: `tower` (util), `http-body-util`, `tempfile`. All JSON. Errors are `{ "error": "<message>" }` with status 400 (validation), 404, 409 (state conflict), or 500.

`AppState` (cloneable): `Arc<RwLock<Runtime>>`, `Arc<SwitchableLlm>`, `Arc<DemoTools>`, `Settings`, history buffer, `started_at`. Handlers take a short read lock to clone the `Runtime` (it is `Clone`), then release it.

| Method and path | Request | Response |
|---|---|---|
| `GET /api/health` | | `200 {"ok":true}` |
| `GET /api/stats` | | `{ stats: Stats, mode: "mock"\|"gpu", uptime_secs }` (`Stats` as serialized by core) |
| `GET /api/stats/history` | | `{ points: HistoryPoint[] }` (oldest first) |
| `GET /api/tenants` | | `{ tenants: TenantStats[] }` |
| `GET /api/agents` | query: `tenant?`, `status?`, `limit?` (default 50, max 200), `offset?` | `{ agents: AgentInfo[] }`, newest first is **not** required; use core's id order |
| `GET /api/agents/:id` | | `{ agent: AgentInfo, messages: Message[], tool_calls: ToolCallInfo[] }`; 404 if unknown |
| `POST /api/agents/launch` | `{ tenant: string, count: number, goal?: string }` | `{ launched: number, first_id, last_id }` |
| `GET /api/backend` | | `{ mode, real_configured: bool, real_healthy: bool\|null, model: string\|null }` |
| `POST /api/backend/mode` | `{ mode: "mock"\|"gpu" }` | `{ mode }`; 409 if `gpu` is not configured or fails the health check |
| `GET /api/inbox` | | `{ items: [{ tool_call_id, agent_id, question, created_at }] }` for pending `ask_human` calls (use `list_tool_calls`, limit 200) |
| `POST /api/tool-calls/:id/complete` | `{ result: string }` | `{ ok: true }`; 409 if the call is not pending |
| `POST /api/admin/reset` | header `x-admin-token` | `{ ok: true }`; 403 if missing/wrong, 404 if `ADMIN_TOKEN` unset |

### Launch rules

- `tenant` must match `^[A-Za-z0-9_-]{1,32}$`, else 400.
- `count` must be at least 1 and at most `MAX_LAUNCH` (mock mode) or `MAX_LAUNCH_REAL` (gpu mode), else 400.
- Reject with 409 if `stats.total + count > MAX_TOTAL_AGENTS`.
- `goal` defaults to `"Fetch https://example.com, tell me the page title, then finish."`; trim, limit to 2000 characters. In mock mode the goal is stored but ignored by the mock.
- Calls `runtime.create_agents(tenant, count, SYSTEM_PROMPT, goal)`. Request body limit: 16 KB.

### Complete tool call

Calls `runtime.complete_tool_call(id, Ok(result))`. `result` is limited to 4000 characters. If core returns `false`, respond 409.

### Reset (`/api/admin/reset`)

`stop()` the runtime, drop it, wait 500 ms, delete the DB file and its `-wal` and `-shm` files, open a new `Runtime` on the same path with the same llm/tools/config, `start()` it, swap it into the `RwLock`, and clear the history buffer. Hold the **write** lock for the whole operation.

## 8. Frontend (`webapp/web`)

Next.js (current stable, App Router), TypeScript `strict`, Tailwind CSS, `swr`, `recharts`. No other UI or state libraries. Use client components for everything that polls. In dynamic routes use `useParams()` inside a client component.

`next.config.ts`:

```ts
async rewrites() { return [{ source: "/api/:path*", destination: `${process.env.BACKEND_URL ?? "http://localhost:8080"}/api/:path*` }]; }
```

### Files

```
app/layout.tsx          // top nav: Dashboard, Agents, Inbox (with pending count badge), New agent, About
app/page.tsx            // dashboard
app/agents/page.tsx     // agent list
app/agents/[id]/page.tsx// agent detail
app/inbox/page.tsx
app/new/page.tsx
app/about/page.tsx      // static
components/ StatusBadge, StatCard, LaunchPanel, BackendSwitch, ActivityChart, TenantTable, AgentsTable, MessageTimeline
lib/types.ts            // TypeScript types mirroring the API in section 7
lib/api.ts              // fetcher, SWR hooks (useStats, useHistory, useTenants, useAgents, useAgent, useInbox, useBackend), post helpers
```

Status colors (used everywhere): ready = amber, thinking = blue, waiting = violet, done = green, failed = red.

### Dashboard (`/`) layout, top to bottom

1. **Headline.** Two large numbers side by side: `Agents alive: {total}` and `On the LLM now: {thinking} / {cap}`. Below them, one line: `{waiting} sleeping with no resources held`.
2. **Status cards:** ready, thinking, waiting, done, failed (counts), plus `pending tool calls`.
3. **Empty state.** If `total === 0`, replace the cards area with a call-to-action: "Nothing running yet" and a prominent **Launch 500 agents** button. A visitor must never see a dashboard of zeros without an obvious next step.
4. **Launch panel:** tenant input (default `demo`), preset buttons 10, 100, 500, 1000, 5000 and a custom number input, a **Launch** button. Show server error messages inline. A second button, **Fairness demo**, launches 2000 agents for tenant `big` and then 20 for tenant `small` (two calls). In gpu mode hide presets above `MAX_LAUNCH_REAL` (read the limit from `GET /api/backend`; add `max_launch` to that response) and show a warning that this sends real requests to the GPU.
5. **Activity chart** (recharts, from `/api/stats/history`): stacked area of `ready`, `thinking`, `waiting` over time; a second small chart with `llm_calls_per_sec` and `tokens_per_sec`. Animations off.
6. **Tenant table** (from `/api/tenants`): per tenant, a stacked progress bar of ready/thinking/waiting/done/failed plus the counts. This is what makes round-robin fairness visible (the small tenant finishes while the big one is still running).
7. **Backend switch** in the page header: `Mock` / `GPU` toggle with a health dot. If gpu is not configured, the GPU option is disabled with the text "not configured". If the switch returns 409, show the error and keep the previous mode.

### Agents list (`/agents`)

Filters: tenant (text), status (select). Table columns: id (link), tenant, status badge, turns, retries, created (relative), error. 50 per page with prev/next. Poll every 2 s.

### Agent detail (`/agents/[id]`)

Header with id, tenant, status badge, turns, retries, error. `MessageTimeline` renders messages in order; the system message is collapsed by default; assistant messages show text plus a chip per tool call (name, args as compact JSON, and its status and result matched from `tool_calls` by id); tool messages are shown under their call. A pending tool call shows a "waiting" spinner. Poll every 1 s while the agent is not `done`/`failed`, otherwise stop polling.

### Inbox (`/inbox`)

List of pending `ask_human` questions: agent link, question, age, an answer textarea and a **Send answer** button (POST to `/api/tool-calls/:id/complete`). On success remove the item (re-fetch). On 409 show "already answered". The nav badge shows the count.

### New agent (`/new`)

A form: tenant (default `demo`), goal (textarea, max 2000 characters), and three example-goal buttons that fill the textarea: "Watch https://example.com and tell me when its title changes; check every 30 seconds", "Fetch https://example.com and summarize it in one sentence", "Ask me what my favorite color is, then say it back to me in a poem". Submit calls `launch` with `count: 1` and redirects to the new agent's page (`first_id`). Show a notice when the backend is in mock mode: "Mock mode ignores your goal and runs a simulated agent."

### About (`/about`)

Static page: the problem (provider concurrency limits), the design in plain words (agents are rows; sleeping holds nothing; LLM slots are capped; tenant round robin; crash recovery), the numbers from the scale test (fill in manually after running it), and an honest "what this is not" list (not a replacement for Temporal; single node; no auth; no KV-cache awareness).

### General frontend rules

- All data via SWR with `refreshInterval` of 1000 ms (dashboard, detail), 2000 ms (list). Never fetch the backend by absolute URL.
- Show a loading skeleton on first load and a small red banner when the API is unreachable (SWR error), with the last data still displayed.
- Layout works down to tablet width; mobile polish is optional.

## 9. Tests

### Server (`webapp/server/tests/api.rs`, using `tower::ServiceExt::oneshot` against the router; in-memory DB; fast test `Config`)

Build the router through a function `build_app(state) -> Router` so tests can inject a fast mock backend.

1. `launch_validation`: bad tenant, count 0, count above max, and total cap exceeded return the right 400/409 statuses and the error JSON shape.
2. `launch_mock_agents_complete`: launch 30 agents with a very fast mock config; poll `/api/stats` until `done + failed == 30`; `/api/agents?limit=200` returns 30 agents.
3. `agent_detail`: after completion, `GET /api/agents/:id` returns messages starting with system and user, and 404 for an unknown id.
4. `ask_human_flow`: inject a scripted LLM that issues one `ask_human` call and then answers once a tool message exists. After launching one agent, `/api/inbox` shows the question; `POST /api/tool-calls/:id/complete` returns ok; the agent reaches `done`; a second complete returns 409; the inbox is empty.
5. `mode_switch_requires_config`: switching to `gpu` with no OpenAI backend configured returns 409 and `mode` stays `mock`.
6. `tenants_endpoint`: two tenants give the expected counts.
7. `reset_requires_token`: wrong token returns 403; correct token empties the stats (`total == 0`); the app keeps working afterwards (launch again succeeds).
8. `url_guard` (unit tests in `backend.rs`): `is_blocked_ip` is true for `127.0.0.1`, `10.1.2.3`, `172.16.0.1`, `192.168.1.1`, `169.254.169.254`, `::1`, `fd00::1`, `fe80::1`, `0.0.0.0`; false for `93.184.216.34` and `2606:4700:4700::1111`. URL validation rejects `file:///etc/passwd`, `ftp://x`, `http://user:pass@example.com`.

### Frontend

No automated tests. `npm run build` and `npx tsc --noEmit` must pass with zero errors, and the manual checklist in section 10 must be completed.

## 10. Manual checklist (run before deploying)

1. Fresh start shows the empty-state call-to-action; clicking it starts agents and the chart moves within 2 s.
2. Launching 5000 mock agents: the headline shows `thinking <= cap` at all times while `waiting` climbs into the thousands.
3. Fairness demo: the `small` tenant finishes while `big` is still mostly waiting or ready.
4. Open an agent page mid-run and watch messages and tool calls appear.
5. Stop the server mid-run (kill -9), restart it: unfinished agents continue.
6. Switch to GPU with the endpoint up: a real agent completes `fetch_url`. With the endpoint down: the switch is refused and the UI explains why.
7. `ask_human` agent appears in the inbox; answering it resumes the agent.
8. Reset with the admin token returns the app to the empty state.

## 11. Deployment and README

### Deployment

- **Server:** one small EC2 instance. Build a static binary on your machine with `cargo build --release --target x86_64-unknown-linux-musl` (rusqlite is bundled and reqwest uses rustls, so it links statically) and copy it with scp. Run it under systemd with the env vars from section 4 in an `EnvironmentFile`. To bind port 80 without root: `sudo setcap 'cap_net_bind_service=+ep' ./agent-server` and `PORT=80`. Open port 80 in the security group.
- **Frontend:** Vercel, with `BACKEND_URL=http://<EC2-public-ip>`. Rewrites run server-side, so an http origin works. If this proxy path causes trouble, run `next start` on the same EC2 instance and use the plain http URL as the live URL.
- Deploy a first version (dashboard plus mock launch) **early**, before building the remaining pages.
- The GPU is optional at runtime: with `OPENAI_BASE_URL` unset or the endpoint down, the app must still be fully usable in mock mode, which is the default.

### README (repo root)

Must contain: one-paragraph problem statement; architecture diagram (ASCII is fine); how the runtime works in plain words (agent = rows, sleeping holds nothing, tool completion wakes the agent in one transaction, tenant round robin, crash recovery); how to run locally (commands for core tests, server, frontend); the scale-test output from `cargo test --release scale_decoupling -- --ignored --nocapture`; design decisions and trade-offs (SQLite, single node, polling, why not Temporal); limitations; and the live URL.

## 12. Explicit non-goals

Authentication or user accounts, a database for the frontend, websockets/SSE, multi-node deployment, deleting individual agents, editing agents, history persistence across restarts, vLLM metrics scraping, custom tool registration, billing, rate limiting beyond the launch caps.

## 13. Build order

1. `core/` changes (section 3) with tests.
2. Server skeleton: settings, runtime startup, `SwitchableLlm` (mock only), `DemoTools` (mock delegation only), `stats`, `launch`, `agents`, `tenants`, sampler. Server tests 1 to 3, 6.
3. Frontend: layout, dashboard (headline, cards, launch panel, chart, tenant table, empty state). **Deploy this version.**
4. Agents list and agent detail pages. Server test for detail.
5. Real mode: `OpenAiBackend` wiring, `fetch_url` with URL guard, backend switch endpoints, `/new` page. Tests 5 and 8.
6. `ask_human` and the inbox. Test 4.
7. Admin reset and `/about`. Test 7.
8. Manual checklist, README, final deploy.

If time runs short, cut from the bottom: steps 7 and 6 first, then 5. Steps 1 to 4 plus a live URL are the minimum acceptable submission.

Definition of done: all server and core tests pass, `cargo clippy -- -D warnings` is clean in both crates, `next build` passes, the manual checklist passes against the deployed URL, and the README is complete.