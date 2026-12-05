//! REST-Client für Beeper Desktop (der `_rest`-Teil aus api.py: `rest_get`, `rest_call`, Profilbilder, Datei-Adressen).
//! Das MCP (`mcp.rs`) liefert keine Profilbilder und kann nicht alles; die REST-API schon.
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use crate::config::Settings;
use crate::error::{ApiError, ApiResult};
use crate::util::{head_chars, py_str};

/// Eine Antwort der REST-API (Statuscode und Körper), wie `httpx.Response`.
pub struct RestResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl RestResponse {
    /// `r.json()`; `None` bei ungültigem JSON (Python: ValueError)
    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    /// `r.json()` wie `(… if r.status_code == 200 else {})`: ein Objekt oder leer.
    pub fn json_or_empty(&self) -> Value {
        self.json().unwrap_or(Value::Null)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Wert eines Abfrageparameters (httpx schreibt Zahlen als Zahl, Listen als wiederholte Schlüssel).
#[derive(Debug, Clone)]
pub enum Param {
    S(String),
    N(i64),
    List(Vec<String>),
}

impl From<&str> for Param {
    fn from(s: &str) -> Self {
        Param::S(s.to_string())
    }
}
impl From<String> for Param {
    fn from(s: String) -> Self {
        Param::S(s)
    }
}
impl From<i64> for Param {
    fn from(n: i64) -> Self {
        Param::N(n)
    }
}

pub struct Rest {
    client: reqwest::Client,
    /// Für Dateien, die Beeper erst holen muss (`assets/serve`): längere Wartezeit
    base: String,
    token: String,
}

fn base_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/v\d+/mcp/?$|/mcp/?$").expect("gültig"))
}

/// `rest_base()`: `BEEPER_API_URL` oder die MCP-Adresse ohne `/mcp`.
pub fn rest_base(s: &Settings) -> String {
    let b = if s.beeper_api_url.is_empty() { base_regex().replace_all(&s.beeper_mcp_url, "").into_owned() } else { s.beeper_api_url.clone() };
    b.trim_end_matches('/').to_string()
}

impl Rest {
    pub fn new(s: &Settings) -> Self {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap_or_default();
        Self { client, base: rest_base(s), token: s.beeper_mcp_token.clone() }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn need_base(&self) -> ApiResult<()> {
        if self.base.is_empty() {
            return Err(ApiError::new(409, "Beeper ist nicht eingerichtet"));
        }
        Ok(())
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.token.is_empty() {
            req
        } else {
            req.header("authorization", format!("Bearer {}", self.token))
        }
    }

    async fn finish(req: reqwest::RequestBuilder) -> ApiResult<RestResponse> {
        let r = req.send().await.map_err(|_| ApiError::new(502, "Beeper nicht erreichbar"))?;
        let status = r.status().as_u16();
        let content_type = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let body = r.bytes().await.map_err(|_| ApiError::new(502, "Beeper nicht erreichbar"))?.to_vec();
        Ok(RestResponse { status, content_type, body })
    }

    /// `rest_get(path, **params)`
    pub async fn get(&self, path: &str, params: &[(&str, Param)]) -> ApiResult<RestResponse> {
        self.get_with(path, params, None).await
    }

    /// Wie `get`, aber mit eigener Wartezeit (Python: `timeout=120` bei `assets/serve`).
    pub async fn get_with(&self, path: &str, params: &[(&str, Param)], timeout: Option<Duration>) -> ApiResult<RestResponse> {
        self.need_base()?;
        let mut q: Vec<(String, String)> = vec![];
        for (k, v) in params {
            match v {
                Param::S(s) => q.push(((*k).to_string(), s.clone())),
                Param::N(n) => q.push(((*k).to_string(), n.to_string())),
                Param::List(l) => q.extend(l.iter().map(|x| ((*k).to_string(), x.clone()))),
            }
        }
        let mut req = self.auth(self.client.get(format!("{}{}", self.base, path)));
        if !q.is_empty() {
            req = req.query(&q);
        }
        if let Some(t) = timeout {
            req = req.timeout(t);
        }
        Self::finish(req).await
    }

    /// `POST /v1/assets/upload` (mehrteilig: `fileName`, `mimeType`, `file`), 300 s. `Err` mit der Art des Netzfehlers (fürs Log).
    pub async fn upload(&self, name: &str, data: Vec<u8>, mime: &str) -> ApiResult<Result<RestResponse, String>> {
        self.need_base()?;
        let part = reqwest::multipart::Part::bytes(data).file_name(name.to_string());
        let part = part.mime_str(mime).unwrap_or_else(|_| reqwest::multipart::Part::bytes(Vec::new()));
        let form = reqwest::multipart::Form::new().text("fileName", name.to_string()).text("mimeType", mime.to_string()).part("file", part);
        let req = self.auth(self.client.post(format!("{}/v1/assets/upload", self.base))).multipart(form).timeout(Duration::from_secs(300));
        let r = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(Err(if e.is_timeout() {
                    "ReadTimeout".into()
                } else if e.is_connect() {
                    "ConnectError".into()
                } else {
                    "HTTPError".into()
                }))
            }
        };
        let status = r.status().as_u16();
        let content_type = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        match r.bytes().await {
            Ok(b) => Ok(Ok(RestResponse { status, content_type, body: b.to_vec() })),
            Err(_) => Ok(Err("ReadError".into())),
        }
    }

