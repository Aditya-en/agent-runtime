use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;

use crate::types::{
    AgentId, AgentInfo, Config, LlmResponse, Message, Role, Stats, Status, TenantStats, ToolCall,
    ToolCallId, ToolCallInfo, SLEEP_TOOL,
};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agents (
  id          INTEGER PRIMARY KEY,
  tenant_id   TEXT    NOT NULL,
  status      TEXT    NOT NULL CHECK (status IN ('ready','thinking','waiting','done','failed')),
  ready_at    INTEGER NOT NULL,
  retry_count INTEGER NOT NULL DEFAULT 0,
  turns       INTEGER NOT NULL DEFAULT 0,
  error       TEXT,
  created_at  INTEGER NOT NULL,
  updated_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agents_ready ON agents(status, tenant_id, ready_at);

CREATE TABLE IF NOT EXISTS messages (
  id           INTEGER PRIMARY KEY,
  agent_id     INTEGER NOT NULL REFERENCES agents(id),
  seq          INTEGER NOT NULL,
  role         TEXT    NOT NULL CHECK (role IN ('system','user','assistant','tool')),
  content      TEXT    NOT NULL,
  tool_call_id INTEGER,
  UNIQUE(agent_id, seq)
);

CREATE TABLE IF NOT EXISTS tool_calls (
  id           INTEGER PRIMARY KEY,
  agent_id     INTEGER NOT NULL REFERENCES agents(id),
  message_seq  INTEGER NOT NULL,
  idx          INTEGER NOT NULL,
  name         TEXT    NOT NULL,
  args         TEXT    NOT NULL,
  status       TEXT    NOT NULL CHECK (status IN ('pending','completed','failed')),
  result       TEXT,
  due_at       INTEGER,
  deadline_at  INTEGER NOT NULL,
  deferred     INTEGER NOT NULL DEFAULT 0,
  created_at   INTEGER NOT NULL,
  completed_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_tc_agent    ON tool_calls(agent_id, status);
CREATE INDEX IF NOT EXISTS idx_tc_due      ON tool_calls(status, due_at);
CREATE INDEX IF NOT EXISTS idx_tc_deadline ON tool_calls(status, deadline_at);

CREATE TABLE IF NOT EXISTS llm_calls (
  id                INTEGER PRIMARY KEY,
  agent_id          INTEGER NOT NULL,
  started_at        INTEGER NOT NULL,
  latency_ms        INTEGER NOT NULL,
  prompt_tokens     INTEGER NOT NULL DEFAULT 0,
  completion_tokens INTEGER NOT NULL DEFAULT 0,
  outcome           TEXT NOT NULL CHECK (outcome IN ('final','tool_calls','error'))
);
";

pub fn open_db(db_path: &str) -> Result<Connection> {
    let conn = Connection::open(db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA busy_timeout=5000;
         PRAGMA foreign_keys=ON;",
    )?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

pub fn create_agents(
    conn: &mut Connection,
    tenant_id: &str,
    n: usize,
    system_prompt: &str,
    user_message: &str,
    now: i64,
) -> Result<Vec<AgentId>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut ids = Vec::with_capacity(n);
    {
        let mut insert_agent = tx.prepare(
            "INSERT INTO agents (tenant_id, status, ready_at, created_at, updated_at)
             VALUES (?1, 'ready', ?2, ?2, ?2)",
        )?;
        let mut insert_msg = tx.prepare(
            "INSERT INTO messages (agent_id, seq, role, content, tool_call_id)
             VALUES (?1, ?2, ?3, ?4, NULL)",
        )?;
        for _ in 0..n {
            insert_agent.execute(params![tenant_id, now])?;
            let id = tx.last_insert_rowid();
            insert_msg.execute(params![id, 0, "system", system_prompt])?;
            insert_msg.execute(params![id, 1, "user", user_message])?;
            ids.push(id);
        }
    }
    tx.commit()?;
    Ok(ids)
}

pub fn claim_next_ready(
    conn: &mut Connection,
    last_tenant: Option<&str>,
    now: i64,
) -> Result<Option<(AgentId, String)>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let last = last_tenant.unwrap_or("");
    let tenant: Option<String> = tx
        .query_row(
            "SELECT tenant_id FROM agents
             WHERE status='ready' AND ready_at<=?1 AND tenant_id > ?2
             ORDER BY tenant_id LIMIT 1",
            params![now, last],
            |row| row.get(0),
        )
        .optional()?;

    let tenant = match tenant {
        Some(t) => Some(t),
        None => tx
            .query_row(
                "SELECT tenant_id FROM agents
                 WHERE status='ready' AND ready_at<=?1
                 ORDER BY tenant_id LIMIT 1",
                params![now],
                |row| row.get(0),
            )
            .optional()?,
    };

    let Some(tenant) = tenant else {
        tx.commit()?;
        return Ok(None);
    };

    let id: AgentId = tx.query_row(
        "SELECT id FROM agents
         WHERE status='ready' AND tenant_id=?1 AND ready_at<=?2
         ORDER BY ready_at, id LIMIT 1",
        params![tenant, now],
        |row| row.get(0),
    )?;

    tx.execute(
        "UPDATE agents SET status='thinking', updated_at=?1 WHERE id=?2",
        params![now, id],
    )?;
    tx.commit()?;
    Ok(Some((id, tenant)))
}

pub fn check_max_turns(
    conn: &mut Connection,
    agent_id: AgentId,
    max_turns: u32,
    now: i64,
) -> Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let turns: u32 = tx.query_row(
        "SELECT turns FROM agents WHERE id=?1",
        params![agent_id],
        |row| row.get(0),
    )?;
    if turns >= max_turns {
        tx.execute(
            "UPDATE agents SET status='failed', error='max turns exceeded', updated_at=?1 WHERE id=?2",
            params![now, agent_id],
        )?;
        tx.commit()?;
        return Ok(true);
    }
    tx.commit()?;
    Ok(false)
}

