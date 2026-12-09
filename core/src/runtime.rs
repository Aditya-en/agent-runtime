use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Result};
use rusqlite::Connection;
use serde_json::Value;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::db;
use crate::types::{
    AgentId, AgentInfo, Config, LlmBackend, Message, Stats, Status, TenantStats, ToolCallId,
    ToolCallInfo, ToolExecutor, ToolOutcome,
};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

struct Inner {
    db: Arc<Mutex<Connection>>,
    llm: Arc<dyn LlmBackend>,
    tools: Arc<dyn ToolExecutor>,
    cfg: Config,
    sem: Arc<Semaphore>,
    notify: Arc<Notify>,
    token: CancellationToken,
}

#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Inner>,
}

struct PermitGuard {
    permit: Option<OwnedSemaphorePermit>,
    notify: Arc<Notify>,
}

impl Drop for PermitGuard {
    fn drop(&mut self) {
        self.permit.take();
        self.notify.notify_one();
    }
}

impl Runtime {
    pub async fn open(
        db_path: &str,
        llm: Arc<dyn LlmBackend>,
        tools: Arc<dyn ToolExecutor>,
        cfg: Config,
    ) -> Result<Runtime> {
        let path = db_path.to_string();
        let conn = tokio::task::spawn_blocking(move || db::open_db(&path))
            .await
            .map_err(|e| anyhow!("open_db join error: {e}"))??;
        let permits = cfg.max_in_flight_llm;
        Ok(Runtime {
            inner: Arc::new(Inner {
                db: Arc::new(Mutex::new(conn)),
                llm,
                tools,
                cfg,
                sem: Arc::new(Semaphore::new(permits)),
                notify: Arc::new(Notify::new()),
                token: CancellationToken::new(),
            }),
        })
    }

