//! Read-only local HTTP bridge for the TokenCosts web dashboard.
//! Binds to 127.0.0.1 only; CORS + Private Network Access for whitelisted
//! origins; rejects foreign Host headers (DNS rebinding) and foreign Origins.

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::{Deserialize, Serialize};

use crate::app_core::{AppCore, BridgeEvent};
use crate::schema::HealthV1;
use crate::usage::MAX_DAYS;

pub const DEFAULT_PORT: u16 = 17420;
pub const LAST_PORT: u16 = 17429;
pub const ALLOWED_ORIGINS: [&str; 3] = [
    "https://tokencostsai.com",
    "http://localhost:3000",
    "http://127.0.0.1:3000",
];

/// Binds the first free port in 17420..=17429 and serves in the background.
pub async fn start(core: Arc<AppCore>) -> Option<u16> {
    for port in DEFAULT_PORT..=LAST_PORT {
        match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => {
                let app = router(core, port);
                tokio::spawn(async move {
                    if let Err(e) = axum::serve(listener, app).await {
                        log::error!("bridge stopped: {e}");
                    }
                });
                log::info!("bridge listening on http://127.0.0.1:{port}");
                return Some(port);
            }
            Err(e) => log::debug!("port {port} unavailable: {e}"),
        }
    }
    log::error!("no free bridge port in {DEFAULT_PORT}..={LAST_PORT}");
    None
}

pub fn router(core: Arc<AppCore>, port: u16) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/snapshot", get(snapshot))
        .route("/v1/history", get(history))
        .route("/v1/events", get(events))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(middleware::from_fn_with_state(port, guard))
        .with_state(core)
}

async fn health() -> Response {
    json_response(&HealthV1::current())
}

#[derive(Deserialize)]
struct SnapshotQuery {
    days: Option<u32>,
}

