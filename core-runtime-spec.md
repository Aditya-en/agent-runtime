# Agent Runtime Core: Implementation Spec

This document is the full spec for the `core/` crate. Implement exactly what is written here. Do not add features, abstractions, or dependencies that are not listed. The goal is a small, correct, well-tested library that a human can read and explain line by line.

## 1. What this is

A library that runs a very large number of LLM agents (tens of thousands) against a limited number of concurrent LLM requests.

The idea: an agent spends most of its life waiting for tools or timers. A waiting ("sleeping") agent is **just rows in SQLite**. It holds no thread, no task, no memory, and no LLM slot. Only agents that are actively being "thought about" by the LLM count against the concurrency cap. So *agents alive* and *agents on the LLM* are separate numbers.

The core does **not** contain an HTTP server, a UI, or the inference server. It talks to an LLM through a trait and to tools through a trait. A separate `webapp/` (Next.js plus a backend) will be built later and will use this crate. Do not create `webapp/`.

## 2. Repository layout

```
repo/
  core/
    Cargo.toml
    src/
      lib.rs          // module declarations and public re-exports only
      types.rs        // all public types, traits, Config
      db.rs           // schema + every SQL operation (sync functions on &mut Connection)
      runtime.rs      // Runtime: open/start/stop, public API, scheduler loop, run_turn, tool dispatch, sweeper, recovery
      mock.rs         // MockLlm, MockTools (used by tests and the later demo)
      openai.rs       // OpenAiBackend (LAST step; small)
    tests/
      common/mod.rs   // ScriptedLlm, ScriptedTools, helpers
      *.rs            // integration tests listed in section 12
  webapp/             // NOT part of this task
```

## 3. Dependencies (`core/Cargo.toml`)

Crate name: `agent-runtime`, edition 2021.

| Crate | Features | Used for |
|---|---|---|
| `tokio` | `full` | async runtime |
| `tokio-util` | default | `CancellationToken` |
| `rusqlite` | `bundled` | SQLite |
| `async-trait` | | async trait objects |
| `serde`, `serde_json` | `derive` | JSON args, results |
| `anyhow` | | error type (`type Result<T> = anyhow::Result<T>`) |
| `rand` | | mock randomness |
| `tracing` | | `error!`/`warn!` lines only; do not set up a subscriber |
| `reqwest` | `json`, `rustls-tls`, default-features = false | `openai.rs` only (last step) |

Dev-dependencies: `tempfile`.

## 4. Data model (SQLite)

All timestamps are Unix milliseconds (`i64`). All ids are `i64` (`AgentId`, `ToolCallId`).

### 4.1 Connection setup

One connection per `Runtime`: `Arc<std::sync::Mutex<rusqlite::Connection>>`. Run these pragmas on open:

```
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;
PRAGMA busy_timeout=5000;
PRAGMA foreign_keys=ON;
```

`db_path` may be `":memory:"` (tests) or a file path (recovery tests, demo).

**Concurrency model (important).** Every DB operation is a synchronous closure run via `tokio::task::spawn_blocking`, which locks the mutex, runs the closure, and releases it. Never hold the mutex across an `.await`. Because there is a single connection behind a mutex, DB operations are strictly serialized, which is what makes the multi-step operations below atomic with respect to each other. Each multi-statement operation must additionally run inside one transaction (`conn.transaction_with_behavior(TransactionBehavior::Immediate)`), so it is also all-or-nothing on failure.

There is no `FOR UPDATE` or `SKIP LOCKED` in SQLite. The mutex plus the transaction replace them.

### 4.2 Schema