pub struct TurnRecordResult {
    pub became_ready: bool,
    pub dispatch: Vec<(ToolCallId, String, Value)>,
}

pub fn record_llm_outcome(
    conn: &mut Connection,
    agent_id: AgentId,
    outcome: std::result::Result<LlmResponse, String>,
    started_at: i64,
    latency_ms: i64,
    now: i64,
    cfg: &Config,
) -> Result<TurnRecordResult> {
    let outcome = match outcome {
        Ok(LlmResponse::ToolCalls { calls, .. }) if calls.is_empty() => {
            Err("empty tool calls".to_string())
        }
        other => other,
    };

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut dispatch = Vec::new();
    let mut became_ready = false;

    match outcome {
        Ok(LlmResponse::Final { text, usage }) => {
            tx.execute(
                "INSERT INTO llm_calls (agent_id, started_at, latency_ms, prompt_tokens, completion_tokens, outcome)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'final')",
                params![agent_id, started_at, latency_ms, usage.prompt_tokens, usage.completion_tokens],
            )?;
            let next_seq: i64 = tx.query_row(
                "SELECT COALESCE(MAX(seq) + 1, 0) FROM messages WHERE agent_id=?1",
                params![agent_id],
                |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO messages (agent_id, seq, role, content, tool_call_id)
                 VALUES (?1, ?2, 'assistant', ?3, NULL)",
                params![agent_id, next_seq, text],
            )?;
            tx.execute(
                "UPDATE agents SET turns = turns + 1, retry_count = 0, status = 'done', updated_at = ?1 WHERE id = ?2",
                params![now, agent_id],
            )?;
        }
        Ok(LlmResponse::ToolCalls { text, calls, usage }) => {
            tx.execute(
                "INSERT INTO llm_calls (agent_id, started_at, latency_ms, prompt_tokens, completion_tokens, outcome)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'tool_calls')",
                params![agent_id, started_at, latency_ms, usage.prompt_tokens, usage.completion_tokens],
            )?;
            let seq_a: i64 = tx.query_row(
                "SELECT COALESCE(MAX(seq) + 1, 0) FROM messages WHERE agent_id=?1",
                params![agent_id],
                |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO messages (agent_id, seq, role, content, tool_call_id)
                 VALUES (?1, ?2, 'assistant', ?3, NULL)",
                params![agent_id, seq_a, text],
            )?;

            {
                let mut insert_tc = tx.prepare(
                    "INSERT INTO tool_calls (agent_id, message_seq, idx, name, args, status, due_at, deadline_at, deferred, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7, 0, ?8)",
                )?;
                for (idx, call) in calls.into_iter().enumerate() {
                    let args_str = serde_json::to_string(&call.args)?;
                    let (due_at, deadline_at) = if call.name == SLEEP_TOOL {
                        let secs = call
                            .args
                            .get("seconds")
                            .and_then(|v| v.as_f64())
                            .filter(|s| s.is_finite() && *s >= 0.0)
                            .unwrap_or(0.0);
                        let due = now + (secs * 1000.0).round() as i64;
                        (Some(due), due + cfg.tool_deadline_ms as i64)
                    } else {
                        (None, now + cfg.tool_deadline_ms as i64)
                    };
                    insert_tc.execute(params![
                        agent_id,
                        seq_a,
                        idx as i64,
                        call.name,
                        args_str,
                        due_at,
                        deadline_at,
                        now
                    ])?;
                    let tc_id = tx.last_insert_rowid();
                    if call.name != SLEEP_TOOL {
                        dispatch.push((tc_id, call.name, call.args));
                    }
                }
            }

            tx.execute(
                "UPDATE agents SET turns = turns + 1, retry_count = 0, status = 'waiting', updated_at = ?1 WHERE id = ?2",
                params![now, agent_id],
            )?;
        }
        Err(msg) => {
            tx.execute(
                "INSERT INTO llm_calls (agent_id, started_at, latency_ms, prompt_tokens, completion_tokens, outcome)
                 VALUES (?1, ?2, ?3, 0, 0, 'error')",
                params![agent_id, started_at, latency_ms],
            )?;
            let retry_count: u32 = tx.query_row(
                "SELECT retry_count FROM agents WHERE id=?1",
                params![agent_id],
                |row| row.get(0),
            )?;
            let new_retry = retry_count + 1;
            if new_retry > cfg.max_retries {
                tx.execute(
                    "UPDATE agents SET retry_count = ?1, status = 'failed', error = ?2, updated_at = ?3 WHERE id = ?4",
                    params![new_retry, msg, now, agent_id],
                )?;
            } else {
                let ready_at = now + (new_retry as i64) * (cfg.retry_backoff_ms as i64);
                tx.execute(
                    "UPDATE agents SET retry_count = ?1, status = 'ready', ready_at = ?2, updated_at = ?3 WHERE id = ?4",
                    params![new_retry, ready_at, now, agent_id],
                )?;
                became_ready = true;
            }
        }
    }

    tx.commit()?;
    Ok(TurnRecordResult {
        became_ready,
        dispatch,
    })
}

