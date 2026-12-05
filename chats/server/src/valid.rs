//! Kleine pydantic-Nachbauten für JSON-Körper (wie in den anderen Modulen: der erste Fehler wird gemeldet, Statuscode 422 gleich).
use serde_json::{json, Value};

use crate::api::{lax_bool, Req};
use crate::error::{ApiError, ApiResult};

fn loc(k: &str) -> Vec<Value> {
    vec![json!("body"), json!(k)]
}

/// Körper als Objekt (pydantic-Modell); kein Objekt → 422 `model_attributes_type`.
pub fn body_obj(r: &Req) -> ApiResult<Value> {
    let v: Value = crate::error::parse_body(&r.body)?;
    if !v.is_object() {
        return Err(ApiError::validation(vec![
            json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": v}),
        ]));
    }
    Ok(v)
}

/// `k: str = Field(default, min_length=min, max_length=max)`; `default = None` heißt Pflichtfeld.
pub fn str_field(o: &Value, k: &str, min: usize, max: usize, default: Option<&str>) -> ApiResult<String> {
    match o.get(k) {
        None => default.map(String::from).ok_or_else(|| ApiError::validation(vec![ApiError::missing(&["body", k], o)])),
        Some(Value::String(s)) => {
            let n = s.chars().count();
            if n < min {
                Err(ApiError::str_too_short(&loc(k), min, &json!(s)))
            } else if n > max {
                Err(ApiError::str_too_long(&loc(k), max, &json!(s)))
            } else {
                Ok(s.clone())
            }
        }
        Some(v) => Err(ApiError::validation(vec![json!({"type": "string_type", "loc": loc(k), "msg": "Input should be a valid string", "input": v})])),
    }
}

/// `k: bool = default` (locker wie pydantic)
pub fn bool_field(o: &Value, k: &str, default: bool) -> ApiResult<bool> {
    match o.get(k) {
        None => Ok(default),
        Some(v) => lax_bool(v, &["body", k]),
    }
}

/// `k: list[str] = Field(default_factory=list, max_length=max)`
pub fn str_list(o: &Value, k: &str, max: usize) -> ApiResult<Vec<String>> {
    match o.get(k) {
        None => Ok(vec![]),
        Some(Value::Array(a)) => {
            let mut out = Vec::with_capacity(a.len());
            for (i, x) in a.iter().enumerate() {
                match x {
                    Value::String(s) => out.push(s.clone()),
                    _ => {
                        return Err(ApiError::validation(vec![
                            json!({"type": "string_type", "loc": ["body", k, i], "msg": "Input should be a valid string", "input": x}),
                        ]))
                    }
                }
            }
            if out.len() > max {
                return Err(ApiError::len_out_of_range("List", &loc(k), max, out.len(), false, &Value::Array(a.clone())));
            }
            Ok(out)
        }
        Some(v) => Err(ApiError::validation(vec![json!({"type": "list_type", "loc": loc(k), "msg": "Input should be a valid list", "input": v})])),
    }
}

/// Text passt nicht zum Muster (`Field(pattern=…)`).
pub fn pattern_mismatch(k: &str, pattern: &str, input: &str) -> ApiError {
    ApiError::validation(vec![json!({"type": "string_pattern_mismatch", "loc": loc(k), "msg": format!("String should match pattern '{pattern}'"),
                                     "input": input, "ctx": {"pattern": pattern}})])
}

/// Pflicht-Abfrageparameter als Zahl (`x: float = Query(...)`).
pub fn query_float(r: &Req, k: &str, default: Option<f64>) -> ApiResult<f64> {
    match r.q(k) {
        None => default.ok_or_else(|| ApiError::validation(vec![json!({"type": "missing", "loc": ["query", k], "msg": "Field required", "input": null})])),
        Some(s) => crate::util::py_strip(s).parse::<f64>().ok().ok_or_else(|| {
            ApiError::validation(vec![
                json!({"type": "float_parsing", "loc": ["query", k], "msg": "Input should be a valid number, unable to parse string as a number", "input": s}),
            ])
        }),
    }
}

/// Abfrageparameter als ganze Zahl (`x: int = default`).
pub fn query_int(r: &Req, k: &str, default: i64) -> ApiResult<i64> {
    match r.q(k) {
        None => Ok(default),
        Some(s) => crate::util::py_int(&json!(s)).and_then(|n| i64::try_from(n).ok()).ok_or_else(|| {
            ApiError::validation(vec![
                json!({"type": "int_parsing", "loc": ["query", k], "msg": "Input should be a valid integer, unable to parse string as an integer", "input": s}),
            ])
        }),
    }
}

/// Name der httpx-Ausnahme, die Python an dieser Stelle zeigt (`e.__class__.__name__`).
pub fn http_err_name(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "ReadTimeout"
    } else if e.is_connect() {
        "ConnectError"
    } else {
        "RemoteProtocolError"
    }
}
