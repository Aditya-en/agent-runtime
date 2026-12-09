#![allow(dead_code)]

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_runtime::{
    AgentId, Config, LlmBackend, LlmResponse, Message, Runtime, ToolExecutor, ToolOutcome,
};
use async_trait::async_trait;
use serde_json::Value;

type LlmFn = Box<dyn Fn(AgentId, &[Message]) -> Result<LlmResponse, String> + Send + Sync>;

pub struct ScriptedLlm {
    f: LlmFn,
    delay: Duration,
    calls: Mutex<Vec<AgentId>>,
    count: AtomicUsize,
}

impl ScriptedLlm {
    pub fn new<F>(f: F) -> Self
    where
        F: Fn(AgentId, &[Message]) -> Result<LlmResponse, String> + Send + Sync + 'static,
    {
        Self {
            f: Box::new(f),
            delay: Duration::ZERO,
            calls: Mutex::new(Vec::new()),
            count: AtomicUsize::new(0),
        }
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn calls(&self) -> Vec<AgentId> {
        self.calls.lock().unwrap().clone()
    }

    pub fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl LlmBackend for ScriptedLlm {
    async fn complete(&self, agent_id: AgentId, messages: &[Message]) -> Result<LlmResponse, String> {
        self.calls.lock().unwrap().push(agent_id);
        self.count.fetch_add(1, Ordering::SeqCst);
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        (self.f)(agent_id, messages)
    }
}

type ToolFn = Box<dyn Fn(&str, &Value) -> Result<ToolOutcome, String> + Send + Sync>;

pub struct ScriptedTools {
    f: ToolFn,
    delay: Duration,
    counts: Mutex<HashMap<String, usize>>,
    total: AtomicUsize,
    idempotent: bool,
}

impl ScriptedTools {
    pub fn new<F>(f: F) -> Self
    where
        F: Fn(&str, &Value) -> Result<ToolOutcome, String> + Send + Sync + 'static,
    {
        Self {
            f: Box::new(f),
            delay: Duration::ZERO,
            counts: Mutex::new(HashMap::new()),
            total: AtomicUsize::new(0),
            idempotent: false,
        }
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn with_idempotent(mut self, idempotent: bool) -> Self {
        self.idempotent = idempotent;
        self
    }

    pub fn total_runs(&self) -> usize {
        self.total.load(Ordering::SeqCst)
    }

    pub fn runs_for(&self, name: &str) -> usize {
        *self.counts.lock().unwrap().get(name).unwrap_or(&0)
    }
}

#[async_trait]
impl ToolExecutor for ScriptedTools {
    async fn run(&self, name: &str, args: &Value) -> Result<ToolOutcome, String> {
        {
            let mut map = self.counts.lock().unwrap();
            *map.entry(name.to_string()).or_insert(0) += 1;
        }
        self.total.fetch_add(1, Ordering::SeqCst);
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        (self.f)(name, args)
    }

    fn is_idempotent(&self, _name: &str) -> bool {
        self.idempotent
    }
}

pub fn fast_config() -> Config {
    Config {
        scheduler_tick_ms: 10,
        sweeper_interval_ms: 20,
        retry_backoff_ms: 10,
        ..Default::default()
    }
}

pub async fn open_test_runtime(
    llm: Arc<dyn LlmBackend>,
    tools: Arc<dyn ToolExecutor>,
    cfg: Config,
) -> Runtime {
    let rt = Runtime::open(":memory:", llm, tools, cfg).await.unwrap();
    rt.start().await.unwrap();
    rt
}

pub async fn wait_until<F, Fut>(timeout: Duration, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if cond().await {
            return;
        }
        if Instant::now() >= deadline {
            panic!("wait_until timed out after {:?}", timeout);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