    async fn db_call<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let db = self.inner.db.clone();
        tokio::task::spawn_blocking(move || {
            let mut conn = db.lock().unwrap();
            f(&mut conn)
        })
        .await
        .map_err(|e| anyhow!("db task join error: {e}"))?
    }

    fn spawn_tracked<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let token = self.inner.token.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => {}
                _ = fut => {}
            }
        });
    }

    pub async fn start(&self) -> Result<()> {
        let (thinking_woke, pending_tools) =
            self.db_call(|conn| db::recover(conn, now_ms())).await?;

        for (id, name, args) in pending_tools {
            if self.inner.tools.is_idempotent(&name) {
                self.dispatch_tool(id, name, args);
            } else if let Err(e) = self
                .complete_tool_call(id, Err("outcome unknown after restart".to_string()))
                .await
            {
                tracing::error!("recovery complete_tool_call error: {e}");
            }
        }

        if thinking_woke {
            self.inner.notify.notify_one();
        }

        let sched = self.clone();
        self.spawn_tracked(async move {
            sched.scheduler_loop().await;
        });

        let sweep = self.clone();
        self.spawn_tracked(async move {
            sweep.sweeper_loop().await;
        });

        Ok(())
    }

    pub async fn stop(&self) {
        self.inner.token.cancel();
    }

    pub async fn create_agent(
        &self,
        tenant_id: &str,
        system_prompt: &str,
        user_message: &str,
    ) -> Result<AgentId> {
        let ids = self
            .create_agents(tenant_id, 1, system_prompt, user_message)
            .await?;
        Ok(ids[0])
    }

    pub async fn create_agents(
        &self,
        tenant_id: &str,
        n: usize,
        system_prompt: &str,
        user_message: &str,
    ) -> Result<Vec<AgentId>> {
        let tenant = tenant_id.to_string();
        let sys = system_prompt.to_string();
        let usr = user_message.to_string();
        let ids = self
            .db_call(move |conn| db::create_agents(conn, &tenant, n, &sys, &usr, now_ms()))
            .await?;
        self.inner.notify.notify_one();
        Ok(ids)
    }

    pub async fn complete_tool_call(
        &self,
        id: ToolCallId,
        result: std::result::Result<String, String>,
    ) -> Result<bool> {
        let (changed, woke) = self
            .db_call(move |conn| db::complete_tool_call(conn, id, result, now_ms()))
            .await?;
        if woke {
            self.inner.notify.notify_one();
        }
        Ok(changed)
    }

    pub async fn get_agent(&self, id: AgentId) -> Result<Option<AgentInfo>> {
        self.db_call(move |conn| db::get_agent(conn, id)).await
    }

    pub async fn list_agents(
        &self,
        tenant_id: Option<&str>,
        status: Option<Status>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<AgentInfo>> {
        let tenant = tenant_id.map(|s| s.to_string());
        self.db_call(move |conn| db::list_agents(conn, tenant.as_deref(), status, limit, offset))
            .await
    }

    pub async fn get_messages(&self, id: AgentId) -> Result<Vec<Message>> {
        self.db_call(move |conn| db::get_messages(conn, id)).await
    }

    pub async fn get_tool_calls(&self, id: AgentId) -> Result<Vec<ToolCallInfo>> {
        self.db_call(move |conn| db::get_tool_calls(conn, id))
            .await
    }

    pub async fn list_tool_calls(
        &self,
        status: Option<&str>,
        name: Option<&str>,
        limit: u32,
    ) -> Result<Vec<ToolCallInfo>> {
        let status = status.map(|s| s.to_string());
        let name = name.map(|s| s.to_string());
        self.db_call(move |conn| db::list_tool_calls(conn, status.as_deref(), name.as_deref(), limit))
            .await
    }

    pub async fn tenant_stats(&self) -> Result<Vec<TenantStats>> {
        self.db_call(|conn| db::tenant_stats(conn)).await
    }

    pub async fn stats(&self) -> Result<Stats> {
        let max_cap = self.inner.cfg.max_in_flight_llm;
        let in_flight = max_cap.saturating_sub(self.inner.sem.available_permits());
        self.db_call(move |conn| db::stats(conn, in_flight, max_cap))
            .await
    }

    async fn scheduler_loop(&self) {
        let mut last_tenant: Option<String> = None;
        let tick = Duration::from_millis(self.inner.cfg.scheduler_tick_ms);
        loop {
            tokio::select! {
                _ = self.inner.token.cancelled() => return,
                _ = self.inner.notify.notified() => {}
                _ = tokio::time::sleep(tick) => {}
            }

            loop {
                let Ok(permit) = self.inner.sem.clone().try_acquire_owned() else {
                    break;
                };
                let last = last_tenant.clone();
                match self
                    .db_call(move |conn| db::claim_next_ready(conn, last.as_deref(), now_ms()))
                    .await
                {
                    Ok(None) => {
                        drop(permit);
                        break;
                    }
                    Ok(Some((id, tenant))) => {
                        last_tenant = Some(tenant);
                        let rt = self.clone();
                        self.spawn_tracked(async move {
                            rt.run_turn(id, permit).await;
                        });
                    }
                    Err(e) => {
                        tracing::error!("claim_next_ready error: {e}");
                        drop(permit);
                        break;
                    }
                }
            }
        }
    }

    async fn run_turn(&self, agent_id: AgentId, permit: OwnedSemaphorePermit) {
        let _guard = PermitGuard {
            permit: Some(permit),
            notify: self.inner.notify.clone(),
        };

        let max_turns = self.inner.cfg.max_turns;
        match self
            .db_call(move |conn| db::check_max_turns(conn, agent_id, max_turns, now_ms()))
            .await
        {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => {
                tracing::error!("check_max_turns error: {e}");
                return;
            }
        }

        let messages = match self
            .db_call(move |conn| db::get_messages(conn, agent_id))
            .await
        {
            Ok(m) => m,
            Err(e) => {
                tracing::error!("get_messages error: {e}");
                return;
            }
        };

        let started = now_ms();
        let timeout = Duration::from_millis(self.inner.cfg.llm_timeout_ms);
        let res = tokio::time::timeout(timeout, self.inner.llm.complete(agent_id, &messages)).await;
        let latency_ms = (now_ms() - started).max(0);
        let outcome = match res {
            Ok(r) => r,
            Err(_) => Err("llm timeout".to_string()),
        };

        let cfg = self.inner.cfg.clone();
        let rec = match self
            .db_call(move |conn| {
                db::record_llm_outcome(conn, agent_id, outcome, started, latency_ms, now_ms(), &cfg)
            })
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("record_llm_outcome error: {e}");
                return;
            }
        };

        for (tc_id, name, args) in rec.dispatch {
            self.dispatch_tool(tc_id, name, args);
        }

        if rec.became_ready {
            self.inner.notify.notify_one();
        }
    }

    fn dispatch_tool(&self, id: ToolCallId, name: String, args: Value) {
        let rt = self.clone();
        self.spawn_tracked(async move {
            let timeout = Duration::from_millis(rt.inner.cfg.tool_deadline_ms);
            let res = tokio::time::timeout(timeout, rt.inner.tools.run(&name, &args)).await;
            match res {
                Ok(Ok(ToolOutcome::Done(s))) => {
                    if let Err(e) = rt.complete_tool_call(id, Ok(s)).await {
                        tracing::error!("complete_tool_call error: {e}");
                    }
                }
                Ok(Ok(ToolOutcome::Deferred)) => {
                    if let Err(e) = rt.db_call(move |conn| db::mark_deferred(conn, id)).await {
                        tracing::error!("mark_deferred error: {e}");
                    }
                }
                Ok(Err(e)) => {
                    if let Err(err) = rt.complete_tool_call(id, Err(e)).await {
                        tracing::error!("complete_tool_call error: {err}");
                    }
                }
                Err(_) => {
                    if let Err(e) = rt
                        .complete_tool_call(id, Err("tool timeout".to_string()))
                        .await
                    {
                        tracing::error!("complete_tool_call error: {e}");
                    }
                }
            }
        });
    }

    async fn sweeper_loop(&self) {
        let interval = Duration::from_millis(self.inner.cfg.sweeper_interval_ms);
        loop {
            tokio::time::sleep(interval).await;

            match self.db_call(|conn| db::due_timers(conn, now_ms())).await {
                Ok(ids) => {
                    for id in ids {
                        if let Err(e) = self.complete_tool_call(id, Ok("slept".to_string())).await {
                            tracing::error!("sweeper timer completion error: {e}");
                        }
                    }
                }
                Err(e) => tracing::error!("sweeper due_timers error: {e}"),
            }

            match self
                .db_call(|conn| db::expired_deadlines(conn, now_ms()))
                .await
            {
                Ok(ids) => {
                    for id in ids {
                        if let Err(e) = self
                            .complete_tool_call(id, Err("tool timeout".to_string()))
                            .await
                        {
                            tracing::error!("sweeper deadline completion error: {e}");
                        }
                    }
                }
                Err(e) => tracing::error!("sweeper expired_deadlines error: {e}"),
            }
        }
    }
}
