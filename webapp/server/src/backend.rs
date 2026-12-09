use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_runtime::{
    AgentId, LlmBackend, LlmResponse, Message, MockTools, OpenAiBackend, ToolExecutor, ToolOutcome,
};
use async_trait::async_trait;
use reqwest::redirect::Policy;
use reqwest::{Client, Url};
use serde_json::{json, Value};
use tokio::sync::Mutex;

pub const SYSTEM_PROMPT: &str = "\
You are an autonomous agent running inside a scheduler. Tools: fetch_url(url), sleep(seconds), ask_human(question).
Work toward the user's goal. To wait for something to change, call sleep instead of looping. Ask the human only when you truly need information.
When the goal is complete, reply with a short final answer and no tool calls. Be brief.";

pub fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "sleep",
                "description": "Wait for the given number of seconds, then continue.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "seconds": { "type": "number" }
                    },
                    "required": ["seconds"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "fetch_url",
                "description": "Fetch a web page and return its text (truncated).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string" }
                    },
                    "required": ["url"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "ask_human",
                "description": "Ask the human operator a question and wait for the answer.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "question": { "type": "string" }
                    },
                    "required": ["question"]
                }
            }
        }),
    ]
}

pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(mapped));
            }
            let segs = v6.segments();
            let is_ula = (segs[0] & 0xfe00) == 0xfc00;
            let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
            v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || is_ula || is_link_local
        }
    }
}

pub async fn validate_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "blocked url".to_string())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("blocked url".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("blocked url".to_string());
    }
    let host = url.host_str().ok_or_else(|| "blocked url".to_string())?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| "blocked url".to_string())?;

    let addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| "blocked url".to_string())?;
    let mut any = false;
    for addr in addrs {
        any = true;
        if is_blocked_ip(addr.ip()) {
            return Err("blocked url".to_string());
        }
    }
    if !any {
        return Err("blocked url".to_string());
    }
    Ok(url)
}

pub struct SwitchableLlm {
    mock: Arc<dyn LlmBackend>,
    real: Option<Arc<OpenAiBackend>>,
    use_real: AtomicBool,
    base_url: Option<String>,
    api_key: Option<String>,
    model: Option<String>,
    client: Client,
    health_cache: Mutex<Option<(Instant, bool)>>,
}

impl SwitchableLlm {
    pub fn new(
        mock: Arc<dyn LlmBackend>,
        base_url: Option<String>,
        api_key: Option<String>,
        model: Option<String>,
    ) -> Self {
        let real = match (&base_url, &model) {
            (Some(u), Some(m)) => Some(Arc::new(OpenAiBackend::new(
                u,
                api_key.clone(),
                m,
                tool_schemas(),
            ))),
            _ => None,
        };
        let client = Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            mock,
            real,
            use_real: AtomicBool::new(false),
            base_url: base_url.map(|u| u.trim_end_matches('/').to_string()),
            api_key,
            model,
            client,
            health_cache: Mutex::new(None),
        }
    }

    pub fn mode(&self) -> &'static str {
        if self.use_real.load(Ordering::Relaxed) {
            "gpu"
        } else {
            "mock"
        }
    }

    pub fn real_configured(&self) -> bool {
        self.real.is_some()
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub async fn check_health(&self) -> Option<bool> {
        let base_url = self.base_url.as_ref()?;
        {
            let cache = self.health_cache.lock().await;
            if let Some((at, ok)) = *cache {
                if at.elapsed() < Duration::from_secs(5) {
                    return Some(ok);
                }
            }
        }
        let url = format!("{base_url}/models");
        let mut req = self.client.get(&url);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        let ok = match req.send().await {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        };
        let mut cache = self.health_cache.lock().await;
        *cache = Some((Instant::now(), ok));
        Some(ok)
    }

    pub async fn set_real(&self, enable: bool) -> Result<(), String> {
        if !enable {
            self.use_real.store(false, Ordering::Relaxed);
            return Ok(());
        }
        if self.real.is_none() {
            return Err("OpenAI backend is not configured".to_string());
        }
        match self.check_health().await {
            Some(true) => {
                self.use_real.store(true, Ordering::Relaxed);
                Ok(())
            }
            _ => Err("OpenAI backend health check failed".to_string()),
        }
    }
}

#[async_trait]
impl LlmBackend for SwitchableLlm {
    async fn complete(
        &self,
        agent_id: AgentId,
        messages: &[Message],
    ) -> Result<LlmResponse, String> {
        if self.use_real.load(Ordering::Relaxed) {
            if let Some(real) = &self.real {
                return real.complete(agent_id, messages).await;
            }
        }
        self.mock.complete(agent_id, messages).await
    }
}

pub struct DemoTools {
    mock: MockTools,
    client: Client,
}

impl DemoTools {
    pub fn new(mock: MockTools) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(Policy::none())
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { mock, client }
    }
}

#[async_trait]
impl ToolExecutor for DemoTools {
    async fn run(&self, name: &str, args: &Value) -> Result<ToolOutcome, String> {
        match name {
            "fetch_url" => {
                let raw = args
                    .get("url")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "missing url".to_string())?;
                let url = validate_url(raw).await?;
                let mut resp = self
                    .client
                    .get(url)
                    .send()
                    .await
                    .map_err(|e| format!("fetch error: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("HTTP {}", resp.status().as_u16()));
                }
                let mut buf = Vec::new();
                const MAX_BYTES: usize = 64 * 1024;
                while let Some(chunk) = resp
                    .chunk()
                    .await
                    .map_err(|e| format!("read error: {e}"))?
                {
                    let remaining = MAX_BYTES.saturating_sub(buf.len());
                    if remaining == 0 {
                        break;
                    }
                    let take = chunk.len().min(remaining);
                    buf.extend_from_slice(&chunk[..take]);
                    if buf.len() >= MAX_BYTES {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&buf);
                let truncated: String = text.chars().take(4000).collect();
                Ok(ToolOutcome::Done(truncated))
            }
            "ask_human" => Ok(ToolOutcome::Deferred),
            _ => self.mock.run(name, args).await,
        }
    }

    fn is_idempotent(&self, name: &str) -> bool {
        name != "ask_human"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_ips() {
        let blocked = [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "::1",
            "fd00::1",
            "fe80::1",
            "0.0.0.0",
        ];
        for s in blocked {
            let ip: IpAddr = s.parse().unwrap();
            assert!(is_blocked_ip(ip), "expected blocked: {s}");
        }

        let allowed = ["93.184.216.34", "2606:4700:4700::1111"];
        for s in allowed {
            let ip: IpAddr = s.parse().unwrap();
            assert!(!is_blocked_ip(ip), "expected allowed: {s}");
        }
    }

    #[tokio::test]
    async fn url_validation_rejects_bad_schemes_and_creds() {
        assert_eq!(validate_url("file:///etc/passwd").await.unwrap_err(), "blocked url");
        assert_eq!(validate_url("ftp://x").await.unwrap_err(), "blocked url");
        assert_eq!(
            validate_url("http://user:pass@example.com").await.unwrap_err(),
            "blocked url"
        );
    }
}
