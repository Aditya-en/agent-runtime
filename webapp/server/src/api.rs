use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_runtime::{Config, LlmBackend, Runtime, Status, ToolExecutor};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;

use crate::backend::{DemoTools, SwitchableLlm, SYSTEM_PROMPT};
use crate::sampler::HistoryBuffer;

#[derive(Clone, Debug)]
pub struct Settings {
    pub port: u16,
    pub db_path: String,
    pub max_in_flight_llm: usize,
    pub max_turns: u32,
    pub max_total_agents: u64,
    pub max_launch: usize,
    pub max_launch_real: usize,
    pub mock_llm_latency_ms: (u64, u64),
    pub mock_tool_ms: (u64, u64),
    pub mock_sleep_secs: (f64, f64),
    pub openai_base_url: Option<String>,
    pub openai_api_key: Option<String>,
    pub openai_model: Option<String>,
    pub admin_token: Option<String>,
}

fn env_parse<T: std::str::FromStr>(key: &str, default: T) -> T {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn env_pair_u64(key: &str, default: (u64, u64)) -> (u64, u64) {
    std::env::var(key)
        .ok()
        .and_then(|v| {
            let mut parts = v.split(',');
            let a = parts.next()?.trim().parse().ok()?;
            let b = parts.next()?.trim().parse().ok()?;
            Some((a, b))
        })
        .unwrap_or(default)
}

fn env_pair_f64(key: &str, default: (f64, f64)) -> (f64, f64) {
    std::env::var(key)
        .ok()
        .and_then(|v| {
            let mut parts = v.split(',');
            let a = parts.next()?.trim().parse().ok()?;
            let b = parts.next()?.trim().parse().ok()?;
            Some((a, b))
        })
        .unwrap_or(default)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            port: 8080,
            db_path: "./data/runtime.db".to_string(),
            max_in_flight_llm: 16,
            max_turns: 30,
            max_total_agents: 20_000,
            max_launch: 5000,
            max_launch_real: 100,
            mock_llm_latency_ms: (300, 1200),
            mock_tool_ms: (1000, 6000),
            mock_sleep_secs: (1.0, 4.0),
            openai_base_url: None,
            openai_api_key: None,
            openai_model: None,
            admin_token: None,
        }
    }
}