async fn snapshot(State(core): State<Arc<AppCore>>, Query(q): Query<SnapshotQuery>) -> Response {
    let days = q.days.unwrap_or(MAX_DAYS).clamp(1, MAX_DAYS);
    let snap = tokio::task::spawn_blocking(move || core.snapshot(days)).await;
    match snap {
        Ok(s) => json_response(&s),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `tokenbar-history/v1`: quota samples and local-day usage for trend charts.
/// Only the primary account is exposed; project and session details stay local.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryV1 {
    schema_version: &'static str,
    generated_at: String,
    tz_offset_minutes: i32,
    quota_samples: Vec<crate::store::QuotaSample>,
    days: Vec<crate::usage::report::DayFact>,
}

async fn history(State(core): State<Arc<AppCore>>, Query(q): Query<SnapshotQuery>) -> Response {
    let days = q.days.unwrap_or(30).clamp(1, 90);
    let built = tokio::task::spawn_blocking(move || HistoryV1 {
        schema_version: "tokenbar-history/v1",
        generated_at: crate::providers::iso(chrono::Utc::now()),
        tz_offset_minutes: AppCore::tz_offset_minutes(),
        quota_samples: core
            .quota_history(None, days)
            .into_iter()
            .filter(|s| s.account.is_empty())
            .collect(),
        days: core.report(days, false).days,
    })
    .await;
    match built {
        Ok(h) => json_response(&h),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Server-sent events: `snapshot` after each refresh, `alert` for quota/incident events.
async fn events(State(core): State<Arc<AppCore>>) -> Response {
    let rx = core.subscribe();
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let name = match &ev {
                        BridgeEvent::Snapshot { .. } => "snapshot",
                        BridgeEvent::Alert { .. } => "alert",
                    };
                    let data = serde_json::to_string(&ev).unwrap_or_default();
                    return Some((
                        Ok::<_, Infallible>(SseEvent::default().event(name).data(data)),
                        rx,
                    ));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn json_response<T: serde::Serialize>(v: &T) -> Response {
    match serde_json::to_vec(v) {
        Ok(body) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
            .body(Body::from(body))
            .unwrap(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn host_allowed(headers: &HeaderMap, port: u16) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
}

async fn guard(State(port): State<u16>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    if !host_allowed(headers, port) {
        return finish(StatusCode::MISDIRECTED_REQUEST.into_response(), None);
    }
    let origin = match headers.get(header::ORIGIN) {
        None => None,
        Some(o) => match ALLOWED_ORIGINS
            .iter()
            .find(|a| o.as_bytes() == a.as_bytes())
        {
            Some(a) => Some(*a),
            None => return finish(StatusCode::FORBIDDEN.into_response(), None),
        },
    };
    let resp = match *req.method() {
        Method::OPTIONS => StatusCode::NO_CONTENT.into_response(),
        Method::GET => next.run(req).await,
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    };
    finish(resp, origin)
}

fn finish(mut resp: Response, origin: Option<&'static str>) -> Response {
    let h = resp.headers_mut();
    if let Some(o) = origin {
        h.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static(o),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, OPTIONS"),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Content-Type, X-TokenBar-Client"),
        );
        h.insert(
            "access-control-allow-private-network",
            HeaderValue::from_static("true"),
        );
    }
    h.insert(header::VARY, HeaderValue::from_static("Origin"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request as HttpRequest;
    use tower::ServiceExt;

    const PORT: u16 = 17420;

    fn app() -> Router {
        // Leaked so the store's directory outlives the router in each test.
        let dir: &'static tempfile::TempDir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        let core = AppCore::new(
            "0b6f4a8e-1c2d-4e5f-8a9b-0c1d2e3f4a5b".into(),
            dir.path().join("cache"),
            dir.path().join("data"),
            Arc::new(crate::prefs::PrefsStore::load(&dir.path().join("config"))),
            vec![],
        );
        router(Arc::new(core), PORT)
    }

    fn req(method: Method, uri: &str, origin: Option<&str>, host: &str) -> HttpRequest<Body> {
        let mut b = HttpRequest::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, host);
        if let Some(o) = origin {
            b = b.header(header::ORIGIN, o);
        }
        b.body(Body::empty()).unwrap()
    }

    async fn body_json(resp: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn preflight_from_dashboard_gets_cors_and_pna_headers() {
        let resp = app()
            .oneshot(req(
                Method::OPTIONS,
                "/v1/snapshot",
                Some("https://tokencostsai.com"),
                "127.0.0.1:17420",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        let h = resp.headers();
        assert_eq!(h["access-control-allow-origin"], "https://tokencostsai.com");
        assert_eq!(h["access-control-allow-methods"], "GET, OPTIONS");
        assert_eq!(
            h["access-control-allow-headers"],
            "Content-Type, X-TokenBar-Client"
        );
        assert_eq!(h["access-control-allow-private-network"], "true");
        assert_eq!(h["vary"], "Origin");
        assert_eq!(h["cache-control"], "no-store");
    }

    #[tokio::test]
    async fn health_reflects_local_dev_origin() {
        let resp = app()
            .oneshot(req(
                Method::GET,
                "/v1/health",
                Some("http://localhost:3000"),
                "localhost:17420",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()["access-control-allow-origin"],
            "http://localhost:3000"
        );
        assert_eq!(
            resp.headers()["content-type"],
            "application/json; charset=utf-8"
        );
        let v = body_json(resp).await;
        assert_eq!(v["app"], "tokenbar-desktop");
        assert_eq!(v["schemaVersion"], "tokenbar-schema/v1");
    }

    #[tokio::test]
    async fn snapshot_without_origin_is_served_without_cors() {
        let resp = app()
            .oneshot(req(
                Method::GET,
                "/v1/snapshot?days=7",
                None,
                "127.0.0.1:17420",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get("access-control-allow-origin").is_none());
        assert_eq!(resp.headers()["cache-control"], "no-store");
        let v = body_json(resp).await;
        assert_eq!(v["schemaVersion"], "tokenbar-schema/v1");
    }

    #[tokio::test]
    async fn history_is_served_with_its_own_schema() {
        let resp = app()
            .oneshot(req(
                Method::GET,
                "/v1/history?days=7",
                Some("https://tokencostsai.com"),
                "127.0.0.1:17420",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()["access-control-allow-origin"],
            "https://tokencostsai.com"
        );
        let v = body_json(resp).await;
        assert_eq!(v["schemaVersion"], "tokenbar-history/v1");
        assert!(v["quotaSamples"].is_array() && v["days"].is_array());
        assert!(v["tzOffsetMinutes"].is_number());
    }

    #[tokio::test]
    async fn events_stream_is_server_sent_events() {
        let resp = app()
            .oneshot(req(Method::GET, "/v1/events", None, "127.0.0.1:17420"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["content-type"], "text/event-stream");
    }

    #[tokio::test]
    async fn rejects_foreign_origin_host_and_methods() {
        let r = app()
            .oneshot(req(
                Method::GET,
                "/v1/snapshot",
                Some("https://evil.example"),
                "127.0.0.1:17420",
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert!(r.headers().get("access-control-allow-origin").is_none());

        // DNS rebinding: same-origin request arriving with an attacker hostname.
        let r = app()
            .oneshot(req(Method::GET, "/v1/snapshot", None, "evil.example:17420"))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::MISDIRECTED_REQUEST);

        let r = app()
            .oneshot(req(
                Method::POST,
                "/v1/snapshot",
                Some("https://tokencostsai.com"),
                "127.0.0.1:17420",
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);

        let r = app()
            .oneshot(req(Method::GET, "/v1/nope", None, "127.0.0.1:17420"))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
    }
}
