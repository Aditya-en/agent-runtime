use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_runtime::{
    AgentId, Config, LlmBackend, LlmResponse, Message, MockLlm, MockLlmConfig, MockTools,
    MockToolsConfig, Role, Runtime, ToolCallRequest, Usage,
};
use agent_server::api::{build_app, AppState, Settings};
use agent_server::backend::{DemoTools, SwitchableLlm};
use agent_server::sampler::new_history_buffer;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio::sync::RwLock;
use tower::ServiceExt;

fn fast_cfg() -> Config {
    Config {
        max_in_flight_llm: 8,
        scheduler_tick_ms: 10,
        sweeper_interval_ms: 20,
        retry_backoff_ms: 10,
        ..Default::default()
    }
}

async fn make_state(llm_inner: Arc<dyn LlmBackend>, settings: Settings) -> AppState {
    let cfg = fast_cfg();
    let llm = Arc::new(SwitchableLlm::new(
        llm_inner,
        settings.openai_base_url.clone(),
        settings.openai_api_key.clone(),
        settings.openai_model.clone(),
    ));
    let tools = Arc::new(DemoTools::new(MockTools::new(MockToolsConfig {
        duration_ms: (1, 5),
        fail_prob: 0.0,
        seed: Some(1),
    })));
    let rt = Runtime::open(&settings.db_path, llm.clone(), tools.clone(), cfg.clone())
        .await
        .unwrap();
    rt.start().await.unwrap();
    AppState {
        runtime: Arc::new(RwLock::new(rt)),
        llm,
        tools,
        settings,
        runtime_cfg: cfg,
        history: new_history_buffer(),
        started_at: Instant::now(),
    }
}

async fn json_req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(b.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val: Value = serde_json::from_slice(&bytes).unwrap();
    (status, val)
}