pub fn mark_deferred(conn: &mut Connection, id: ToolCallId) -> Result<()> {
    conn.execute(
        "UPDATE tool_calls SET deferred = 1 WHERE id = ?1 AND status = 'pending'",
        params![id],
    )?;
    Ok(())
}

pub fn complete_tool_call(
    conn: &mut Connection,
    id: ToolCallId,
    result: std::result::Result<String, String>,
    now: i64,
) -> Result<(bool, bool)> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row: Option<(AgentId, i64, String)> = tx
        .query_row(
            "SELECT agent_id, message_seq, status FROM tool_calls WHERE id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;

    let Some((agent_id, message_seq, status)) = row else {
        tx.commit()?;
        return Ok((false, false));
    };
    if status != "pending" {
        tx.commit()?;
        return Ok((false, false));
    }

    let (new_status, result_text) = match &result {
        Ok(s) => ("completed", s.as_str()),
        Err(e) => ("failed", e.as_str()),
    };
    tx.execute(
        "UPDATE tool_calls SET status = ?1, result = ?2, completed_at = ?3 WHERE id = ?4",
        params![new_status, result_text, now, id],
    )?;

    let pending_count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM tool_calls WHERE agent_id = ?1 AND status = 'pending'",
        params![agent_id],
        |r| r.get(0),
    )?;
    if pending_count > 0 {
        tx.commit()?;
        return Ok((true, false));
    }

    let mut calls = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT id, status, result FROM tool_calls
             WHERE agent_id = ?1 AND message_seq = ?2
             ORDER BY idx",
        )?;
        let rows = stmt.query_map(params![agent_id, message_seq], |r| {
            Ok((
                r.get::<_, ToolCallId>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        for r in rows {
            calls.push(r?);
        }
    }

    let mut next_seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq) + 1, 0) FROM messages WHERE agent_id = ?1",
        params![agent_id],
        |r| r.get(0),
    )?;
    {
        let mut insert_msg = tx.prepare(
            "INSERT INTO messages (agent_id, seq, role, content, tool_call_id)
             VALUES (?1, ?2, 'tool', ?3, ?4)",
        )?;
        for (tc_id, tc_status, tc_result) in calls {
            let content = if tc_status == "completed" {
                tc_result.unwrap_or_default()
            } else {
                format!("Error: {}", tc_result.unwrap_or_default())
            };
            insert_msg.execute(params![agent_id, next_seq, content, tc_id])?;
            next_seq += 1;
        }
    }

    let woke = tx.execute(
        "UPDATE agents SET status = 'ready', ready_at = ?1, updated_at = ?1
         WHERE id = ?2 AND status = 'waiting'",
        params![now, agent_id],
    )?;
    tx.commit()?;
    Ok((true, woke > 0))
}