```sql
CREATE TABLE agents (
  id          INTEGER PRIMARY KEY,
  tenant_id   TEXT    NOT NULL,
  status      TEXT    NOT NULL CHECK (status IN ('ready','thinking','waiting','done','failed')),
  ready_at    INTEGER NOT NULL,           -- earliest time the agent may be claimed
  retry_count INTEGER NOT NULL DEFAULT 0, -- consecutive LLM errors for the current turn
  turns       INTEGER NOT NULL DEFAULT 0, -- successful LLM turns so far
  error       TEXT,
  created_at  INTEGER NOT NULL,
  updated_at  INTEGER NOT NULL
);
CREATE INDEX idx_agents_ready ON agents(status, tenant_id, ready_at);

CREATE TABLE messages (
  id           INTEGER PRIMARY KEY,
  agent_id     INTEGER NOT NULL REFERENCES agents(id),
  seq          INTEGER NOT NULL,          -- 0,1,2,... per agent, gapless
  role         TEXT    NOT NULL CHECK (role IN ('system','user','assistant','tool')),
  content      TEXT    NOT NULL,
  tool_call_id INTEGER,                   -- only for role='tool'; references tool_calls.id
  UNIQUE(agent_id, seq)
);

CREATE TABLE tool_calls (
  id           INTEGER PRIMARY KEY,
  agent_id     INTEGER NOT NULL REFERENCES agents(id),
  message_seq  INTEGER NOT NULL,          -- seq of the assistant message that issued this call
  idx          INTEGER NOT NULL,          -- position within that assistant message (0-based)
  name         TEXT    NOT NULL,
  args         TEXT    NOT NULL,          -- JSON text
  status       TEXT    NOT NULL CHECK (status IN ('pending','completed','failed')),
  result       TEXT,                      -- result text, or error text when status='failed'
  due_at       INTEGER,                   -- non-NULL only for timer ("sleep") calls
  deadline_at  INTEGER NOT NULL,          -- after this a pending call is failed with a timeout
  deferred     INTEGER NOT NULL DEFAULT 0,-- 1 = executor returned Deferred; completed externally
  created_at   INTEGER NOT NULL,
  completed_at INTEGER
);
CREATE INDEX idx_tc_agent    ON tool_calls(agent_id, status);
CREATE INDEX idx_tc_due      ON tool_calls(status, due_at);
CREATE INDEX idx_tc_deadline ON tool_calls(status, deadline_at);

CREATE TABLE llm_calls (
  id                INTEGER PRIMARY KEY,
  agent_id          INTEGER NOT NULL,
  started_at        INTEGER NOT NULL,
  latency_ms        INTEGER NOT NULL,
  prompt_tokens     INTEGER NOT NULL DEFAULT 0,
  completion_tokens INTEGER NOT NULL DEFAULT 0,
  outcome           TEXT NOT NULL CHECK (outcome IN ('final','tool_calls','error'))
);
```

### 4.3 State machine

```
created -> ready -> thinking -> waiting -> ready -> ... -> done | failed
                       |                      
                       +--(LLM error, retries left)--> ready (with backoff)
```

- `ready`: eligible to be claimed once `ready_at <= now`.
- `thinking`: claimed by the scheduler; exactly one LLM request is in flight for it (or it was, if the process crashed).
- `waiting`: has at least one `pending` tool call. Holds no resources.
- `done` / `failed`: terminal. Rows are kept (never deleted).

## 5. Public types (`types.rs`)

