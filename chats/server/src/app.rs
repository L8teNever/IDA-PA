//! Der Router: die API-Routen (`api::dispatch`), die Änderungs-Zwischenschicht `fresh_list` (main.py) und alles andere über die Oberfläche.
//! Ab Phase 2 kommen die API-Routen hier dazu. Wichtig bei neuen Routen: FastAPI nimmt für `@router.get` KEIN HEAD an – Routen daher
//! mit `any(..)` und `method_guard` bauen, damit falsche Methoden wie bei Python `405 {"detail":"Method Not Allowed"}` ergeben.
use std::sync::OnceLock;

use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use regex::Regex;
use tower_http::catch_panic::CatchPanicLayer;

use crate::api;
use crate::error::ApiError;
use crate::frontend::decode_path;
use crate::state::Shared;

/// POSTs, die nur etwas ausrechnen und nichts an Chats ändern – sie lassen die gemerkte Chatliste stehen (`list_dirty`). Wörtlich aus main.py.
const READ_ONLY: &str =
    r"^/api/v1/(clientlog|korrektur|korrektur/stil|korrektur/antwort|korrektur/zusammenfassung|smartcopy|fcm/test|export|ui|bg/image|chats/[^/]+/(name|flag|stats/(sync|enabled)))$";

fn read_only() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(READ_ONLY).expect("READ_ONLY ist gültig"))
}

/// Ist das eine Anfrage, die Chats ändert? (`fresh_list` in main.py)
pub fn is_change(method: &Method, path: &str) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) && path.starts_with("/api/") && !read_only().is_match(path)
}

/// `fresh_list`: Jede Änderung über die App (Senden, Lesen, Archivieren, Anpinnen, Zusammenführen …): beim nächsten Abruf die Liste frisch
/// bauen. Vorher und nachher – ein Abruf, der währenddessen baut, gilt so nicht als frisch.
async fn fresh_list(State(st): State<Shared>, req: Request, next: Next) -> Response {
    let change = is_change(req.method(), &decode_path(req.uri().path()));
    if change {
        st.list.list_dirty();
    }
    let resp = next.run(req).await;
    if change {
        st.list.list_dirty();
    }
    resp
}

/// Alles, was keine eigene Route hat: die Oberfläche (oder 404 ohne Oberfläche).
async fn fallback(State(st): State<Shared>, req: Request) -> Response {
    match &st.frontend {
        Some(f) => f.respond(req.method(), &decode_path(req.uri().path()), req.headers()).await,
        None => ApiError::new(404, "Not Found").into_response(),
    }
}

/// Alles unter `/api/v1/…`: erst die Python-Routen (in Python-Reihenfolge, siehe `api::route`), sonst wie jede andere Anfrage.
async fn api_or_fallback(State(st): State<Shared>, req: Request) -> Response {
    let path = decode_path(req.uri().path());
    if matches!(api::route(req.method(), &path), api::Routed::None) {
        return fallback(State(st), req).await;
    }
    api::dispatch(st, req, &path).await
}

pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/api/v1/{*rest}", any(api_or_fallback))
        .fallback(fallback)
        // ein Panic im Handler wird zur 500 (wie Pythons „Internal Server Error“), der Dienst läuft weiter
        .layer(CatchPanicLayer::custom(|_| ApiError::internal("Panic im Handler").into_response()))
        .layer(middleware::from_fn_with_state(state.clone(), fresh_list))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aenderungen_erkennen() {
        let post = Method::POST;
        assert!(is_change(&post, "/api/v1/chats/1/send"));
        assert!(is_change(&Method::DELETE, "/api/v1/chats/1/pin"));
        assert!(!is_change(&Method::GET, "/api/v1/chats"));
        assert!(!is_change(&Method::OPTIONS, "/api/v1/chats"));
        assert!(!is_change(&post, "/api/v1/ui"));
        assert!(!is_change(&post, "/api/v1/korrektur/stil"));
        assert!(!is_change(&post, "/api/v1/korrektur/zusammenfassung"));
        assert!(!is_change(&post, "/api/v1/chats/abc/name"));
        assert!(!is_change(&Method::PUT, "/api/v1/chats/abc/flag"));
        assert!(!is_change(&post, "/api/v1/chats/abc/stats/sync"));
        assert!(is_change(&post, "/api/v1/chats/abc/stats/other"));
        assert!(is_change(&post, "/api/v1/chats/a/b/name"));
        assert!(!is_change(&post, "/version"));
    }
}
