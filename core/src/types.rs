use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde::Serialize;

pub type AgentId = i64;
pub type ToolCallId = i64;

pub const SLEEP_TOOL: &str = "sleep";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ready,
    Thinking,
    Waiting,
    Done,
    Failed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ready => "ready",
            Status::Thinking => "thinking",
            Status::Waiting => "waiting",
            Status::Done => "done",
            Status::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "ready" => Ok(Status::Ready),
            "thinking" => Ok(Status::Thinking),
            "waiting" => Ok(Status::Waiting),
            "done" => Ok(Status::Done),
            "failed" => Ok(Status::Failed),
            _ => Err(anyhow!("unknown status: {s}")),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "system" => Ok(Role::System),
            "user" => Ok(Role::User),
            "assistant" => Ok(Role::Assistant),
            "tool" => Ok(Role::Tool),
            _ => Err(anyhow!("unknown role: {s}")),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ToolCall {
    pub id: ToolCallId,
    pub name: String,
    pub args: serde_json::Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<ToolCallId>,
}

#[derive(Clone, Debug)]
pub struct ToolCallRequest {
    pub name: String,
    pub args: serde_json::Value,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
}

#[derive(Clone, Debug)]
pub enum LlmResponse {
    Final {
        text: String,
        usage: Usage,
    },
    ToolCalls {
        text: String,
        calls: Vec<ToolCallRequest>,
        usage: Usage,
    },
}

#[async_trait]
pub trait LlmBackend: Send + Sync {
    async fn complete(
        &self,
        agent_id: AgentId,
        messages: &[Message],
    ) -> std::result::Result<LlmResponse, String>;
}

#[derive(Clone, Debug)]
pub enum ToolOutcome {
    Done(String),
    Deferred,
}

#[async_trait]
pub trait ToolExecutor: Send + Sync {
    async fn run(
        &self,
        name: &str,
        args: &serde_json::Value,
    ) -> std::result::Result<ToolOutcome, String>;

    fn is_idempotent(&self, _name: &str) -> bool {
        false
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub max_in_flight_llm: usize,
    pub scheduler_tick_ms: u64,
    pub sweeper_interval_ms: u64,
    pub llm_timeout_ms: u64,
    pub tool_deadline_ms: u64,
    pub max_retries: u32,
    pub retry_backoff_ms: u64,
    pub max_turns: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_in_flight_llm: 32,
            scheduler_tick_ms: 200,
            sweeper_interval_ms: 1000,
            llm_timeout_ms: 120_000,
            tool_deadline_ms: 300_000,
            max_retries: 3,
            retry_backoff_ms: 1000,
            max_turns: 20,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AgentInfo {
    pub id: AgentId,
    pub tenant_id: String,
    pub status: Status,
    pub retry_count: u32,
    pub turns: u32,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToolCallInfo {
    pub id: ToolCallId,
    pub agent_id: AgentId,
    pub idx: u32,
    pub name: String,
    pub args: serde_json::Value,
    pub status: String,
    pub result: Option<String>,
    pub created_at: i64,
    pub completed_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Stats {
    pub ready: u64,
    pub thinking: u64,
    pub waiting: u64,
    pub done: u64,
    pub failed: u64,
    pub total: u64,
    pub in_flight_llm: usize,
    pub max_in_flight_llm: usize,
    pub pending_tool_calls: u64,
    pub ready_by_tenant: Vec<(String, u64)>,
    pub llm_calls_total: u64,
    pub prompt_tokens_total: u64,
    pub completion_tokens_total: u64,
    pub llm_latency_ms_avg: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TenantStats {
    pub tenant_id: String,
    pub ready: u64,
    pub thinking: u64,
    pub waiting: u64,
    pub done: u64,
    pub failed: u64,
}