pub fn due_timers(conn: &Connection, now: i64) -> Result<Vec<ToolCallId>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM tool_calls WHERE status = 'pending' AND due_at IS NOT NULL AND due_at <= ?1",
    )?;
    let rows = stmt.query_map(params![now], |r| r.get(0))?;
    let mut ids = Vec::new();
    for r in rows {
        ids.push(r?);
    }
    Ok(ids)
}

pub fn expired_deadlines(conn: &Connection, now: i64) -> Result<Vec<ToolCallId>> {
    let mut stmt =
        conn.prepare("SELECT id FROM tool_calls WHERE status = 'pending' AND deadline_at <= ?1")?;
    let rows = stmt.query_map(params![now], |r| r.get(0))?;
    let mut ids = Vec::new();
    for r in rows {
        ids.push(r?);
    }
    Ok(ids)
}

pub type PendingTool = (ToolCallId, String, Value);

pub fn recover(
    conn: &mut Connection,
    now: i64,
) -> Result<(bool, Vec<PendingTool>)> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let thinking_updated = tx.execute(
        "UPDATE agents SET status = 'ready', ready_at = ?1, updated_at = ?1 WHERE status = 'thinking'",
        params![now],
    )?;

    let mut pending_tools = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT id, name, args FROM tool_calls
             WHERE status = 'pending' AND due_at IS NULL AND deferred = 0",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, ToolCallId>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for r in rows {
            let (id, name, args_str) = r?;
            let args: Value = serde_json::from_str(&args_str)?;
            pending_tools.push((id, name, args));
        }
    }
    tx.commit()?;
    Ok((thinking_updated > 0, pending_tools))
}