impl Settings {
    pub fn from_env() -> Self {
        let d = Self::default();
        let openai_base_url = std::env::var("OPENAI_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let openai_api_key = std::env::var("OPENAI_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let openai_model = std::env::var("OPENAI_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        if openai_base_url.is_some() && openai_model.is_none() {
            panic!("OPENAI_MODEL is required when OPENAI_BASE_URL is set");
        }
        let admin_token = std::env::var("ADMIN_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());

        Self {
            port: env_parse("PORT", d.port),
            db_path: std::env::var("DB_PATH").unwrap_or(d.db_path),
            max_in_flight_llm: env_parse("MAX_IN_FLIGHT_LLM", d.max_in_flight_llm),
            max_turns: env_parse("MAX_TURNS", d.max_turns),
            max_total_agents: env_parse("MAX_TOTAL_AGENTS", d.max_total_agents),
            max_launch: env_parse("MAX_LAUNCH", d.max_launch),
            max_launch_real: env_parse("MAX_LAUNCH_REAL", d.max_launch_real),
            mock_llm_latency_ms: env_pair_u64("MOCK_LLM_LATENCY_MS", d.mock_llm_latency_ms),
            mock_tool_ms: env_pair_u64("MOCK_TOOL_MS", d.mock_tool_ms),
            mock_sleep_secs: env_pair_f64("MOCK_SLEEP_SECS", d.mock_sleep_secs),
            openai_base_url,
            openai_api_key,
            openai_model,
            admin_token,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub runtime: Arc<RwLock<Runtime>>,
    pub llm: Arc<SwitchableLlm>,
    pub tools: Arc<DemoTools>,
    pub settings: Settings,
    pub runtime_cfg: Config,
    pub history: HistoryBuffer,
    pub started_at: Instant,
}

impl AppState {
    async fn rt(&self) -> Runtime {
        self.runtime.read().await.clone()
    }
}

struct ApiError(StatusCode, String);

impl ApiError {
    fn bad_request(msg: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, msg.into())
    }
    fn not_found(msg: impl Into<String>) -> Self {
        Self(StatusCode::NOT_FOUND, msg.into())
    }
    fn conflict(msg: impl Into<String>) -> Self {
        Self(StatusCode::CONFLICT, msg.into())
    }
    fn forbidden(msg: impl Into<String>) -> Self {
        Self(StatusCode::FORBIDDEN, msg.into())
    }
    fn internal(e: impl std::fmt::Display) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

pub fn build_app(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers([
            header::CONTENT_TYPE,
            HeaderName::from_static("x-admin-token"),
        ]);

    Router::new()
        .route("/api/health", get(health))
        .route("/api/stats", get(get_stats))
        .route("/api/stats/history", get(get_history))
        .route("/api/tenants", get(get_tenants))
        .route("/api/agents", get(list_agents))
        .route("/api/agents/:id", get(get_agent))
        .route(
            "/api/agents/launch",
            post(launch_agents).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/api/backend", get(get_backend))
        .route("/api/backend/mode", post(set_backend_mode))
        .route("/api/inbox", get(get_inbox))
        .route("/api/tool-calls/:id/complete", post(complete_tool_call))
        .route("/api/admin/reset", post(admin_reset))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn get_stats(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let rt = state.rt().await;
    let stats = rt.stats().await.map_err(ApiError::internal)?;
    Ok(Json(json!({
        "stats": stats,
        "mode": state.llm.mode(),
        "uptime_secs": state.started_at.elapsed().as_secs(),
    })))
}

async fn get_history(State(state): State<AppState>) -> Json<Value> {
    let points: Vec<_> = state.history.lock().unwrap().iter().cloned().collect();
    Json(json!({ "points": points }))
}

async fn get_tenants(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let rt = state.rt().await;
    let tenants = rt.tenant_stats().await.map_err(ApiError::internal)?;
    Ok(Json(json!({ "tenants": tenants })))
}

#[derive(Deserialize)]
struct ListAgentsQuery {
    tenant: Option<String>,
    status: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn list_agents(
    State(state): State<AppState>,
    Query(q): Query<ListAgentsQuery>,
) -> Result<Json<Value>, ApiError> {
    let status = match q.status.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(Status::parse(s).map_err(|_| ApiError::bad_request("invalid status"))?),
        None => None,
    };
    let limit = q.limit.unwrap_or(50).min(200);
    let offset = q.offset.unwrap_or(0);
    let tenant = q.tenant.as_deref().filter(|s| !s.is_empty());
    let rt = state.rt().await;
    let agents = rt
        .list_agents(tenant, status, limit, offset)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!({ "agents": agents })))
}

async fn get_agent(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let rt = state.rt().await;
    let agent = rt
        .get_agent(id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("agent not found"))?;
    let messages = rt.get_messages(id).await.map_err(ApiError::internal)?;
    let tool_calls = rt.get_tool_calls(id).await.map_err(ApiError::internal)?;
    Ok(Json(json!({
        "agent": agent,
        "messages": messages,
        "tool_calls": tool_calls,
    })))
}

#[derive(Deserialize)]
struct LaunchReq {
    tenant: String,
    count: usize,
    goal: Option<String>,
}

fn valid_tenant(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 32
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

async fn launch_agents(
    State(state): State<AppState>,
    Json(req): Json<LaunchReq>,
) -> Result<Json<Value>, ApiError> {
    if !valid_tenant(&req.tenant) {
        return Err(ApiError::bad_request(
            "tenant must match ^[A-Za-z0-9_-]{1,32}$",
        ));
    }
    let max_launch = if state.llm.mode() == "gpu" {
        state.settings.max_launch_real
    } else {
        state.settings.max_launch
    };
    if req.count == 0 || req.count > max_launch {
        return Err(ApiError::bad_request(format!(
            "count must be between 1 and {max_launch}"
        )));
    }

    let rt = state.rt().await;
    let stats = rt.stats().await.map_err(ApiError::internal)?;
    if stats.total + req.count as u64 > state.settings.max_total_agents {
        return Err(ApiError::conflict("max total agents exceeded"));
    }

    let goal: String = req
        .goal
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Fetch https://example.com, tell me the page title, then finish.")
        .chars()
        .take(2000)
        .collect();

    let ids = rt
        .create_agents(&req.tenant, req.count, SYSTEM_PROMPT, &goal)
        .await
        .map_err(ApiError::internal)?;

    Ok(Json(json!({
        "launched": ids.len(),
        "first_id": ids.first().copied(),
        "last_id": ids.last().copied(),
    })))
}

async fn get_backend(State(state): State<AppState>) -> Json<Value> {
    let mode = state.llm.mode();
    let max_launch = if mode == "gpu" {
        state.settings.max_launch_real
    } else {
        state.settings.max_launch
    };
    let real_healthy = state.llm.check_health().await;
    Json(json!({
        "mode": mode,
        "real_configured": state.llm.real_configured(),
        "real_healthy": real_healthy,
        "model": state.llm.model(),
        "max_launch": max_launch,
    }))
}

#[derive(Deserialize)]
struct ModeReq {
    mode: String,
}

async fn set_backend_mode(
    State(state): State<AppState>,
    Json(req): Json<ModeReq>,
) -> Result<Json<Value>, ApiError> {
    match req.mode.as_str() {
        "mock" => {
            state
                .llm
                .set_real(false)
                .await
                .map_err(ApiError::conflict)?;
        }
        "gpu" => {
            state
                .llm
                .set_real(true)
                .await
                .map_err(ApiError::conflict)?;
        }
        _ => return Err(ApiError::bad_request("mode must be 'mock' or 'gpu'")),
    }
    Ok(Json(json!({ "mode": state.llm.mode() })))
}

#[derive(Serialize)]
struct InboxItem {
    tool_call_id: i64,
    agent_id: i64,
    question: String,
    created_at: i64,
}

async fn get_inbox(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let rt = state.rt().await;
    let calls = rt
        .list_tool_calls(Some("pending"), Some("ask_human"), 200)
        .await
        .map_err(ApiError::internal)?;
    let items: Vec<InboxItem> = calls
        .into_iter()
        .map(|tc| {
            let question = tc
                .args
                .get("question")
                .and_then(|q| q.as_str())
                .unwrap_or("")
                .to_string();
            InboxItem {
                tool_call_id: tc.id,
                agent_id: tc.agent_id,
                question,
                created_at: tc.created_at,
            }
        })
        .collect();
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
struct CompleteReq {
    result: String,
}

async fn complete_tool_call(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<CompleteReq>,
) -> Result<Json<Value>, ApiError> {
    if req.result.chars().count() > 4000 {
        return Err(ApiError::bad_request("result exceeds 4000 characters"));
    }
    let rt = state.rt().await;
    let changed = rt
        .complete_tool_call(id, Ok(req.result))
        .await
        .map_err(ApiError::internal)?;
    if !changed {
        return Err(ApiError::conflict("tool call is not pending"));
    }
    Ok(Json(json!({ "ok": true })))
}

async fn admin_reset(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let expected = state
        .settings
        .admin_token
        .as_deref()
        .ok_or_else(|| ApiError::not_found("reset disabled"))?;

    let provided = headers
        .get("x-admin-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if provided != expected {
        return Err(ApiError::forbidden("invalid admin token"));
    }

    let mut guard = state.runtime.write().await;
    guard.stop().await;

    let dummy_llm: Arc<dyn LlmBackend> = state.llm.clone();
    let dummy_tools: Arc<dyn ToolExecutor> = state.tools.clone();
    let old = std::mem::replace(
        &mut *guard,
        Runtime::open(":memory:", dummy_llm.clone(), dummy_tools.clone(), state.runtime_cfg.clone())
            .await
            .map_err(ApiError::internal)?,
    );
    drop(old);

    tokio::time::sleep(Duration::from_millis(500)).await;

    let db_path = &state.settings.db_path;
    if db_path != ":memory:" {
        let _ = std::fs::remove_file(db_path);
        let _ = std::fs::remove_file(format!("{db_path}-wal"));
        let _ = std::fs::remove_file(format!("{db_path}-shm"));
    }

    let fresh = Runtime::open(db_path, dummy_llm, dummy_tools, state.runtime_cfg.clone())
        .await
        .map_err(ApiError::internal)?;
    fresh.start().await.map_err(ApiError::internal)?;
    *guard = fresh;
    drop(guard);

    state.history.lock().unwrap().clear();

    Ok(Json(json!({ "ok": true })))
}
