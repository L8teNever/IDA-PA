//! Kleiner MCP-Client (Streamable HTTP) für Beeper Desktop: eine Sitzung wird wiederverwendet, bei Fehlern neu aufgebaut (mcp.py).
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::sync::Mutex;

use crate::error::ApiError;
use crate::util::{head_chars, py_str, truthy};

const PROTOCOL: &str = "2025-03-26";

#[derive(Debug, Clone)]
pub struct BeeperError {
    pub msg: String,
    pub status: u16,
}

impl BeeperError {
    fn new(msg: impl Into<String>, status: u16) -> Self {
        Self { msg: msg.into(), status }
    }
}

impl std::fmt::Display for BeeperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

/// `api.call`: 403 wird zu 502, sonst der Status des Fehlers.
impl From<BeeperError> for ApiError {
    fn from(e: BeeperError) -> Self {
        ApiError::new(if e.status == 403 { 502 } else { e.status }, e.msg)
    }
}

pub struct Beeper {
    url: String,
    token: String,
    client: reqwest::Client,
    sid: StdMutex<Option<String>>,
    n: AtomicU64,
    /// `self.lock`: eine Sitzung, Aufrufe nacheinander
    lock: Mutex<()>,
}

impl Beeper {
    pub fn new(url: &str, token: &str) -> Self {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().unwrap_or_default();
        Self { url: url.to_string(), token: token.to_string(), client, sid: StdMutex::new(None), n: AtomicU64::new(0), lock: Mutex::new(()) }
    }

    fn sid(&self) -> Option<String> {
        self.sid.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_sid(&self, v: Option<String>) {
        *self.sid.lock().unwrap_or_else(|e| e.into_inner()) = v;
    }

    async fn post(&self, method: &str, params: Option<Value>, notify: bool) -> Result<Option<Value>, BeeperError> {
        let mut body = json!({"jsonrpc": "2.0", "method": method});
        if let Some(p) = params {
            body["params"] = p;
        }
        let mut id = 0;
        if !notify {
            id = self.n.fetch_add(1, Ordering::SeqCst) + 1;
            body["id"] = json!(id);
        }
        let mut req = self.client.post(&self.url).header("content-type", "application/json").header("accept", "application/json, text/event-stream");
        if !self.token.is_empty() {
            req = req.header("authorization", format!("Bearer {}", self.token));
        }
        if let Some(s) = self.sid() {
            req = req.header("mcp-session-id", s);
        }
        let r = req.body(body.to_string()).send().await.map_err(|_| BeeperError::new("Beeper nicht erreichbar", 502))?;
        let status = r.status().as_u16();
        if status == 401 || status == 403 {
            return Err(BeeperError::new("Beeper lehnt den Zugang ab (BEEPER_MCP_TOKEN prüfen)", 403));
        }
        if status >= 400 {
            return Err(BeeperError::new(format!("Beeper: HTTP {status}"), 502));
        }
        if let Some(s) = r.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            if !s.is_empty() {
                self.set_sid(Some(s.to_string()));
            }
        }
        if notify {
            return Ok(None);
        }
        let is_sse = r.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.contains("text/event-stream"));
        let text = r.text().await.map_err(|_| BeeperError::new("Beeper nicht erreichbar", 502))?;
        let mut msg: Option<Value> = None;
        if is_sse {
            for line in crate::util::py_splitlines(&text) {
                if let Some(d) = line.strip_prefix("data:") {
                    if let Ok(m) = serde_json::from_str::<Value>(d) {
                        if m.get("id") == Some(&json!(id)) {
                            msg = Some(m);
                        }
                    }
                }
            }
        } else {
            msg = serde_json::from_str(&text).ok();
        }
        let msg = msg.filter(truthy);
        match &msg {
            Some(m) if !m.get("error").is_some_and(truthy) => Ok(m.get("result").cloned()),
            _ => {
                let why = msg
                    .as_ref()
                    .and_then(|m| m.get("error"))
                    .and_then(|e| e.get("message"))
                    .filter(|v| truthy(v))
                    .map_or_else(|| "keine Antwort".to_string(), py_str);
                Err(BeeperError::new(format!("Beeper: {}", head_chars(&why, 200)), 502))
            }
        }
    }

    async fn init(&self) -> Result<(), BeeperError> {
        self.set_sid(None);
        self.post("initialize", Some(json!({"protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": {"name": "ida-chats", "version": "1"}})), false)
            .await?;
        self.post("notifications/initialized", None, true).await?;
        Ok(())
    }

    /// `content(tool, args)`: Antwortteile eines Werkzeugs; Argumente mit `null` oder `""` fallen weg.
    pub async fn content(&self, tool: &str, args: Value) -> Result<Vec<Value>, BeeperError> {
        let args: Map<String, Value> = args.as_object().cloned().unwrap_or_default().into_iter().filter(|(_, v)| !(v.is_null() || v == "")).collect();
        if self.url.is_empty() {
            return Err(BeeperError::new("Beeper ist nicht eingerichtet (BEEPER_MCP_URL fehlt).", 409));
        }
        let _g = self.lock.lock().await;
        let mut res = None;
        for attempt in 0..2 {
            let step = async {
                if self.sid().is_none() {
                    self.init().await?;
                }
                self.post("tools/call", Some(json!({"name": tool, "arguments": args})), false).await
            };
            match step.await {
                Ok(r) => {
                    res = r;
                    break;
                }
                Err(e) => {
                    self.set_sid(None);
                    if attempt == 1 || e.status == 403 {
                        return Err(e);
                    }
                }
            }
        }
        let res = res.unwrap_or(Value::Null);
        if res.get("isError").is_some_and(truthy) {
            let t: Vec<String> = res
                .get("content")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|c| c.get("text").map(py_str).unwrap_or_default()).collect())
                .unwrap_or_default();
            return Err(BeeperError::new(head_chars(&format!("Beeper: {}", t.join("\n")), 300), 502));
        }
        Ok(res.get("content").and_then(Value::as_array).cloned().unwrap_or_default())
    }

    /// Der Text aller Textteile, mit Zeilenumbruch verbunden.
    pub async fn text(&self, tool: &str, args: Value) -> Result<String, BeeperError> {
        let parts = self.content(tool, args).await?;
        let t: Vec<String> =
            parts.iter().filter(|c| c.get("type").and_then(Value::as_str) == Some("text")).map(|c| c.get("text").map(py_str).unwrap_or_default()).collect();
        Ok(t.join("\n"))
    }
}