```rust
pub type AgentId = i64;
pub type ToolCallId = i64;

pub const SLEEP_TOOL: &str = "sleep"; // reserved tool name, handled by the runtime, args: {"seconds": <number >= 0>}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status { Ready, Thinking, Waiting, Done, Failed } // with as_str() / parse() for the DB text

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role { System, User, Assistant, Tool }

#[derive(Clone, Debug)]
pub struct ToolCall { pub id: ToolCallId, pub name: String, pub args: serde_json::Value }

#[derive(Clone, Debug)]
pub struct Message {
    pub role: Role,
    pub content: String,
    pub tool_calls: Vec<ToolCall>,       // only for Assistant messages that issued tool calls, ordered by idx
    pub tool_call_id: Option<ToolCallId>,// only for Tool messages
}

#[derive(Clone, Debug)]
pub struct ToolCallRequest { pub name: String, pub args: serde_json::Value } // what the LLM asks for (no id yet)

#[derive(Clone, Copy, Default, Debug)]
pub struct Usage { pub prompt_tokens: u32, pub completion_tokens: u32 }

pub enum LlmResponse {
    Final     { text: String, usage: Usage },
    ToolCalls { text: String, calls: Vec<ToolCallRequest>, usage: Usage }, // calls must be non-empty
}

#[async_trait]
pub trait LlmBackend: Send + Sync {
    /// Must be cancel-safe (the runtime may drop the future on timeout or stop()).
    async fn complete(&self, agent_id: AgentId, messages: &[Message]) -> Result<LlmResponse, String>;
}

pub enum ToolOutcome {
    Done(String),
    Deferred, // leave the call pending; someone will call Runtime::complete_tool_call later (webhook) or the deadline fails it
}

#[async_trait]
pub trait ToolExecutor: Send + Sync {
    async fn run(&self, name: &str, args: &serde_json::Value) -> Result<ToolOutcome, String>;
    /// May the runtime re-run this tool after a crash? Default false.
    fn is_idempotent(&self, _name: &str) -> bool { false }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub max_in_flight_llm: usize,   // default 32  (the admission-control cap)
    pub scheduler_tick_ms: u64,     // default 200 (scheduler also wakes immediately via Notify)
    pub sweeper_interval_ms: u64,   // default 1000
    pub llm_timeout_ms: u64,        // default 120_000
    pub tool_deadline_ms: u64,      // default 300_000
    pub max_retries: u32,           // default 3   (consecutive LLM errors before failing the agent)
    pub retry_backoff_ms: u64,      // default 1000 (delay = retry_count * retry_backoff_ms)
    pub max_turns: u32,             // default 20  (successful LLM turns before failing the agent)
}
impl Default for Config { /* values above */ }

pub struct AgentInfo {
    pub id: AgentId, pub tenant_id: String, pub status: Status,
    pub retry_count: u32, pub turns: u32, pub error: Option<String>,
    pub created_at: i64, pub updated_at: i64,
}

pub struct ToolCallInfo {
    pub id: ToolCallId, pub agent_id: AgentId, pub idx: u32, pub name: String,
    pub args: serde_json::Value, pub status: String /* pending|completed|failed */,
    pub result: Option<String>, pub created_at: i64, pub completed_at: Option<i64>,
}

pub struct Stats {
    pub ready: u64, pub thinking: u64, pub waiting: u64, pub done: u64, pub failed: u64,
    pub total: u64,
    pub in_flight_llm: usize,            // cap - semaphore.available_permits()
    pub max_in_flight_llm: usize,
    pub pending_tool_calls: u64,
    pub ready_by_tenant: Vec<(String, u64)>, // only tenants with ready > 0, sorted by tenant_id
    pub llm_calls_total: u64,
    pub prompt_tokens_total: u64,
    pub completion_tokens_total: u64,
    pub llm_latency_ms_avg: f64,         // average over all llm_calls rows (0.0 if none)
}
```

Use `anyhow::Result` for all fallible runtime methods.

## 6. Runtime public API (`runtime.rs`)

`Runtime` is `Clone` (wraps `Arc<Inner>`). `Inner` holds: the DB handle, `Arc<dyn LlmBackend>`, `Arc<dyn ToolExecutor>`, `Config`, `Arc<Semaphore>` (permits = `max_in_flight_llm`), `Arc<Notify>` (scheduler wake-up), and a `CancellationToken`.

```rust
impl Runtime {
    pub async fn open(db_path: &str, llm: Arc<dyn LlmBackend>, tools: Arc<dyn ToolExecutor>, cfg: Config) -> Result<Runtime>;
        // opens the DB, runs pragmas and schema creation (CREATE TABLE IF NOT EXISTS). Does not start any loops.

    pub async fn start(&self) -> Result<()>;
        // 1) crash recovery (section 10), 2) spawns the scheduler loop and the sweeper loop.

    pub async fn stop(&self);
        // Hard stop: cancels the token. All loops and all spawned tasks (run_turn, tool tasks) end at their next await point.
        // No graceful draining is needed because every state is recoverable from the DB.

    pub async fn create_agent(&self, tenant_id: &str, system_prompt: &str, user_message: &str) -> Result<AgentId>;
    pub async fn create_agents(&self, tenant_id: &str, n: usize, system_prompt: &str, user_message: &str) -> Result<Vec<AgentId>>;
        // create_agents inserts all n agents and their 2 messages each in ONE transaction. Calls notify afterwards.
        // New agent: status 'ready', ready_at = now, messages seq 0 (system) and seq 1 (user).

    pub async fn complete_tool_call(&self, id: ToolCallId, result: Result<String, String>) -> Result<bool>;
        // The single function that finishes a tool call. Section 8. Returns true if it changed anything, false if the call was not pending.

    pub async fn get_agent(&self, id: AgentId) -> Result<Option<AgentInfo>>;
    pub async fn list_agents(&self, tenant_id: Option<&str>, status: Option<Status>, limit: u32, offset: u32) -> Result<Vec<AgentInfo>>; // ORDER BY id
    pub async fn get_messages(&self, id: AgentId) -> Result<Vec<Message>>;   // ordered by seq, tool_calls attached to assistant messages
    pub async fn get_tool_calls(&self, id: AgentId) -> Result<Vec<ToolCallInfo>>; // ordered by id
    pub async fn stats(&self) -> Result<Stats>;
}
```

