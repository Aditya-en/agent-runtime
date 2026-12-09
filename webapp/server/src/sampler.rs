use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use agent_runtime::Runtime;
use serde::Serialize;
use tokio::sync::RwLock;

#[derive(Clone, Debug, Serialize)]
pub struct HistoryPoint {
    pub t: i64,
    pub ready: u64,
    pub thinking: u64,
    pub waiting: u64,
    pub done: u64,
    pub failed: u64,
    pub pending_tool_calls: u64,
    pub in_flight_llm: usize,
    pub llm_calls_per_sec: f64,
    pub tokens_per_sec: f64,
}

pub type HistoryBuffer = Arc<Mutex<VecDeque<HistoryPoint>>>;

pub fn new_history_buffer() -> HistoryBuffer {
    Arc::new(Mutex::new(VecDeque::with_capacity(600)))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn spawn_sampler(runtime: Arc<RwLock<Runtime>>, history: HistoryBuffer) {
    tokio::spawn(async move {
        let mut prev_calls: Option<u64> = None;
        let mut prev_tokens: Option<u64> = None;
        let mut prev_at: Option<Instant> = None;

        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;

            let rt = {
                let guard = runtime.read().await;
                guard.clone()
            };
            let Ok(stats) = rt.stats().await else {
                continue;
            };

            let now = Instant::now();
            let total_tokens = stats.prompt_tokens_total + stats.completion_tokens_total;
            let (llm_calls_per_sec, tokens_per_sec) = match (prev_calls, prev_tokens, prev_at) {
                (Some(pc), Some(pt), Some(pa)) => {
                    let dt = now.duration_since(pa).as_secs_f64().max(0.001);
                    let dc = stats.llm_calls_total.saturating_sub(pc) as f64;
                    let dtok = total_tokens.saturating_sub(pt) as f64;
                    (dc / dt, dtok / dt)
                }
                _ => (0.0, 0.0),
            };

            prev_calls = Some(stats.llm_calls_total);
            prev_tokens = Some(total_tokens);
            prev_at = Some(now);

            let point = HistoryPoint {
                t: now_ms(),
                ready: stats.ready,
                thinking: stats.thinking,
                waiting: stats.waiting,
                done: stats.done,
                failed: stats.failed,
                pending_tool_calls: stats.pending_tool_calls,
                in_flight_llm: stats.in_flight_llm,
                llm_calls_per_sec,
                tokens_per_sec,
            };

            let mut buf = history.lock().unwrap();
            if buf.len() >= 600 {
                buf.pop_front();
            }
            buf.push_back(point);
        }
    });
}
