use async_trait::async_trait;
use reqwest::Client;
use serde_json::{json, Value};

use crate::types::{AgentId, LlmBackend, LlmResponse, Message, Role, ToolCallRequest, Usage};

pub struct OpenAiBackend {
    client: Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
    tools: Vec<Value>,
}

impl OpenAiBackend {
    pub fn new(
        base_url: &str,
        api_key: Option<String>,
        model: &str,
        tools: Vec<Value>,
    ) -> Self {
        Self {
            client: Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model: model.to_string(),
            tools,
        }
    }
}

fn map_message(m: &Message) -> Value {
    match m.role {
        Role::System | Role::User => json!({
            "role": m.role.as_str(),
            "content": m.content,
        }),
        Role::Assistant => {
            if m.tool_calls.is_empty() {
                json!({
                    "role": "assistant",
                    "content": m.content,
                })
            } else {
                let tcs: Vec<Value> = m
                    .tool_calls
                    .iter()
                    .map(|tc| {
                        json!({
                            "id": tc.id.to_string(),
                            "type": "function",
                            "function": {
                                "name": tc.name,
                                "arguments": serde_json::to_string(&tc.args).unwrap_or_else(|_| "{}".to_string()),
                            }
                        })
                    })
                    .collect();
                json!({
                    "role": "assistant",
                    "content": m.content,
                    "tool_calls": tcs,
                })
            }
        }
        Role::Tool => json!({
            "role": "tool",
            "tool_call_id": m.tool_call_id.map(|id| id.to_string()).unwrap_or_default(),
            "content": m.content,
        }),
    }
}

pub fn parse_response(v: &Value) -> Result<LlmResponse, String> {
    let msg = v
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .ok_or_else(|| "missing choices[0].message".to_string())?;

    let usage = Usage {
        prompt_tokens: v
            .get("usage")
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(|n| n.as_u64())
            .unwrap_or(0) as u32,
        completion_tokens: v
            .get("usage")
            .and_then(|u| u.get("completion_tokens"))
            .and_then(|n| n.as_u64())
            .unwrap_or(0) as u32,
    };

    let content = msg
        .get("content")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();

    if let Some(tcs) = msg.get("tool_calls").and_then(|t| t.as_array()) {
        if !tcs.is_empty() {
            let mut calls = Vec::with_capacity(tcs.len());
            for tc in tcs {
                let func = tc
                    .get("function")
                    .ok_or_else(|| "missing tool_call.function".to_string())?;
                let name = func
                    .get("name")
                    .and_then(|n| n.as_str())
                    .ok_or_else(|| "missing function.name".to_string())?
                    .to_string();
                let args_str = func
                    .get("arguments")
                    .and_then(|a| a.as_str())
                    .ok_or_else(|| "invalid tool arguments".to_string())?;
                let args: Value = serde_json::from_str(args_str)
                    .map_err(|_| "invalid tool arguments".to_string())?;
                calls.push(ToolCallRequest { name, args });
            }
            return Ok(LlmResponse::ToolCalls {
                text: content,
                calls,
                usage,
            });
        }
    }

    Ok(LlmResponse::Final {
        text: content,
        usage,
    })
}

#[async_trait]
impl LlmBackend for OpenAiBackend {
    async fn complete(
        &self,
        _agent_id: AgentId,
        messages: &[Message],
    ) -> Result<LlmResponse, String> {
        let mapped: Vec<Value> = messages.iter().map(map_message).collect();
        let mut body = json!({
            "model": self.model,
            "messages": mapped,
        });
        if !self.tools.is_empty() {
            body["tools"] = Value::Array(self.tools.clone());
        }

        let url = format!("{}/chat/completions", self.base_url);
        let mut req = self.client.post(&url).json(&body);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }

        let resp = req.send().await.map_err(|e| format!("http error: {e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("http body error: {e}"))?;
        if !status.is_success() {
            let snippet: String = text.chars().take(200).collect();
            return Err(format!("http {status}: {snippet}"));
        }

        let json: Value =
            serde_json::from_str(&text).map_err(|e| format!("invalid json response: {e}"))?;
        parse_response(&json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_final_text() {
        let v = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Hello world"
                }
            }],
            "usage": {
                "prompt_tokens": 12,
                "completion_tokens": 3
            }
        });
        match parse_response(&v).unwrap() {
            LlmResponse::Final { text, usage } => {
                assert_eq!(text, "Hello world");
                assert_eq!(usage.prompt_tokens, 12);
                assert_eq!(usage.completion_tokens, 3);
            }
            _ => panic!("expected Final"),
        }
    }

    #[test]
    fn parse_tool_calls() {
        let v = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "search",
                            "arguments": "{\"query\":\"rust\"}"
                        }
                    }]
                }
            }]
        });
        match parse_response(&v).unwrap() {
            LlmResponse::ToolCalls { text, calls, usage } => {
                assert_eq!(text, "");
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].name, "search");
                assert_eq!(calls[0].args, json!({"query": "rust"}));
                assert_eq!(usage.prompt_tokens, 0);
                assert_eq!(usage.completion_tokens, 0);
            }
            _ => panic!("expected ToolCalls"),
        }
    }

    #[test]
    fn parse_malformed_arguments() {
        let v = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "search",
                            "arguments": "{not valid json"
                        }
                    }]
                }
            }]
        });
        let err = parse_response(&v).unwrap_err();
        assert_eq!(err, "invalid tool arguments");
    }
}