pub fn get_agent(conn: &Connection, id: AgentId) -> Result<Option<AgentInfo>> {
    conn.query_row(
        "SELECT id, tenant_id, status, retry_count, turns, error, created_at, updated_at
         FROM agents WHERE id = ?1",
        params![id],
        |r| {
            let status_str: String = r.get(2)?;
            Ok(AgentInfo {
                id: r.get(0)?,
                tenant_id: r.get(1)?,
                status: Status::parse(&status_str).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        2,
                        rusqlite::types::Type::Text,
                        e.into(),
                    )
                })?,
                retry_count: r.get(3)?,
                turns: r.get(4)?,
                error: r.get(5)?,
                created_at: r.get(6)?,
                updated_at: r.get(7)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

pub fn list_agents(
    conn: &Connection,
    tenant_id: Option<&str>,
    status: Option<Status>,
    limit: u32,
    offset: u32,
) -> Result<Vec<AgentInfo>> {
    let status_str = status.map(|s| s.as_str());
    let mut stmt = conn.prepare(
        "SELECT id, tenant_id, status, retry_count, turns, error, created_at, updated_at
         FROM agents
         WHERE (?1 IS NULL OR tenant_id = ?1)
           AND (?2 IS NULL OR status = ?2)
         ORDER BY id
         LIMIT ?3 OFFSET ?4",
    )?;
    let rows = stmt.query_map(params![tenant_id, status_str, limit, offset], |r| {
        let s: String = r.get(2)?;
        Ok(AgentInfo {
            id: r.get(0)?,
            tenant_id: r.get(1)?,
            status: Status::parse(&s).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    e.into(),
                )
            })?,
            retry_count: r.get(3)?,
            turns: r.get(4)?,
            error: r.get(5)?,
            created_at: r.get(6)?,
            updated_at: r.get(7)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn get_messages(conn: &Connection, agent_id: AgentId) -> Result<Vec<Message>> {
    let mut tc_by_seq: std::collections::HashMap<i64, Vec<ToolCall>> =
        std::collections::HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, message_seq, name, args FROM tool_calls
             WHERE agent_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![agent_id], |r| {
            Ok((
                r.get::<_, ToolCallId>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for r in rows {
            let (id, msg_seq, name, args_str) = r?;
            let args: Value = serde_json::from_str(&args_str)?;
            tc_by_seq
                .entry(msg_seq)
                .or_default()
                .push(ToolCall { id, name, args });
        }
    }

    let mut stmt = conn.prepare(
        "SELECT seq, role, content, tool_call_id FROM messages
         WHERE agent_id = ?1 ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![agent_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<ToolCallId>>(3)?,
        ))
    })?;

    let mut messages = Vec::new();
    for r in rows {
        let (seq, role_str, content, tool_call_id) = r?;
        let role = Role::parse(&role_str)?;
        let tool_calls = if role == Role::Assistant {
            tc_by_seq.remove(&seq).unwrap_or_default()
        } else {
            Vec::new()
        };
        messages.push(Message {
            role,
            content,
            tool_calls,
            tool_call_id,
        });
    }
    Ok(messages)
}

pub fn get_tool_calls(conn: &Connection, agent_id: AgentId) -> Result<Vec<ToolCallInfo>> {
    let mut stmt = conn.prepare(
        "SELECT id, agent_id, idx, name, args, status, result, created_at, completed_at
         FROM tool_calls WHERE agent_id = ?1 ORDER BY id",
    )?;
    let rows = stmt.query_map(params![agent_id], |r| {
        Ok((
            r.get::<_, ToolCallId>(0)?,
            r.get::<_, AgentId>(1)?,
            r.get::<_, u32>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, Option<i64>>(8)?,
        ))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (id, agent_id, idx, name, args_str, status, result, created_at, completed_at) = r?;
        let args: Value = serde_json::from_str(&args_str)?;
        out.push(ToolCallInfo {
            id,
            agent_id,
            idx,
            name,
            args,
            status,
            result,
            created_at,
            completed_at,
        });
    }
    Ok(out)
}

pub fn stats(
    conn: &Connection,
    in_flight_llm: usize,
    max_in_flight_llm: usize,
) -> Result<Stats> {
    let mut ready = 0u64;
    let mut thinking = 0u64;
    let mut waiting = 0u64;
    let mut done = 0u64;
    let mut failed = 0u64;

    {
        let mut stmt = conn.prepare("SELECT status, COUNT(*) FROM agents GROUP BY status")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)))?;
        for r in rows {
            let (s, c) = r?;
            match s.as_str() {
                "ready" => ready = c,
                "thinking" => thinking = c,
                "waiting" => waiting = c,
                "done" => done = c,
                "failed" => failed = c,
                _ => {}
            }
        }
    }
    let total = ready + thinking + waiting + done + failed;

    let pending_tool_calls: u64 = conn.query_row(
        "SELECT COUNT(*) FROM tool_calls WHERE status = 'pending'",
        [],
        |r| r.get(0),
    )?;

    let mut ready_by_tenant = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT tenant_id, COUNT(*) FROM agents
             WHERE status = 'ready'
             GROUP BY tenant_id
             ORDER BY tenant_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)))?;
        for r in rows {
            let (t, c) = r?;
            if c > 0 {
                ready_by_tenant.push((t, c));
            }
        }
    }

    let (llm_calls_total, prompt_tokens_total, completion_tokens_total, llm_latency_ms_avg): (
        u64,
        u64,
        u64,
        f64,
    ) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(prompt_tokens), 0), COALESCE(SUM(completion_tokens), 0), COALESCE(AVG(latency_ms), 0.0) FROM llm_calls",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;

    Ok(Stats {
        ready,
        thinking,
        waiting,
        done,
        failed,
        total,
        in_flight_llm,
        max_in_flight_llm,
        pending_tool_calls,
        ready_by_tenant,
        llm_calls_total,
        prompt_tokens_total,
        completion_tokens_total,
        llm_latency_ms_avg,
    })
}