    /// `rest_call(method, path, json_body)`: Fehler werden zu 400/502 mit Beepers Meldung, sonst die JSON-Antwort.
    pub async fn call(&self, method: &str, path: &str, json_body: Option<&Value>) -> ApiResult<Value> {
        self.need_base()?;
        let m = reqwest::Method::from_bytes(method.as_bytes()).map_err(ApiError::internal)?;
        let mut req = self.auth(self.client.request(m, format!("{}{}", self.base, path)));
        if let Some(b) = json_body {
            req = req.json(b);
        }
        let r = Self::finish(req).await?;
        if r.status >= 400 {
            let msg = match r.json() {
                Some(v) => v.get("message").filter(|m| crate::util::truthy(m)).map_or_else(|| r.text(), py_str),
                None => r.text(),
            };
            let code = if r.status >= 500 || r.status == 401 || r.status == 403 { 502 } else { 400 };
            return Err(ApiError::new(code, format!("Beeper: {}", head_chars(&msg, 200))));
        }
        if r.body.is_empty() {
            return Ok(Value::Object(Default::default()));
        }
        Ok(r.json().unwrap_or(Value::Null))
    }
}

/// `file_url`: Beeper gibt Bilder als file:///C:/…, als Windows-Pfad (C:\…) oder mxc:// an – assets/serve will eine URL.
pub fn file_url(u: Option<&str>) -> String {
    static WIN: OnceLock<Regex> = OnceLock::new();
    static OK: OnceLock<Regex> = OnceLock::new();
    let win = WIN.get_or_init(|| Regex::new(r"^[A-Za-z]:\\").expect("gültig"));
    let ok = OK.get_or_init(|| Regex::new(r"^(file|mxc|localmxc)://").expect("gültig"));
    let mut u = crate::util::py_strip(u.unwrap_or("")).to_string();
    if win.is_match(&u) {
        u = format!("file:///{}", u.replace('\\', "/"));
    }
    if ok.is_match(&u) {
        u
    } else {
        String::new()
    }
}

/// `sniff`: Bildtyp aus den ersten Bytes (leer = unbekannt).
pub fn sniff(b: &[u8]) -> &'static str {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if b.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        "image/webp"
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        "image/gif"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basis_und_adressen() {
        let s = Settings { beeper_mcp_url: "http://h:23373/v0/mcp".into(), ..Default::default() };
        assert_eq!(rest_base(&s), "http://h:23373");
        let s = Settings { beeper_mcp_url: "http://h/mcp/".into(), ..Default::default() };
        assert_eq!(rest_base(&s), "http://h");
        let s = Settings { beeper_api_url: "http://api/".into(), beeper_mcp_url: "http://h/mcp".into(), ..Default::default() };
        assert_eq!(rest_base(&s), "http://api");
        assert_eq!(file_url(Some(" C:\\Users\\x\\a.png ")), "file:///C:/Users/x/a.png");
        assert_eq!(file_url(Some("http://x")), "");
        assert_eq!(file_url(None), "");
        assert_eq!(sniff(b"GIF89a.."), "image/gif");
        assert_eq!(sniff(b"RIFFxxxxWEBPyy"), "image/webp");
        assert_eq!(sniff(b"x"), "");
    }
}
