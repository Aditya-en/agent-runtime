mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_runtime::{
    LlmResponse, MockLlm, MockLlmConfig, MockTools, MockToolsConfig, Role, Runtime, Status,
    ToolCallRequest, ToolOutcome, Usage, SLEEP_TOOL,
};
use common::{fast_config, open_test_runtime, wait_until, ScriptedLlm, ScriptedTools};
use serde_json::json;
use tempfile::NamedTempFile;

#[tokio::test(flavor = "multi_thread")]
async fn simple_final() {
    let llm = Arc::new(ScriptedLlm::new(|_, _| {
        Ok(LlmResponse::Final {
            text: "hello!".into(),
            usage: Usage {
                prompt_tokens: 10,
                completion_tokens: 5,
            },
        })
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("ok".into()))));
    let rt = open_test_runtime(llm, tools, fast_config()).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    let info = rt.get_agent(id).await.unwrap().unwrap();
    assert_eq!(info.turns, 1);
    let msgs = rt.get_messages(id).await.unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[0].role, Role::System);
    assert_eq!(msgs[1].role, Role::User);
    assert_eq!(msgs[2].role, Role::Assistant);
    assert_eq!(msgs[2].content, "hello!");

    let stats = rt.stats().await.unwrap();
    assert_eq!(stats.llm_calls_total, 1);
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_round_trip() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "done".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: "echo".into(),
                    args: json!({"x": 1}),
                }],
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|name, _| {
        Ok(ToolOutcome::Done(format!("ran {name}")))
    }));
    let rt = open_test_runtime(llm, tools, fast_config()).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    let msgs = rt.get_messages(id).await.unwrap();
    assert_eq!(msgs.len(), 5);
    assert_eq!(msgs[0].role, Role::System);
    assert_eq!(msgs[1].role, Role::User);
    assert_eq!(msgs[2].role, Role::Assistant);
    assert_eq!(msgs[2].tool_calls.len(), 1);
    assert_eq!(msgs[3].role, Role::Tool);
    assert_eq!(msgs[3].content, "ran echo");
    assert_eq!(msgs[4].role, Role::Assistant);
    assert_eq!(msgs[4].content, "done");
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn parallel_tools_ordering() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "all done".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![
                    ToolCallRequest {
                        name: "t0".into(),
                        args: json!({}),
                    },
                    ToolCallRequest {
                        name: "t1".into(),
                        args: json!({}),
                    },
                    ToolCallRequest {
                        name: "t2".into(),
                        args: json!({}),
                    },
                ],
                usage: Usage::default(),
            })
        }
    }));

    struct DelayTools;
    #[async_trait::async_trait]
    impl agent_runtime::ToolExecutor for DelayTools {
        async fn run(&self, name: &str, _args: &serde_json::Value) -> Result<ToolOutcome, String> {
            let ms = match name {
                "t0" => 150,
                "t1" => 10,
                "t2" => 80,
                _ => 0,
            };
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok(ToolOutcome::Done(format!("res-{name}")))
        }
    }

    let rt = open_test_runtime(llm.clone(), Arc::new(DelayTools), fast_config()).await;
    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    assert_eq!(llm.count(), 2);
    let msgs = rt.get_messages(id).await.unwrap();
    let tool_msgs: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == Role::Tool)
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(tool_msgs, vec!["res-t0", "res-t1", "res-t2"]);
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_completion_race() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "done".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![
                    ToolCallRequest {
                        name: "d1".into(),
                        args: json!({}),
                    },
                    ToolCallRequest {
                        name: "d2".into(),
                        args: json!({}),
                    },
                ],
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Deferred)));
    let rt = open_test_runtime(llm.clone(), tools, fast_config()).await;

    let ids = rt.create_agents("t1", 200, "sys", "usr").await.unwrap();

    wait_until(Duration::from_secs(10), || async {
        let s = rt.stats().await.unwrap();
        s.waiting == 200 && s.pending_tool_calls == 400
    })
    .await;

    for &id in &ids {
        let tcs = rt.get_tool_calls(id).await.unwrap();
        assert_eq!(tcs.len(), 2);
        let (r1, r2) = tokio::join!(
            rt.complete_tool_call(tcs[0].id, Ok("a".into())),
            rt.complete_tool_call(tcs[1].id, Ok("b".into())),
        );
        assert!(r1.unwrap());
        assert!(r2.unwrap());
    }

    wait_until(Duration::from_secs(10), || async {
        rt.stats().await.unwrap().done == 200
    })
    .await;

    assert_eq!(llm.count(), 400);
    for id in ids {
        let msgs = rt.get_messages(id).await.unwrap();
        let tool_count = msgs.iter().filter(|m| m.role == Role::Tool).count();
        assert_eq!(tool_count, 2);
    }
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn complete_is_idempotent() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "done".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: "d".into(),
                    args: json!({}),
                }],
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Deferred)));
    let rt = open_test_runtime(llm, tools, fast_config()).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Waiting
    })
    .await;

    let tcs = rt.get_tool_calls(id).await.unwrap();
    assert_eq!(tcs.len(), 1);
    assert!(rt.complete_tool_call(tcs[0].id, Ok("first".into())).await.unwrap());
    assert!(!rt.complete_tool_call(tcs[0].id, Ok("second".into())).await.unwrap());

    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    let msgs = rt.get_messages(id).await.unwrap();
    let tool_msgs: Vec<_> = msgs.iter().filter(|m| m.role == Role::Tool).collect();
    assert_eq!(tool_msgs.len(), 1);
    assert_eq!(tool_msgs[0].content, "first");
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_failure_visible() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "handled".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: "fail_tool".into(),
                    args: json!({}),
                }],
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Err("boom".into())));
    let rt = open_test_runtime(llm, tools, fast_config()).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    let msgs = rt.get_messages(id).await.unwrap();
    let tool_msg = msgs.iter().find(|m| m.role == Role::Tool).unwrap();
    assert_eq!(tool_msg.content, "Error: boom");
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sleep_timer() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "awake".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: SLEEP_TOOL.into(),
                    args: json!({"seconds": 0.15}),
                }],
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("nope".into()))));
    let rt = open_test_runtime(llm, tools.clone(), fast_config()).await;

    let start = Instant::now();
    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();

    wait_until(Duration::from_secs(2), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Waiting
    })
    .await;

    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    assert!(start.elapsed() >= Duration::from_millis(140));
    assert_eq!(tools.total_runs(), 0);
    let msgs = rt.get_messages(id).await.unwrap();
    let tool_msg = msgs.iter().find(|m| m.role == Role::Tool).unwrap();
    assert_eq!(tool_msg.content, "slept");
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deadline_timeout() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "timed out".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: "slow".into(),
                    args: json!({}),
                }],
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Deferred)));
    let mut cfg = fast_config();
    cfg.tool_deadline_ms = 100;
    let rt = open_test_runtime(llm, tools, cfg).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    let tcs = rt.get_tool_calls(id).await.unwrap();
    assert_eq!(tcs[0].status, "failed");
    assert_eq!(tcs[0].result.as_deref(), Some("tool timeout"));
    let msgs = rt.get_messages(id).await.unwrap();
    let tool_msg = msgs.iter().find(|m| m.role == Role::Tool).unwrap();
    assert!(tool_msg.content.starts_with("Error:"));
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deferred_external_completion() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "done".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: "webhook".into(),
                    args: json!({}),
                }],
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Deferred)));
    let rt = open_test_runtime(llm, tools, fast_config()).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Waiting
    })
    .await;

    let tcs = rt.get_tool_calls(id).await.unwrap();
    assert!(rt.complete_tool_call(tcs[0].id, Ok("hook".into())).await.unwrap());

    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    let msgs = rt.get_messages(id).await.unwrap();
    let tool_msg = msgs.iter().find(|m| m.role == Role::Tool).unwrap();
    assert_eq!(tool_msg.content, "hook");
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn admission_cap() {
    let llm = Arc::new(MockLlm::new(MockLlmConfig {
        latency_ms: (50, 50),
        tool_call_prob: 0.0,
        max_tool_rounds: 0,
        ..Default::default()
    }));
    let tools = Arc::new(MockTools::new(MockToolsConfig::default()));
    let mut cfg = fast_config();
    cfg.max_in_flight_llm = 4;
    let rt = open_test_runtime(llm.clone(), tools, cfg).await;

    rt.create_agents("t1", 50, "sys", "usr").await.unwrap();

    loop {
        let s = rt.stats().await.unwrap();
        assert!(s.thinking <= 4, "thinking exceeded 4: {}", s.thinking);
        assert!(
            s.in_flight_llm <= 4,
            "in_flight_llm exceeded 4: {}",
            s.in_flight_llm
        );
        if s.done == 50 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert_eq!(llm.peak_concurrent(), 4);
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sleeping_agents_hold_no_slot() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        let user = &msgs[1].content;
        if user == "A" {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: "wait".into(),
                    args: json!({}),
                }],
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::Final {
                text: "B done".into(),
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Deferred)));
    let mut cfg = fast_config();
    cfg.max_in_flight_llm = 1;
    let rt = open_test_runtime(llm, tools, cfg).await;

    let a = rt.create_agent("t1", "sys", "A").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        let s = rt.stats().await.unwrap();
        rt.get_agent(a).await.unwrap().unwrap().status == Status::Waiting && s.in_flight_llm == 0
    })
    .await;

    let b = rt.create_agent("t1", "sys", "B").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        let s = rt.stats().await.unwrap();
        rt.get_agent(b).await.unwrap().unwrap().status == Status::Done && s.in_flight_llm == 0
    })
    .await;

    assert_eq!(rt.get_agent(a).await.unwrap().unwrap().status, Status::Waiting);
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tenant_fairness() {
    let llm = Arc::new(
        ScriptedLlm::new(|_, _| {
            Ok(LlmResponse::Final {
                text: "ok".into(),
                usage: Usage::default(),
            })
        })
        .with_delay(Duration::from_millis(20)),
    );
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("ok".into()))));
    let mut cfg = fast_config();
    cfg.max_in_flight_llm = 1;

    let rt = Runtime::open(":memory:", llm.clone(), tools, cfg)
        .await
        .unwrap();
    rt.create_agents("big", 100, "sys", "usr").await.unwrap();
    let small_ids = rt.create_agents("small", 3, "sys", "usr").await.unwrap();
    rt.start().await.unwrap();

    wait_until(Duration::from_secs(10), || async {
        rt.stats().await.unwrap().done == 103
    })
    .await;

    let calls = llm.calls();
    let first_six = &calls[..6];
    for sid in small_ids {
        assert!(
            first_six.contains(&sid),
            "small agent {sid} not in first 6 calls: {first_six:?}"
        );
    }
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn llm_retry_then_success() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let att_clone = attempts.clone();
    let llm = Arc::new(ScriptedLlm::new(move |_, _| {
        let n = att_clone.fetch_add(1, Ordering::SeqCst);
        if n < 2 {
            Err("transient".into())
        } else {
            Ok(LlmResponse::Final {
                text: "ok".into(),
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("ok".into()))));
    let mut cfg = fast_config();
    cfg.max_retries = 3;
    let rt = open_test_runtime(llm, tools, cfg).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    let info = rt.get_agent(id).await.unwrap().unwrap();
    assert_eq!(info.retry_count, 0);
    assert_eq!(rt.stats().await.unwrap().llm_calls_total, 3);
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn llm_retry_exhausted() {
    let llm = Arc::new(ScriptedLlm::new(|_, _| Err("permanent error".into())));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("ok".into()))));
    let mut cfg = fast_config();
    cfg.max_retries = 2;
    let rt = open_test_runtime(llm.clone(), tools, cfg).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Failed
    })
    .await;

    assert_eq!(llm.count(), 3);
    let info = rt.get_agent(id).await.unwrap().unwrap();
    assert_eq!(info.error.as_deref(), Some("permanent error"));
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn max_turns() {
    let llm = Arc::new(ScriptedLlm::new(|_, _| {
        Ok(LlmResponse::ToolCalls {
            text: String::new(),
            calls: vec![ToolCallRequest {
                name: "ping".into(),
                args: json!({}),
            }],
            usage: Usage::default(),
        })
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("pong".into()))));
    let mut cfg = fast_config();
    cfg.max_turns = 3;
    let rt = open_test_runtime(llm.clone(), tools, cfg).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Failed
    })
    .await;

    assert_eq!(llm.count(), 3);
    let info = rt.get_agent(id).await.unwrap().unwrap();
    assert_eq!(info.error.as_deref(), Some("max turns exceeded"));
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn llm_timeout() {
    let llm = Arc::new(
        ScriptedLlm::new(|_, _| {
            Ok(LlmResponse::Final {
                text: "too late".into(),
                usage: Usage::default(),
            })
        })
        .with_delay(Duration::from_millis(200)),
    );
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("ok".into()))));
    let mut cfg = fast_config();
    cfg.llm_timeout_ms = 50;
    cfg.max_retries = 1;
    let rt = open_test_runtime(llm, tools, cfg).await;

    let id = rt.create_agent("t1", "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.get_agent(id).await.unwrap().unwrap().status == Status::Failed
    })
    .await;

    let info = rt.get_agent(id).await.unwrap().unwrap();
    assert_eq!(info.error.as_deref(), Some("llm timeout"));
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_thinking() {
    let tmp = NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();

    let llm1 = Arc::new(
        ScriptedLlm::new(|_, _| {
            Ok(LlmResponse::Final {
                text: "never".into(),
                usage: Usage::default(),
            })
        })
        .with_delay(Duration::from_secs(60)),
    );
    let tools1 = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("ok".into()))));
    let rt1 = open_test_runtime(llm1, tools1, fast_config()).await;
    // Use file-backed runtime instead of :memory:
    rt1.stop().await;
    drop(rt1);

    let llm1 = Arc::new(
        ScriptedLlm::new(|_, _| {
            Ok(LlmResponse::Final {
                text: "never".into(),
                usage: Usage::default(),
            })
        })
        .with_delay(Duration::from_secs(60)),
    );
    let tools1 = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("ok".into()))));
    let rt1 = Runtime::open(&db_path, llm1, tools1, fast_config())
        .await
        .unwrap();
    rt1.start().await.unwrap();
    let id = rt1.create_agent("t1", "sys", "usr").await.unwrap();

    wait_until(Duration::from_secs(5), || async {
        rt1.get_agent(id).await.unwrap().unwrap().status == Status::Thinking
    })
    .await;

    rt1.stop().await;
    drop(rt1);

    let llm2 = Arc::new(ScriptedLlm::new(|_, _| {
        Ok(LlmResponse::Final {
            text: "recovered".into(),
            usage: Usage::default(),
        })
    }));
    let tools2 = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("ok".into()))));
    let rt2 = Runtime::open(&db_path, llm2, tools2, fast_config())
        .await
        .unwrap();
    rt2.start().await.unwrap();

    wait_until(Duration::from_secs(5), || async {
        rt2.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;
    rt2.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_tool_idempotent() {
    let tmp = NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();

    let llm1 = Arc::new(ScriptedLlm::new(|_, _| {
        Ok(LlmResponse::ToolCalls {
            text: String::new(),
            calls: vec![ToolCallRequest {
                name: "idem".into(),
                args: json!({}),
            }],
            usage: Usage::default(),
        })
    }));
    let tools1 = Arc::new(
        ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("never".into())))
            .with_delay(Duration::from_secs(60))
            .with_idempotent(true),
    );
    let rt1 = Runtime::open(&db_path, llm1, tools1, fast_config())
        .await
        .unwrap();
    rt1.start().await.unwrap();
    let id = rt1.create_agent("t1", "sys", "usr").await.unwrap();

    wait_until(Duration::from_secs(5), || async {
        rt1.get_agent(id).await.unwrap().unwrap().status == Status::Waiting
    })
    .await;

    rt1.stop().await;
    drop(rt1);

    let llm2 = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "done".into(),
                usage: Usage::default(),
            })
        } else {
            panic!("should not call tools again");
        }
    }));
    let tools2 = Arc::new(
        ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("re-ran".into()))).with_idempotent(true),
    );
    let rt2 = Runtime::open(&db_path, llm2, tools2.clone(), fast_config())
        .await
        .unwrap();
    rt2.start().await.unwrap();

    wait_until(Duration::from_secs(5), || async {
        rt2.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    assert_eq!(tools2.total_runs(), 1);
    rt2.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_tool_non_idempotent() {
    let tmp = NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();

    let llm1 = Arc::new(ScriptedLlm::new(|_, _| {
        Ok(LlmResponse::ToolCalls {
            text: String::new(),
            calls: vec![ToolCallRequest {
                name: "non_idem".into(),
                args: json!({}),
            }],
            usage: Usage::default(),
        })
    }));
    let tools1 = Arc::new(
        ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("never".into())))
            .with_delay(Duration::from_secs(60))
            .with_idempotent(false),
    );
    let rt1 = Runtime::open(&db_path, llm1, tools1, fast_config())
        .await
        .unwrap();
    rt1.start().await.unwrap();
    let id = rt1.create_agent("t1", "sys", "usr").await.unwrap();

    wait_until(Duration::from_secs(5), || async {
        rt1.get_agent(id).await.unwrap().unwrap().status == Status::Waiting
    })
    .await;

    rt1.stop().await;
    drop(rt1);

    let llm2 = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "done".into(),
                usage: Usage::default(),
            })
        } else {
            panic!("expected tool message");
        }
    }));
    let tools2 = Arc::new(
        ScriptedTools::new(|_, _| Ok(ToolOutcome::Done("should not run".into())))
            .with_idempotent(false),
    );
    let rt2 = Runtime::open(&db_path, llm2, tools2.clone(), fast_config())
        .await
        .unwrap();
    rt2.start().await.unwrap();

    wait_until(Duration::from_secs(5), || async {
        rt2.get_agent(id).await.unwrap().unwrap().status == Status::Done
    })
    .await;

    assert_eq!(tools2.total_runs(), 0);
    let tcs = rt2.get_tool_calls(id).await.unwrap();
    assert_eq!(tcs[0].status, "failed");
    assert_eq!(
        tcs[0].result.as_deref(),
        Some("outcome unknown after restart")
    );
    let msgs = rt2.get_messages(id).await.unwrap();
    let tool_msg = msgs.iter().find(|m| m.role == Role::Tool).unwrap();
    assert!(tool_msg.content.starts_with("Error:"));
    rt2.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stats_consistent() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs[1].content == "wait" {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: "w".into(),
                    args: json!({}),
                }],
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::Final {
                text: "ok".into(),
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Deferred)));
    let mut cfg = fast_config();
    cfg.max_in_flight_llm = 1;
    let rt = open_test_runtime(llm, tools, cfg).await;

    rt.create_agents("t1", 2, "sys", "done").await.unwrap();
    rt.create_agents("t2", 3, "sys", "wait").await.unwrap();
    rt.create_agents("t3", 1, "sys", "done").await.unwrap();

    wait_until(Duration::from_secs(5), || async {
        let s = rt.stats().await.unwrap();
        s.done == 3 && s.waiting == 3
    })
    .await;

    let s = rt.stats().await.unwrap();
    assert_eq!(s.ready + s.thinking + s.waiting + s.done + s.failed, s.total);
    assert_eq!(s.total, 6);

    let ready_t1 = rt.list_agents(Some("t1"), Some(Status::Ready), 100, 0).await.unwrap().len() as u64;
    let ready_t2 = rt.list_agents(Some("t2"), Some(Status::Ready), 100, 0).await.unwrap().len() as u64;
    let ready_t3 = rt.list_agents(Some("t3"), Some(Status::Ready), 100, 0).await.unwrap().len() as u64;
    assert_eq!(ready_t1 + ready_t2 + ready_t3, 0);
    assert!(s.ready_by_tenant.is_empty());
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn scale_decoupling() {
    let llm = Arc::new(MockLlm::new(MockLlmConfig {
        latency_ms: (1, 5),
        tool_call_prob: 0.8,
        max_tool_rounds: 3,
        max_parallel_calls: 2,
        tool_names: vec!["search".into(), "fetch".into(), SLEEP_TOOL.into()],
        sleep_secs: (0.02, 0.3),
        error_prob: 0.0,
        seed: Some(42),
    }));
    let tools = Arc::new(MockTools::new(MockToolsConfig {
        duration_ms: (20, 300),
        fail_prob: 0.0,
        seed: Some(42),
    }));
    let mut cfg = fast_config();
    cfg.max_in_flight_llm = 32;
    let rt = open_test_runtime(llm, tools, cfg).await;

    let start = Instant::now();
    for t in 0..5 {
        rt.create_agents(&format!("tenant-{t}"), 1000, "sys", "go")
            .await
            .unwrap();
    }

    let mut peak_waiting = 0u64;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let s = rt.stats().await.unwrap();
        assert!(s.thinking <= 32, "thinking exceeded 32: {}", s.thinking);
        if s.waiting > peak_waiting {
            peak_waiting = s.waiting;
        }
        if s.done + s.failed == 5000 {
            assert_eq!(s.failed, 0, "expected 0 failed agents, got {}", s.failed);
            let elapsed = start.elapsed();
            println!(
                "scale_decoupling: peak_waiting={}, elapsed={:?}, avg_llm_latency_ms={:.2}",
                peak_waiting, elapsed, s.llm_latency_ms_avg
            );
            break;
        }
        assert!(Instant::now() < deadline, "scale_decoupling timed out");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(
        peak_waiting > 32 * 10,
        "expected peak waiting > 320, got {peak_waiting}"
    );
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn list_tool_calls_filter() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| {
        if msgs.iter().any(|m| m.role == Role::Tool) {
            Ok(LlmResponse::Final {
                text: "done".into(),
                usage: Usage::default(),
            })
        } else {
            Ok(LlmResponse::ToolCalls {
                text: String::new(),
                calls: vec![ToolCallRequest {
                    name: "ask_human".into(),
                    args: json!({"question": "color?"}),
                }],
                usage: Usage::default(),
            })
        }
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Deferred)));
    let rt = open_test_runtime(llm, tools, fast_config()).await;

    rt.create_agents("t1", 2, "sys", "usr").await.unwrap();
    wait_until(Duration::from_secs(5), || async {
        rt.stats().await.unwrap().waiting == 2
    })
    .await;

    let pending = rt
        .list_tool_calls(Some("pending"), Some("ask_human"), 100)
        .await
        .unwrap();
    assert_eq!(pending.len(), 2);

    rt.complete_tool_call(pending[0].id, Ok("blue".into()))
        .await
        .unwrap();
    let remaining = rt
        .list_tool_calls(Some("pending"), Some("ask_human"), 100)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, pending[1].id);

    rt.complete_tool_call(pending[1].id, Ok("red".into()))
        .await
        .unwrap();
    let empty = rt
        .list_tool_calls(Some("pending"), Some("ask_human"), 100)
        .await
        .unwrap();
    assert!(empty.is_empty());
    rt.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tenant_stats_grouped() {
    let llm = Arc::new(ScriptedLlm::new(|_, msgs| match msgs[1].content.as_str() {
        "wait" => Ok(LlmResponse::ToolCalls {
            text: String::new(),
            calls: vec![ToolCallRequest {
                name: "w".into(),
                args: json!({}),
            }],
            usage: Usage::default(),
        }),
        "fail" => Err("boom".into()),
        _ => Ok(LlmResponse::Final {
            text: "ok".into(),
            usage: Usage::default(),
        }),
    }));
    let tools = Arc::new(ScriptedTools::new(|_, _| Ok(ToolOutcome::Deferred)));
    let mut cfg = fast_config();
    cfg.max_retries = 0;
    let rt = open_test_runtime(llm, tools, cfg).await;

    rt.create_agents("alpha", 2, "sys", "done").await.unwrap();
    rt.create_agents("beta", 3, "sys", "wait").await.unwrap();
    rt.create_agents("gamma", 1, "sys", "fail").await.unwrap();

    wait_until(Duration::from_secs(5), || async {
        let s = rt.stats().await.unwrap();
        s.done == 2 && s.waiting == 3 && s.failed == 1
    })
    .await;

    let ts = rt.tenant_stats().await.unwrap();
    assert_eq!(ts.len(), 3);
    assert_eq!(ts[0].tenant_id, "alpha");
    assert_eq!(ts[0].done, 2);
    assert_eq!(ts[1].tenant_id, "beta");
    assert_eq!(ts[1].waiting, 3);
    assert_eq!(ts[2].tenant_id, "gamma");
    assert_eq!(ts[2].failed, 1);
    rt.stop().await;
}