Spawned tasks are wrapped so they stop when the token is cancelled:
`tokio::select! { _ = token.cancelled() => {}, _ = fut => {} }`. Put this in one small private helper `spawn_tracked`.

## 7. Scheduler

### 7.1 Scheduler loop

Spawned by `start()`. Holds a local `last_tenant: Option<String>` (the round-robin pointer; intentionally not stored anywhere else).

```
loop {
    wait for: token cancelled (return) | notify.notified() | sleep(scheduler_tick_ms)
    loop {
        permit = semaphore.clone().try_acquire_owned()   // none left -> break
        match db.claim_next_ready(&last_tenant, now_ms()) {
            Ok(None)               => { drop(permit); break }
            Ok(Some((id, tenant))) => { last_tenant = Some(tenant); spawn_tracked(run_turn(id, permit)) }
            Err(e)                 => { tracing::error!(..); drop(permit); break }
        }
    }
}
```

`notify.notify_one()` is called whenever: an agent becomes `ready` (complete_tool_call, retry, recovery, create_agents) and when `run_turn` ends (a permit was freed).

### 7.2 `claim_next_ready` (two-level round robin)

One transaction:

1. Find the next tenant that has an eligible agent, after `last_tenant` in lexicographic order, wrapping around:
   ```sql
   SELECT tenant_id FROM agents
   WHERE status='ready' AND ready_at<=?now AND tenant_id > ?last
   ORDER BY tenant_id LIMIT 1;
   ```
   If no row (or `last` is None, use `''` as `?last`), run the same query without the `tenant_id > ?last` condition. If still no row, return `None`.
2. Pick that tenant's oldest eligible agent:
   ```sql
   SELECT id FROM agents
   WHERE status='ready' AND tenant_id=?tenant AND ready_at<=?now
   ORDER BY ready_at, id LIMIT 1;
   ```
3. `UPDATE agents SET status='thinking', updated_at=?now WHERE id=?id`.
4. Return `(id, tenant_id)`.

Guarantee: with tenants A (many agents) and B (few), claims alternate A, B, A, B... until B runs out. A tenant with 5000 ready agents cannot starve a tenant with 3.

### 7.3 `run_turn(agent_id, permit)`

The permit is held for the whole function and dropped at the end (RAII), then `notify.notify_one()`.

1. In one DB call: load the agent's `turns`; if `turns >= max_turns`, set status `failed`, error `"max turns exceeded"`, and return.
2. Load messages (as `Vec<Message>`, see 7.4).
3. `started = now_ms()`. Call `llm.complete(agent_id, &messages)` inside `tokio::time::timeout(llm_timeout_ms)`. A timeout counts as an error (`"llm timeout"`).
4. Depending on the outcome, run exactly one transaction (insert the `llm_calls` row inside the same transaction):

   **Final(text, usage):** insert assistant message (content = text, next seq). `turns += 1`, `retry_count = 0`, status `done`.

   **ToolCalls(text, calls, usage):** if `calls` is empty, treat as error `"empty tool calls"`. Otherwise:
   - insert the assistant message (content = text, may be empty) at `seq_a`;
   - insert one `tool_calls` row per call with `idx = 0..n`, `message_seq = seq_a`, status `pending`, `created_at = now`, `deadline_at = now + tool_deadline_ms`;
   - for calls named `SLEEP_TOOL`: set `due_at = now + round(seconds * 1000)`, and `deadline_at = due_at + tool_deadline_ms`. If `seconds` is missing, not a number, or negative, use 0;
   - `turns += 1`, `retry_count = 0`, status `waiting`;
   - return the list of `(tool_call_id, name, args)`.

   **Error(msg):** `retry_count += 1`. If `retry_count > max_retries`: status `failed`, `error = msg`. Otherwise status `ready`, `ready_at = now + retry_count * retry_backoff_ms`. Outcome `error` in `llm_calls`.

