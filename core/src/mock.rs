use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::json;

use crate::types::{
    AgentId, LlmBackend, LlmResponse, Message, Role, ToolCallRequest, ToolExecutor, ToolOutcome,
    Usage, SLEEP_TOOL,
};

#[derive(Clone, Debug)]
pub struct MockLlmConfig {
    pub latency_ms: (u64, u64),
    pub tool_call_prob: f64,
    pub max_tool_rounds: u32,
    pub max_parallel_calls: usize,
    pub tool_names: Vec<String>,
    pub sleep_secs: (f64, f64),
    pub error_prob: f64,
    pub seed: Option<u64>,
}

impl Default for MockLlmConfig {
    fn default() -> Self {
        Self {
            latency_ms: (10, 50),
            tool_call_prob: 0.5,
            max_tool_rounds: 3,
            max_parallel_calls: 2,
            tool_names: vec![
                "search".to_string(),
                "fetch".to_string(),
                SLEEP_TOOL.to_string(),
            ],
            sleep_secs: (0.05, 0.2),
            error_prob: 0.0,
            seed: None,
        }
    }
}

pub struct MockLlm {
    cfg: MockLlmConfig,
    rng: Mutex<StdRng>,
    current: AtomicUsize,
    peak: AtomicUsize,
}

struct ConcurrencyGuard<'a> {
    current: &'a AtomicUsize,
}

impl Drop for ConcurrencyGuard<'_> {
    fn drop(&mut self) {
        self.current.fetch_sub(1, Ordering::SeqCst);
    }
}

const WORDS: &[&str] = &[
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel",
];

impl MockLlm {
    pub fn new(cfg: MockLlmConfig) -> Self {
        let rng = match cfg.seed {
            Some(s) => StdRng::seed_from_u64(s),
            None => StdRng::from_entropy(),
        };
        Self {
            cfg,
            rng: Mutex::new(rng),
            current: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        }
    }

    pub fn current_concurrent(&self) -> usize {
        self.current.load(Ordering::SeqCst)
    }

    pub fn peak_concurrent(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl LlmBackend for MockLlm {
    async fn complete(
        &self,
        _agent_id: AgentId,
        messages: &[Message],
    ) -> Result<LlmResponse, String> {
        let now_cur = self.current.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now_cur, Ordering::SeqCst);
        let _guard = ConcurrencyGuard {
            current: &self.current,
        };

        let rounds = messages
            .iter()
            .filter(|m| m.role == Role::Assistant && !m.tool_calls.is_empty())
            .count() as u32;

        let total_chars: usize = messages.iter().map(|m| m.content.len()).sum();
        let usage = Usage {
            prompt_tokens: (total_chars / 4) as u32,
            completion_tokens: 20,
        };

        let (delay_ms, should_error, do_tools, calls) = {
            let mut rng = self.rng.lock().unwrap();
            let (lo, hi) = self.cfg.latency_ms;
            let delay = if lo >= hi { lo } else { rng.gen_range(lo..=hi) };
            let err = rng.gen::<f64>() < self.cfg.error_prob;
            let tools = !err
                && rounds < self.cfg.max_tool_rounds
                && !self.cfg.tool_names.is_empty()
                && self.cfg.max_parallel_calls > 0
                && rng.gen::<f64>() < self.cfg.tool_call_prob;

            let mut calls = Vec::new();
            if tools {
                let count = rng.gen_range(1..=self.cfg.max_parallel_calls);
                for _ in 0..count {
                    let idx = rng.gen_range(0..self.cfg.tool_names.len());
                    let name = self.cfg.tool_names[idx].clone();
                    let args = if name == SLEEP_TOOL {
                        let (slo, shi) = self.cfg.sleep_secs;
                        let secs = if slo >= shi {
                            slo
                        } else {
                            rng.gen_range(slo..=shi)
                        };
                        json!({ "seconds": secs })
                    } else {
                        let w = WORDS[rng.gen_range(0..WORDS.len())];
                        json!({ "query": w })
                    };
                    calls.push(ToolCallRequest { name, args });
                }
            }
            (delay, err, tools, calls)
        };

        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }

        if should_error {
            return Err("mock llm error".to_string());
        }

        if do_tools {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls,
                usage,
            })
        } else {
            Ok(LlmResponse::Final {
                text: format!("Finished after {rounds} tool rounds"),
                usage,
            })
        }
    }
}

#[derive(Clone, Debug)]
pub struct MockToolsConfig {
    pub duration_ms: (u64, u64),
    pub fail_prob: f64,
    pub seed: Option<u64>,
}

impl Default for MockToolsConfig {
    fn default() -> Self {
        Self {
            duration_ms: (10, 50),
            fail_prob: 0.0,
            seed: None,
        }
    }
}

pub struct MockTools {
    cfg: MockToolsConfig,
    rng: Mutex<StdRng>,
}

impl MockTools {
    pub fn new(cfg: MockToolsConfig) -> Self {
        let rng = match cfg.seed {
            Some(s) => StdRng::seed_from_u64(s),
            None => StdRng::from_entropy(),
        };
        Self {
            cfg,
            rng: Mutex::new(rng),
        }
    }
}

#[async_trait]
impl ToolExecutor for MockTools {
    async fn run(
        &self,
        name: &str,
        _args: &serde_json::Value,
    ) -> Result<ToolOutcome, String> {
        let (delay_ms, fail) = {
            let mut rng = self.rng.lock().unwrap();
            let (lo, hi) = self.cfg.duration_ms;
            let delay = if lo >= hi { lo } else { rng.gen_range(lo..=hi) };
            let fail = rng.gen::<f64>() < self.cfg.fail_prob;
            (delay, fail)
        };

        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }

        if fail {
            Err("mock tool failure".to_string())
        } else {
            Ok(ToolOutcome::Done(format!("result of {name}")))
        }
    }

    fn is_idempotent(&self, _name: &str) -> bool {
        true
    }
}