pub fn list_tool_calls(
    conn: &Connection,
    status: Option<&str>,
    name: Option<&str>,
    limit: u32,
) -> Result<Vec<ToolCallInfo>> {
    let mut stmt = conn.prepare(
        "SELECT id, agent_id, idx, name, args, status, result, created_at, completed_at
         FROM tool_calls
         WHERE (?1 IS NULL OR status = ?1)
           AND (?2 IS NULL OR name = ?2)
         ORDER BY id
         LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![status, name, limit], |r| {
        Ok((
            r.get::<_, ToolCallId>(0)?,
            r.get::<_, AgentId>(1)?,
            r.get::<_, u32>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, Option<i64>>(8)?,
        ))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (id, agent_id, idx, name, args_str, status, result, created_at, completed_at) = r?;
        let args: Value = serde_json::from_str(&args_str)?;
        out.push(ToolCallInfo {
            id,
            agent_id,
            idx,
            name,
            args,
            status,
            result,
            created_at,
            completed_at,
        });
    }
    Ok(out)
}

pub fn tenant_stats(conn: &Connection) -> Result<Vec<TenantStats>> {
    let mut map: std::collections::BTreeMap<String, TenantStats> =
        std::collections::BTreeMap::new();
    let mut stmt =
        conn.prepare("SELECT tenant_id, status, COUNT(*) FROM agents GROUP BY tenant_id, status")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, u64>(2)?,
        ))
    })?;
    for r in rows {
        let (tenant_id, status, count) = r?;
        let entry = map.entry(tenant_id.clone()).or_insert_with(|| TenantStats {
            tenant_id,
            ..Default::default()
        });
        match status.as_str() {
            "ready" => entry.ready = count,
            "thinking" => entry.thinking = count,
            "waiting" => entry.waiting = count,
            "done" => entry.done = count,
            "failed" => entry.failed = count,
            _ => {}
        }
    }
    Ok(map.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_rotates_tenants() {
        let mut conn = open_db(":memory:").unwrap();
        create_agents(&mut conn, "A", 3, "sys", "hi", 100).unwrap();
        create_agents(&mut conn, "B", 1, "sys", "hi", 100).unwrap();
        create_agents(&mut conn, "C", 2, "sys", "hi", 100).unwrap();

        let mut last: Option<String> = None;
        let mut order = Vec::new();
        while let Some((_id, tenant)) = claim_next_ready(&mut conn, last.as_deref(), 100).unwrap() {
            order.push(tenant.clone());
            last = Some(tenant);
        }
        assert_eq!(order, vec!["A", "B", "C", "A", "C", "A"]);
    }

    #[test]
    fn claim_respects_ready_at() {
        let mut conn = open_db(":memory:").unwrap();
        let ids = create_agents(&mut conn, "A", 1, "sys", "hi", 1000).unwrap();
        conn.execute(
            "UPDATE agents SET ready_at = 2000 WHERE id = ?1",
            params![ids[0]],
        )
        .unwrap();

        assert!(claim_next_ready(&mut conn, None, 1500).unwrap().is_none());
        let claimed = claim_next_ready(&mut conn, None, 2000).unwrap();
        assert_eq!(claimed.map(|(id, _)| id), Some(ids[0]));
    }

    #[test]
    fn create_agents_bulk() {
        let mut conn = open_db(":memory:").unwrap();
        let ids = create_agents(&mut conn, "tenant1", 100, "sys", "usr", 500).unwrap();
        assert_eq!(ids.len(), 100);

        let ready_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM agents WHERE status = 'ready'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ready_count, 100);

        for id in ids {
            let msgs = get_messages(&conn, id).unwrap();
            assert_eq!(msgs.len(), 2);
            assert_eq!(msgs[0].role, Role::System);
            assert_eq!(msgs[0].content, "sys");
            assert_eq!(msgs[1].role, Role::User);
            assert_eq!(msgs[1].content, "usr");
        }
    }
}
