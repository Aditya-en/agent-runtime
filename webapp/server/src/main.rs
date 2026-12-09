use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use agent_runtime::{
    Config, MockLlm, MockLlmConfig, MockTools, MockToolsConfig, Runtime, SLEEP_TOOL,
};
use tokio::sync::RwLock;

use agent_server::api::{build_app, AppState, Settings};
use agent_server::backend::{DemoTools, SwitchableLlm};
use agent_server::sampler::{new_history_buffer, spawn_sampler};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let settings = Settings::from_env();

    if settings.db_path != ":memory:" {
        if let Some(parent) = Path::new(&settings.db_path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
    }

    let runtime_cfg = Config {
        max_in_flight_llm: settings.max_in_flight_llm,
        max_turns: settings.max_turns,
        max_retries: 5,
        retry_backoff_ms: 2000,
        ..Default::default()
    };

    let mock_llm = Arc::new(MockLlm::new(MockLlmConfig {
        latency_ms: settings.mock_llm_latency_ms,
        tool_call_prob: 0.85,
        max_tool_rounds: 3,
        max_parallel_calls: 3,
        tool_names: vec![
            "search".to_string(),
            "fetch".to_string(),
            SLEEP_TOOL.to_string(),
        ],
        sleep_secs: settings.mock_sleep_secs,
        error_prob: 0.0,
        seed: None,
    }));

    let llm = Arc::new(SwitchableLlm::new(
        mock_llm,
        settings.openai_base_url.clone(),
        settings.openai_api_key.clone(),
        settings.openai_model.clone(),
    ));

    let tools = Arc::new(DemoTools::new(MockTools::new(MockToolsConfig {
        duration_ms: settings.mock_tool_ms,
        fail_prob: 0.02,
        seed: None,
    })));

    let rt = Runtime::open(&settings.db_path, llm.clone(), tools.clone(), runtime_cfg.clone())
        .await?;
    rt.start().await?;

    let runtime = Arc::new(RwLock::new(rt));
    let history = new_history_buffer();
    spawn_sampler(runtime.clone(), history.clone());

    let state = AppState {
        runtime,
        llm,
        tools,
        settings: settings.clone(),
        runtime_cfg,
        history,
        started_at: Instant::now(),
    };

    let app = build_app(state);
    let addr = format!("0.0.0.0:{}", settings.port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("listening on {addr}");
    axum::serve(listener, app).await?;
    Ok(())
}