#[tokio::test(flavor = "multi_thread")]
async fn launch_validation() {
    let llm = Arc::new(MockLlm::new(MockLlmConfig {
        latency_ms: (1, 2),
        tool_call_prob: 0.0,
        max_tool_rounds: 0,
        ..Default::default()
    }));
    let settings = Settings {
        db_path: ":memory:".into(),
        max_launch: 10,
        max_total_agents: 5,
        ..Default::default()
    };
    let state = make_state(llm, settings).await;
    let app = build_app(state);

    let (st, v) = json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "bad tenant!", "count": 1})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v.get("error").is_some());

    let (st, v) = json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "ok", "count": 0})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v.get("error").is_some());

    let (st, v) = json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "ok", "count": 11})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v.get("error").is_some());

    let (st, v) = json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "ok", "count": 6})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(v.get("error").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn launch_mock_agents_complete() {
    let llm = Arc::new(MockLlm::new(MockLlmConfig {
        latency_ms: (1, 5),
        tool_call_prob: 0.3,
        max_tool_rounds: 1,
        max_parallel_calls: 1,
        tool_names: vec!["search".into()],
        ..Default::default()
    }));
    let settings = Settings {
        db_path: ":memory:".into(),
        ..Default::default()
    };
    let state = make_state(llm, settings).await;
    let app = build_app(state);

    let (st, v) = json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "demo", "count": 30})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["launched"], 30);

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (_, s) = json_req(&app, "GET", "/api/stats", None, &[]).await;
        let done = s["stats"]["done"].as_u64().unwrap();
        let failed = s["stats"]["failed"].as_u64().unwrap();
        if done + failed == 30 {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for 30 agents");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (st, list) = json_req(&app, "GET", "/api/agents?limit=200", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["agents"].as_array().unwrap().len(), 30);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_detail() {
    let llm = Arc::new(MockLlm::new(MockLlmConfig {
        latency_ms: (1, 2),
        tool_call_prob: 0.0,
        max_tool_rounds: 0,
        ..Default::default()
    }));
    let settings = Settings {
        db_path: ":memory:".into(),
        ..Default::default()
    };
    let state = make_state(llm, settings).await;
    let app = build_app(state);

    let (_, launched) = json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "demo", "count": 1, "goal": "my goal"})),
        &[],
    )
    .await;
    let id = launched["first_id"].as_i64().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (st, detail) = json_req(&app, "GET", &format!("/api/agents/{id}"), None, &[]).await;
        assert_eq!(st, StatusCode::OK);
        if detail["agent"]["status"] == "done" {
            let msgs = detail["messages"].as_array().unwrap();
            assert_eq!(msgs[0]["role"], "system");
            assert_eq!(msgs[1]["role"], "user");
            assert_eq!(msgs[1]["content"], "my goal");
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (st, _) = json_req(&app, "GET", "/api/agents/999999", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

struct AskHumanLlm;
#[async_trait]
impl LlmBackend for AskHumanLlm {
    async fn complete(&self, _agent_id: AgentId, messages: &[Message]) -> Result<LlmResponse, String> {
        if messages.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "got it".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: "ask_human".into(),
                    args: json!({"question": "favorite color?"}),
                }],
                usage: Usage::default(),
            })
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_human_flow() {
    let settings = Settings {
        db_path: ":memory:".into(),
        ..Default::default()
    };
    let state = make_state(Arc::new(AskHumanLlm), settings).await;
    let app = build_app(state);

    let (st, launched) = json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "demo", "count": 1})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let agent_id = launched["first_id"].as_i64().unwrap();

    let tc_id = {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (st, inbox) = json_req(&app, "GET", "/api/inbox", None, &[]).await;
            assert_eq!(st, StatusCode::OK);
            let items = inbox["items"].as_array().unwrap();
            if !items.is_empty() {
                assert_eq!(items[0]["question"], "favorite color?");
                assert_eq!(items[0]["agent_id"], agent_id);
                break items[0]["tool_call_id"].as_i64().unwrap();
            }
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    let (st, _) = json_req(
        &app,
        "POST",
        &format!("/api/tool-calls/{tc_id}/complete"),
        Some(json!({"result": "blue"})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, detail) = json_req(&app, "GET", &format!("/api/agents/{agent_id}"), None, &[]).await;
        if detail["agent"]["status"] == "done" {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (st2, _) = json_req(
        &app,
        "POST",
        &format!("/api/tool-calls/{tc_id}/complete"),
        Some(json!({"result": "red"})),
        &[],
    )
    .await;
    assert_eq!(st2, StatusCode::CONFLICT);

    let (_, inbox) = json_req(&app, "GET", "/api/inbox", None, &[]).await;
    assert!(inbox["items"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn mode_switch_requires_config() {
    let llm = Arc::new(MockLlm::new(MockLlmConfig::default()));
    let settings = Settings {
        db_path: ":memory:".into(),
        openai_base_url: None,
        openai_model: None,
        ..Default::default()
    };
    let state = make_state(llm, settings).await;
    let app = build_app(state);

    let (st, _) = json_req(
        &app,
        "POST",
        "/api/backend/mode",
        Some(json!({"mode": "gpu"})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (_, b) = json_req(&app, "GET", "/api/backend", None, &[]).await;
    assert_eq!(b["mode"], "mock");
}

#[tokio::test(flavor = "multi_thread")]
async fn tenants_endpoint() {
    let llm = Arc::new(MockLlm::new(MockLlmConfig {
        latency_ms: (1, 2),
        tool_call_prob: 0.0,
        max_tool_rounds: 0,
        ..Default::default()
    }));
    let settings = Settings {
        db_path: ":memory:".into(),
        ..Default::default()
    };
    let state = make_state(llm, settings).await;
    let app = build_app(state);

    json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "t_a", "count": 2})),
        &[],
    )
    .await;
    json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "t_b", "count": 3})),
        &[],
    )
    .await;

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, s) = json_req(&app, "GET", "/api/stats", None, &[]).await;
        if s["stats"]["done"] == 5 {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (st, v) = json_req(&app, "GET", "/api/tenants", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let tenants = v["tenants"].as_array().unwrap();
    assert_eq!(tenants.len(), 2);
    assert_eq!(tenants[0]["tenant_id"], "t_a");
    assert_eq!(tenants[0]["done"], 2);
    assert_eq!(tenants[1]["tenant_id"], "t_b");
    assert_eq!(tenants[1]["done"], 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_requires_token() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();

    let llm = Arc::new(MockLlm::new(MockLlmConfig {
        latency_ms: (1, 2),
        tool_call_prob: 0.0,
        max_tool_rounds: 0,
        ..Default::default()
    }));
    let settings = Settings {
        db_path,
        admin_token: Some("secret123".into()),
        ..Default::default()
    };
    let state = make_state(llm, settings).await;
    let app = build_app(state);

    json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "demo", "count": 2})),
        &[],
    )
    .await;

    let (st, _) = json_req(
        &app,
        "POST",
        "/api/admin/reset",
        None,
        &[("x-admin-token", "wrong")],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = json_req(
        &app,
        "POST",
        "/api/admin/reset",
        None,
        &[("x-admin-token", "secret123")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (_, s) = json_req(&app, "GET", "/api/stats", None, &[]).await;
    assert_eq!(s["stats"]["total"], 0);

    let (st, v) = json_req(
        &app,
        "POST",
        "/api/agents/launch",
        Some(json!({"tenant": "demo", "count": 1})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["launched"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn cors_preflight() {
    let llm = Arc::new(MockLlm::new(MockLlmConfig::default()));
    let settings = Settings {
        db_path: ":memory:".into(),
        ..Default::default()
    };
    let state = make_state(llm, settings).await;
    let app = build_app(state);

    let req = Request::builder()
        .method("OPTIONS")
        .uri("/api/agents/launch")
        .header("origin", "https://example.pages.dev")
        .header("access-control-request-method", "POST")
        .header("access-control-request-headers", "content-type, x-admin-token")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert!(resp.status().is_success());
    let h = resp.headers();
    assert_eq!(
        h.get("access-control-allow-origin").and_then(|v| v.to_str().ok()),
        Some("*")
    );
    let methods = h
        .get("access-control-allow-methods")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(methods.contains("POST"));
    assert!(methods.contains("GET"));
    assert!(methods.contains("OPTIONS"));
    let allow_headers = h
        .get("access-control-allow-headers")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(allow_headers.contains("content-type"));
    assert!(allow_headers.contains("x-admin-token"));
}