5. **After the transaction commits** (never before), for each returned tool call whose name is not `SLEEP_TOOL`, call `dispatch_tool(id, name, args)`. Sleep calls are not dispatched; the sweeper completes them.
6. If the outcome made the agent `ready` (retry path), `notify` the scheduler (the loop's tick covers backoff).

### 7.4 Building `Vec<Message>` for the LLM

Load `messages` ordered by `seq`, and all `tool_calls` for the agent ordered by `id`. For each assistant message, attach the tool calls whose `message_seq` equals its `seq`, ordered by `idx`, as `Message.tool_calls`. Tool messages carry `tool_call_id` from the column.

## 8. Tool calls

### 8.1 `dispatch_tool(id, name, args)`

Spawns a tracked task:

```
result = timeout(tool_deadline_ms, tools.run(&name, &args)).await
match result {
    Ok(Ok(ToolOutcome::Done(s)))     => complete_tool_call(id, Ok(s))
    Ok(Ok(ToolOutcome::Deferred))    => db.mark_deferred(id)          // leaves the call pending
    Ok(Err(e))                       => complete_tool_call(id, Err(e))
    Err(_elapsed)                    => complete_tool_call(id, Err("tool timeout"))
}
```

### 8.2 `complete_tool_call(id, result)`: the heart of the design

One transaction (`BEGIN IMMEDIATE`). Steps in this exact order:

1. `SELECT agent_id, message_seq, status FROM tool_calls WHERE id=?`. If the row is missing or `status != 'pending'`, commit/return `false` (idempotent no-op).
2. `UPDATE tool_calls SET status = 'completed' | 'failed', result = <text>, completed_at = now WHERE id=?`.
3. `SELECT COUNT(*) FROM tool_calls WHERE agent_id=? AND status='pending'`. If it is greater than 0, commit and return `true`. (This is the "other tools are still pending" case; the agent keeps sleeping.)
4. Otherwise this was the last pending call. Load the agent's tool calls where `message_seq` equals this call's `message_seq`, **ordered by `idx`**. For each, insert a `tool` message at the next `seq` (gapless, in `idx` order) with `tool_call_id = id` and content = `result` if completed, or `"Error: " + result` if failed.
5. `UPDATE agents SET status='ready', ready_at=now, updated_at=now WHERE id=? AND status='waiting'`. (If the agent is not `waiting`, for example `failed`, leave it alone; the tool messages are still inserted.)
6. Commit, then `notify.notify_one()` if step 5 changed a row. Return `true`.

Why tool-result messages are inserted only in step 4: results must appear in the history in the same order the LLM issued the calls, regardless of which finished first. Inserting all of them together, ordered by `idx`, when the last call finishes makes that trivially correct. Do not insert per-completion messages.

Why two simultaneous completions are safe: all DB work goes through the single mutex-guarded connection, so the two transactions run one after the other. The second one sees the first one's `completed` row in step 3's count, so exactly one of them reaches step 4.

### 8.3 Sweeper loop

Spawned by `start()`. Every `sweeper_interval_ms`:

1. **Timers first:** `SELECT id FROM tool_calls WHERE status='pending' AND due_at IS NOT NULL AND due_at <= now`. For each, `complete_tool_call(id, Ok(format!("slept")))`.
2. **Deadlines:** `SELECT id FROM tool_calls WHERE status='pending' AND deadline_at <= now`. For each, `complete_tool_call(id, Err("tool timeout"))`.

Order matters: a due timer must complete successfully before the deadline pass can fail it. Errors from individual completions are logged and the loop continues.

## 9. Mocks (`mock.rs`)

Used by tests and by the demo later. Both use `rand` and a `Mutex<StdRng>` seeded from an optional `seed`.

**`MockLlm`**
```rust
pub struct MockLlmConfig {
    pub latency_ms: (u64, u64),        // uniform random sleep per call
    pub tool_call_prob: f64,           // chance of requesting tools when rounds < max_tool_rounds
    pub max_tool_rounds: u32,          // after this many tool rounds always return Final
    pub max_parallel_calls: usize,     // 1..=this many calls per round
    pub tool_names: Vec<String>,       // default ["search","fetch","sleep"]
    pub sleep_secs: (f64, f64),        // args for "sleep" calls
    pub error_prob: f64,               // chance of returning Err
    pub seed: Option<u64>,
}
```
- `rounds` = number of assistant messages in the history that have non-empty `tool_calls`.
- Token usage: `prompt_tokens` = total chars of all message contents / 4, `completion_tokens` = 20.
- Final text: `format!("Finished after {rounds} tool rounds")`.
- Tool call args: `{"query": "<random word>"}`; for `sleep`: `{"seconds": <random in sleep_secs>}`.
- Exposes `pub fn peak_concurrent(&self) -> usize` and `current_concurrent()` using two `AtomicUsize` (increment on entry, decrement on exit via a drop guard, update peak with `fetch_max`).

**`MockTools`**
```rust
pub struct MockToolsConfig { pub duration_ms: (u64, u64), pub fail_prob: f64, pub seed: Option<u64> }
```
- `run`: sleep a random duration, then `Done(format!("result of {name}"))`, or `Err("mock tool failure")` with `fail_prob`.
- `is_idempotent` returns `true`.

## 10. Crash recovery (`start()`, before spawning loops)

Run in one transaction:

1. Agents in `thinking` become `ready` (`ready_at = now`). Nothing was persisted for the interrupted turn and an LLM request is stateless, so retrying is safe. `retry_count` is unchanged.
2. Pending tool calls with `due_at IS NULL AND deferred = 0` (these were being executed by an executor task that no longer exists):
   - if `tools.is_idempotent(name)`: re-dispatch with `dispatch_tool` after the transaction;
   - otherwise: complete as failed with `"outcome unknown after restart"` (via the normal `complete_tool_call` after the transaction).
3. Everything else needs no action. Timer calls (`due_at` set) are picked up by the sweeper. Deferred calls are waiting for an external completion or the deadline. Agents in `waiting` or terminal states are untouched.

If at least one agent was made ready, `notify` the scheduler.

## 11. Invariants (must always hold; assert in tests)

1. `agents.status = 'thinking'` rows never exceed `max_in_flight_llm` while the runtime is running (outside the instant of crash recovery).
2. A `waiting` agent has at least one `pending` tool call. A `ready` or `thinking` agent has none.
3. `messages.seq` for an agent is gapless starting at 0.
4. Every assistant message that issued tool calls is followed, once the agent is `ready` again, by exactly one tool message per call, in `idx` order.
5. A tool call transitions out of `pending` at most once.
6. State is written to the DB before any side effect (tool dispatch) is started.
7. Nothing in memory is required for correctness. After `stop()` and a new `Runtime::open` plus `start()` on the same file, all unfinished agents continue.

## 12. Tests

Run with `cargo test`. All tests use short durations and `Config` overrides (`scheduler_tick_ms: 10`, `sweeper_interval_ms: 20`, `retry_backoff_ms: 10`). Use `#[tokio::test(flavor = "multi_thread")]`. A helper `wait_until(timeout, || async { cond })` polls every 10 ms and panics with a clear message on timeout; never use fixed sleeps to wait for completion.

`tests/common/mod.rs`:
- `ScriptedLlm`: wraps `Fn(AgentId, &[Message]) -> Result<LlmResponse, String>`, optional per-call delay, records `Vec<AgentId>` of call order and a total call count.
- `ScriptedTools`: wraps `Fn(&str, &Value) -> Result<ToolOutcome, String>`, optional per-call delay, records run counts, configurable `is_idempotent`.
- helper to open a runtime with the fast test config.

**Unit tests (in `db.rs`, `#[cfg(test)]`)**
1. `claim_rotates_tenants`: tenants A (3 agents), B (1), C (2), all ready. Repeated `claim_next_ready` yields tenant order A, B, C, A, C, A.
2. `claim_respects_ready_at`: an agent with `ready_at` in the future is not claimed until due.
3. `create_agents_bulk`: `create_agents` with n=100 yields 100 `ready` agents each with 2 messages (seq 0, 1).

**Integration tests**
4. `simple_final`: LLM always returns Final. Agent ends `done`; messages are system, user, assistant; `turns == 1`; one `llm_calls` row.
5. `tool_round_trip`: LLM returns one tool call, then Final once a tool message exists. Message sequence is system, user, assistant(with 1 tool call), tool, assistant. Tool message content equals the tool result. Agent `done`.
6. `parallel_tools_ordering`: LLM issues 3 calls; tools finish after 150 ms, 10 ms, 80 ms (by idx 0, 1, 2). Tool messages appear in idx order 0, 1, 2. The LLM is called exactly twice for that agent (the agent was woken only once).
7. `concurrent_completion_race`: 200 agents, each issues 2 `Deferred` tool calls. For each agent, call `complete_tool_call` for both calls concurrently with `tokio::join!`. Every agent ends `done`, has exactly 2 tool messages, and the LLM was called exactly twice per agent.
8. `complete_is_idempotent`: completing the same call twice returns `true` then `false`; no duplicate messages.
9. `tool_failure_visible`: executor returns `Err("boom")`. The tool message content is `"Error: boom"` and the agent still proceeds to `done`.
10. `sleep_timer`: LLM issues `sleep` with `{"seconds": 0.15}`. The agent is `waiting` immediately after, becomes `ready` no sooner than 150 ms after issue, then completes. The executor is never called for `sleep`. Tool message content is `"slept"`.
11. `deadline_timeout`: executor returns `Deferred`; `tool_deadline_ms = 100`. The call fails with `"tool timeout"`, the tool message starts with `"Error:"`, and the agent finishes.
12. `deferred_external_completion`: executor returns `Deferred`; test calls `complete_tool_call(id, Ok("hook"))` later; agent finishes with that result in history.
13. `admission_cap`: `max_in_flight_llm = 4`, 50 agents, LLM latency 50 ms. `MockLlm.peak_concurrent() == 4` (never above, and reaches 4). All agents `done`. Poll `stats()` throughout: `thinking <= 4` and `in_flight_llm <= 4` every time.
14. `sleeping_agents_hold_no_slot`: cap = 1. Agent A issues a `Deferred` tool that never completes. Agent B (created after) must reach `done` while A stays `waiting`. `stats().in_flight_llm == 0` while only A is waiting.
15. `tenant_fairness`: cap = 1, LLM latency 20 ms, all LLM calls Final. Create tenant `"big"` with 100 agents first, then tenant `"small"` with 3 agents. In the LLM's recorded call order, all 3 `small` agents appear within the first 6 calls.
16. `llm_retry_then_success`: LLM fails twice, then succeeds, `max_retries = 3`. Agent `done`, `retry_count == 0` at the end (reset on success), and the `llm_calls` table has 2 `error` rows and 1 `final` row.
17. `llm_retry_exhausted`: LLM always fails, `max_retries = 2`. Agent ends `failed` after exactly 3 attempts; `error` holds the last message.
18. `max_turns`: LLM always requests a tool; `max_turns = 3`. Agent ends `failed` with `"max turns exceeded"` after 3 LLM calls.
19. `llm_timeout`: LLM sleeps longer than `llm_timeout_ms = 50`. It is treated as an error and retried; with `max_retries = 1` the agent ends `failed`.
20. `recovery_thinking`: file-backed DB (`tempfile`). First runtime with an LLM that blocks forever. Wait until the agent is `thinking`, call `stop()`, drop the runtime. Open a new runtime on the same file with a working LLM, `start()`. The agent reaches `done`.
21. `recovery_tool_idempotent`: first runtime, tool blocks forever and `is_idempotent = true`. Wait for `waiting`, `stop()`. Second runtime with a working tool, `start()`. The tool is re-run once and the agent reaches `done`.
22. `recovery_tool_non_idempotent`: same but `is_idempotent = false`. The call is failed with `"outcome unknown after restart"`, the tool message starts with `"Error:"`, the tool is not re-run, and the agent proceeds to `done`.
23. `stats_consistent`: after creating agents in 3 tenants and running partially, `ready + thinking + waiting + done + failed == total`, and `ready_by_tenant` matches a direct query.
24. `scale_decoupling` (`#[ignore]`; run with `cargo test --release -- --ignored`): 5000 agents across 5 tenants, `max_in_flight_llm = 32`, `MockLlm` latency 1 to 5 ms with `tool_call_prob = 0.8`, `max_tool_rounds = 3`, `MockTools` 20 to 300 ms and `sleep` calls enabled. Sample `stats()` every 50 ms until all agents are terminal (timeout 120 s). Assert: every sample has `thinking <= 32`; at least one sample has `waiting > 32 * 10`; finally `done + failed == 5000`, and `failed == 0`. Print the peak of `waiting`, the total elapsed time, and the average LLM latency. This is the headline demonstration.

## 13. OpenAI-compatible backend (`openai.rs`): build LAST

Small implementation of `LlmBackend` for any OpenAI-compatible server (vLLM exposes one).

```rust
pub struct OpenAiBackend { /* reqwest::Client, base_url, api_key: Option<String>, model, tools: Vec<serde_json::Value> */ }
impl OpenAiBackend { pub fn new(base_url: &str, api_key: Option<String>, model: &str, tools: Vec<serde_json::Value>) -> Self }
```

- `POST {base_url}/chat/completions` with `model`, `messages`, and `tools` (omit the field if empty). The caller supplies tool JSON schemas, including one for `sleep`.
- Message mapping: `system`/`user` map directly. `assistant` carries `content` and, if it has tool calls, `tool_calls: [{id: <db id as string>, type: "function", function: {name, arguments: <JSON string>}}]`. `tool` becomes `{role: "tool", tool_call_id: <id as string>, content}`.
- Response: take `choices[0].message`. If it has non-empty `tool_calls`, return `LlmResponse::ToolCalls` (parse each `function.arguments` string as JSON; if it fails to parse, return `Err("invalid tool arguments")`). Otherwise return `Final` with `content` (empty string if null). `usage.prompt_tokens` and `usage.completion_tokens` map to `Usage` (default 0 if missing).
- HTTP errors or non-2xx status return `Err(<status and body snippet>)`.
- Put the response parsing in a pure function `parse_response(&serde_json::Value) -> Result<LlmResponse, String>` and unit-test it with canned JSON for the three cases: final text, tool calls, malformed arguments.

## 14. Explicit non-goals

Do not build: an HTTP server or API, authentication, multiple runtime processes, a circuit breaker for the LLM backend, KV-cache or prefix-cache awareness, history truncation or summarization, user messages sent to a running agent, per-tool concurrency limits, tenant weights or priorities, agent cancellation or deletion, metrics export, or configuration files. They can be added later, separately.

## 15. Build order

1. `types.rs` and `db.rs` (schema, create, claim, load messages) with unit tests 1 to 3.
2. `runtime.rs`: `open`, `create_agent(s)`, scheduler loop and `run_turn` with `MockLlm`. Tests 4, 13, 15.
3. `complete_tool_call`, `dispatch_tool`, and the sweeper. Tests 5 to 12, 14.
4. Retries, max turns, timeouts. Tests 16 to 19.
5. Crash recovery. Tests 20 to 22.
6. `stats`, `list_agents`, `get_tool_calls`. Test 23.
7. Scale test 24; report the printed numbers.
8. `openai.rs` and its unit tests.

Definition of done: `cargo test` passes with no warnings under `cargo clippy`, test 24 passes in `--release`, and no file contains code that is not exercised by a test or required by this spec.

Do not write Unnecessary comments in code, only when it is extremely necessary.