//! Fehler als HTTP-Antwort im FastAPI-Format: `{"detail": "Text"}` mit Statuscode; Validierungsfehler 422 mit `{"detail": [...]}`.
use axum::extract::{FromRequest, Request};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub detail: Value,
    pub headers: Vec<(HeaderName, HeaderValue)>,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    /// `HTTPException(code, "Text")`
    pub fn new(code: u16, detail: impl Into<String>) -> Self {
        Self { status: StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), detail: Value::String(detail.into()), headers: vec![] }
    }

    /// 405 wie FastAPI: `{"detail": "Method Not Allowed"}` mit der Liste erlaubter Methoden im Kopf `Allow`
    pub fn method_not_allowed(allow: &str) -> Self {
        Self::new(405, "Method Not Allowed").with_header("allow", allow)
    }

    /// 422 mit der Fehlerliste von FastAPI
    pub fn validation(errors: Vec<Value>) -> Self {
        Self { status: StatusCode::UNPROCESSABLE_ENTITY, detail: Value::Array(errors), headers: vec![] }
    }

    /// `Field(max_length=…)` bei Text: pydantic `string_too_long`
    pub fn str_too_long(loc: &[Value], max: usize, input: &Value) -> Self {
        Self::validation(vec![
            json!({"type": "string_too_long", "loc": loc, "msg": format!("String should have at most {max} characters"), "input": input, "ctx": {"max_length": max}}),
        ])
    }

    /// `Field(min_length=…)` bei Text: pydantic `string_too_short`
    pub fn str_too_short(loc: &[Value], min: usize, input: &Value) -> Self {
        let s = if min == 1 { "character" } else { "characters" };
        Self::validation(vec![
            json!({"type": "string_too_short", "loc": loc, "msg": format!("String should have at least {min} {s}"), "input": input, "ctx": {"min_length": min}}),
        ])
    }

    /// Länge einer Liste oder eines Wörterbuchs außerhalb der Grenzen (`kind`: „List“ oder „Dictionary“; `min` = Untergrenze verletzt).
    pub fn len_out_of_range(kind: &str, loc: &[Value], bound: usize, actual: usize, min: bool, input: &Value) -> Self {
        let (t, what, key) = if min { ("too_short", "least", "min_length") } else { ("too_long", "most", "max_length") };
        let unit = if bound == 1 { "item" } else { "items" };
        let mut ctx = serde_json::Map::new();
        ctx.insert("field_type".into(), json!(kind));
        ctx.insert(key.into(), json!(bound));
        ctx.insert("actual_length".into(), json!(actual));
        Self::validation(vec![
            json!({"type": t, "loc": loc, "msg": format!("{kind} should have at {what} {bound} {unit} after validation, not {actual}"), "input": input, "ctx": ctx}),
        ])
    }

    /// Wert ist kein Wörterbuch.
    pub fn not_dict(loc: &[Value], input: &Value) -> Self {
        Self::validation(vec![json!({"type": "dict_type", "loc": loc, "msg": "Input should be a valid dictionary", "input": input})])
    }

    /// Ein Fehlereintrag „Feld fehlt“ wie bei pydantic.
    pub fn missing(loc: &[&str], input: &Value) -> Value {
        json!({"type": "missing", "loc": loc, "msg": "Field required", "input": input})
    }

    pub fn with_header(mut self, name: &'static str, value: &str) -> Self {
        if let Ok(v) = HeaderValue::from_str(value) {
            self.headers.push((HeaderName::from_static(name), v));
        }
        self
    }

    /// Ein Fehler ohne Text: wie bei Python ein 500 mit „Internal Server Error“ (nur im Log steht, was los war).
    pub fn internal(what: impl std::fmt::Display) -> Self {
        tracing::error!("Interner Fehler: {what}");
        Self { status: StatusCode::INTERNAL_SERVER_ERROR, detail: Value::Null, headers: vec![] }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut resp = if self.detail.is_null() {
            // Starlette ServerErrorMiddleware: reiner Text
            (self.status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "Internal Server Error").into_response()
        } else {
            let body = serde_json::to_vec(&json!({"detail": self.detail})).unwrap_or_default();
            (self.status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
        };
        for (k, v) in self.headers {
            resp.headers_mut().insert(k, v);
        }
        resp
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        Self::internal(e)
    }
}

impl From<crate::store::StoreError> for ApiError {
    fn from(e: crate::store::StoreError) -> Self {
        Self::internal(e)
    }
}

/// JSON-Body lesen; Fehler als 422 im FastAPI-Format (fehlendes Feld → „missing“, kaputtes JSON → „json_invalid“).
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::Bytes::from_request(req, state).await.map_err(ApiError::internal)?;
        parse_body(&bytes).map(ApiJson)
    }
}

/// JSON-Körper einer Anfrage lesen; Fehler als 422 im FastAPI-Format (leerer Körper → „Field required“ am Körper,
/// kaputtes JSON → „json_invalid“, fehlendes Feld → „missing“).
pub fn parse_body<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    if bytes.is_empty() {
        return Err(ApiError::validation(vec![json!({"type": "missing", "loc": ["body"], "msg": "Field required", "input": null})]));
    }
    let raw: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => {
            return Err(ApiError::validation(vec![
                json!({"type": "json_invalid", "loc": ["body", e.column()], "msg": "JSON decode error", "input": {}, "ctx": {"error": e.to_string()}}),
            ]))
        }
    };
    serde_json::from_value::<T>(raw.clone()).map_err(|e| {
        let msg = e.to_string();
        if let Some(field) = msg.strip_prefix("missing field `").and_then(|r| r.split('`').next()) {
            ApiError::validation(vec![ApiError::missing(&["body", field], &raw)])
        } else {
            ApiError::validation(vec![json!({"type": "value_error", "loc": ["body"], "msg": msg, "input": raw})])
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use serde::Deserialize;

    async fn body(r: Response) -> (StatusCode, String, Option<String>) {
        let ct = r.headers().get("content-type").and_then(|v| v.to_str().ok()).map(String::from);
        let st = r.status();
        (st, String::from_utf8(to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap(), ct)
    }

    #[tokio::test]
    async fn detail_format() {
        let (st, b, ct) = body(ApiError::new(404, "Nicht gefunden").into_response()).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        assert_eq!(b, r#"{"detail":"Nicht gefunden"}"#);
        assert_eq!(ct.as_deref(), Some("application/json"));
    }

    #[tokio::test]
    async fn intern_ist_klartext() {
        let (st, b, ct) = body(ApiError::internal("x").into_response()).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(b, "Internal Server Error");
        assert_eq!(ct.as_deref(), Some("text/plain; charset=utf-8"));
    }

    #[derive(Deserialize, Debug)]
    struct Body {
        #[allow(dead_code)]
        chat: String,
    }

    #[tokio::test]
    async fn validierung_422() {
        let req = |s: &str| Request::builder().header("content-type", "application/json").body(axum::body::Body::from(s.to_string())).unwrap();
        let err = ApiJson::<Body>::from_request(req("{}"), &()).await.err().unwrap();
        let (st, b, _) = body(err.into_response()).await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["detail"][0]["type"], "missing");
        assert_eq!(v["detail"][0]["loc"], json!(["body", "chat"]));
        let err = ApiJson::<Body>::from_request(req("{kaputt"), &()).await.err().unwrap();
        assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(ApiJson::<Body>::from_request(req(r#"{"chat":"a","mehr":1}"#), &()).await.is_ok());
    }
}
