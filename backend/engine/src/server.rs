//! HTTP on :7770: the viewer page, the stream list, WHEP and stats.
//!
//! Same paths and shapes as `server/stream_server.py --mode webrtc`, so
//! `server/viewer.html` works unchanged. Same-origin only: no CORS headers.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};
use webrtc::api::API;

use crate::rtc::{self, OfferError};
use crate::sessions::{self, Sessions};
use crate::streams::{self, StreamRegistry};

pub const MAX_SDP_BYTES: usize = 64 * 1024;

pub struct AppState {
    pub streams: Arc<StreamRegistry>,
    pub sessions: Arc<Sessions>,
    pub api: API,
    pub viewer: PathBuf,
}

type Shared = State<Arc<AppState>>;

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(viewer))
        .route("/index.html", get(viewer))
        .route("/api/streams", get(list_streams))
        .route("/whep/{name}", post(whep_offer))
        .route("/whep-session/{name}/whep/{id}", delete(whep_delete))
        .route("/stats", get(stats))
        .route("/health", get(|| async { "ok" }))
        .fallback(|| async { error(StatusCode::NOT_FOUND, "not found") })
        .with_state(state)
}

fn error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

async fn viewer(State(state): Shared) -> Response {
    match tokio::fs::read(&state.viewer).await {
        Ok(body) => (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            body,
        )
            .into_response(),
        Err(e) => {
            tracing::error!("viewer page {}: {e}", state.viewer.display());
            error(StatusCode::INTERNAL_SERVER_ERROR, "viewer.html missing")
        }
    }
}

async fn list_streams(State(state): Shared) -> Json<Value> {
    let list: Vec<Value> = state
        .streams
        .list()
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "label": streams::label(&s.name),
                "ready": s.is_ready(),
                "audio": s.audio.is_some(),
                "viewers": state.sessions.viewers(&s.name),
            })
        })
        .collect();
    Json(json!({ "streams": list }))
}

async fn whep_offer(
    State(state): Shared,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let Some(stream) = state.streams.get(&name) else {
        return error(StatusCode::NOT_FOUND, "not found");
    };
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > MAX_SDP_BYTES) {
        return error(StatusCode::BAD_REQUEST, "bad offer");
    }
    let offer = match axum::body::to_bytes(body, MAX_SDP_BYTES).await {
        Ok(b) if !b.is_empty() => match String::from_utf8(b.to_vec()) {
            Ok(s) => s,
            Err(_) => return error(StatusCode::BAD_REQUEST, "bad offer"),
        },
        _ => return error(StatusCode::BAD_REQUEST, "bad offer"),
    };
    let Some(slot) = state.sessions.try_reserve() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "too many viewers");
    };

    let (pc, answer) = match rtc::answer_offer(&state.api, stream.tracks(), offer).await {
        Ok(ok) => ok,
        Err(OfferError::BadOffer(e)) => {
            tracing::warn!("{name}: bad offer: {e}");
            return error(StatusCode::BAD_REQUEST, "bad offer");
        }
        Err(OfferError::Internal(e)) => {
            tracing::error!("{name}: WHEP failed: {e}");
            return error(StatusCode::INTERNAL_SERVER_ERROR, "WHEP failed");
        }
    };

    let id = sessions::new_id();
    let location = format!("/whep-session/{name}/whep/{id}");
    state.sessions.insert(slot, id.clone(), name.clone(), pc);
    tracing::info!(
        "{name}: session {id} opened ({} in total)",
        state.sessions.count()
    );

    let mut resp = (StatusCode::CREATED, answer).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/sdp"),
    );
    h.insert(
        header::LOCATION,
        HeaderValue::from_str(&location).expect("name and id are ASCII"),
    );
    resp
}

async fn whep_delete(State(state): Shared, Path((name, id)): Path<(String, String)>) -> Response {
    if streams::is_valid_name(&name)
        && sessions::is_valid_id(&id)
        && state.sessions.close_for(&name, &id)
    {
        StatusCode::OK.into_response()
    } else {
        error(StatusCode::NOT_FOUND, "not found")
    }
}

async fn stats(State(state): Shared) -> Json<Value> {
    let mut per_stream = Map::new();
    let mut total_bytes = 0;
    for s in state.streams.list() {
        total_bytes += s.bytes();
        per_stream.insert(
            s.name.clone(),
            json!({
                "ready": s.is_ready(),
                "viewers": state.sessions.viewers(&s.name),
                "bytes": s.bytes(),
            }),
        );
    }
    Json(json!({
        "clients": state.sessions.count(),
        "total_bytes": total_bytes,
        "capture_alive": state.streams.get("screen").is_some_and(|s| s.is_ready()),
        "streams": per_stream,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::DEFAULT_EXPIRY;
    use axum::http::Request;
    use std::time::{Duration, Instant};
    use tower::ServiceExt;

    async fn state_with(specs: &[(&str, u16)], max: usize, viewer: PathBuf) -> Arc<AppState> {
        let specs: Vec<_> = specs.iter().map(|(n, p)| (n.to_string(), *p)).collect();
        let (api, _) = rtc::build_api(0).await.unwrap();
        Arc::new(AppState {
            streams: Arc::new(StreamRegistry::new(&specs).unwrap()),
            sessions: Sessions::new(max, DEFAULT_EXPIRY),
            api,
            viewer,
        })
    }

    async fn state() -> Arc<AppState> {
        state_with(
            &[("p2", 5008), ("screen", 5004), ("p1", 5006)],
            16,
            PathBuf::from("/nonexistent/viewer.html"),
        )
        .await
    }

    async fn call(
        state: &Arc<AppState>,
        method: &str,
        uri: &str,
        body: Vec<u8>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/sdp")
            .body(Body::from(body))
            .unwrap();
        let resp = router(state.clone()).oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, headers, body.to_vec())
    }

    async fn get_json(state: &Arc<AppState>, uri: &str) -> Value {
        let (status, _, body) = call(state, "GET", uri, vec![]).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_slice(&body).unwrap()
    }

    #[tokio::test]
    async fn streams_are_listed_screen_first_with_labels() {
        let state = state().await;
        state
            .streams
            .get("p1")
            .unwrap()
            .record_packet(10, Instant::now());
        let body = get_json(&state, "/api/streams").await;
        assert_eq!(
            body,
            json!({"streams": [
                {"name": "screen", "label": "Screen", "ready": false, "audio": false, "viewers": 0},
                {"name": "p1", "label": "Player 1", "ready": true, "audio": false, "viewers": 0},
                {"name": "p2", "label": "Player 2", "ready": false, "audio": false, "viewers": 0},
            ]})
        );
    }

    #[tokio::test]
    async fn ready_goes_false_two_seconds_after_the_last_packet() {
        let state = state().await;
        let screen = state.streams.get("screen").unwrap();
        let old = Instant::now()
            .checked_sub(Duration::from_millis(2100))
            .unwrap();
        screen.record_packet(10, old);
        let body = get_json(&state, "/api/streams").await;
        assert_eq!(body["streams"][0]["ready"], json!(false));

        screen.record_packet(10, Instant::now());
        let body = get_json(&state, "/api/streams").await;
        assert_eq!(body["streams"][0]["ready"], json!(true));
    }

    #[tokio::test]
    async fn offer_errors() {
        let state = state().await;
        let cases: [(&str, Vec<u8>, StatusCode); 7] = [
            ("/whep/p9", b"x".to_vec(), StatusCode::NOT_FOUND),
            ("/whep/p3", b"x".to_vec(), StatusCode::NOT_FOUND), // valid name, no such stream
            ("/whep/../x", b"x".to_vec(), StatusCode::NOT_FOUND),
            ("/whep/..%2Fx", b"x".to_vec(), StatusCode::NOT_FOUND),
            ("/whep/screen", vec![], StatusCode::BAD_REQUEST),
            (
                "/whep/screen",
                vec![b'x'; MAX_SDP_BYTES + 1],
                StatusCode::BAD_REQUEST,
            ),
            ("/whep/screen", b"not sdp".to_vec(), StatusCode::BAD_REQUEST),
        ];
        for (uri, body, want) in cases {
            let (status, _, _) = call(&state, "POST", uri, body).await;
            assert_eq!(status, want, "POST {uri}");
        }
        assert_eq!(state.sessions.count(), 0);
    }

    #[tokio::test]
    async fn offer_at_the_cap_gets_503() {
        let state = state_with(&[("screen", 5004)], 0, PathBuf::new()).await;
        let (status, _, _) = call(&state, "POST", "/whep/screen", b"v=0".to_vec()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn delete_unknown_session_is_404() {
        let state = state().await;
        let id = sessions::new_id();
        for uri in [
            format!("/whep-session/screen/whep/{id}"),
            "/whep-session/screen/whep/..%2F..%2Fx".to_string(),
            format!("/whep-session/p9/whep/{id}"),
            "/whep-session/screen/whep/abc".to_string(),
        ] {
            let (status, _, _) = call(&state, "DELETE", &uri, vec![]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "DELETE {uri}");
        }
    }

    #[tokio::test]
    async fn viewer_page_health_and_stats() {
        let state = state().await;
        let (status, _, body) = call(&state, "GET", "/", vec![]).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["error"],
            "viewer.html missing"
        );

        let page = std::env::temp_dir().join(format!("prysm-viewer-{}.html", sessions::new_id()));
        std::fs::write(&page, "<title>Prysm</title>").unwrap();
        let state = state_with(&[("screen", 5004)], 16, page.clone()).await;
        let (status, headers, body) = call(&state, "GET", "/", vec![]).await;
        std::fs::remove_file(&page).unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
        assert_eq!(body, b"<title>Prysm</title>");
        assert!(headers.get("access-control-allow-origin").is_none());

        let (status, _, body) = call(&state, "GET", "/health", vec![]).await;
        assert_eq!((status, body.as_slice()), (StatusCode::OK, &b"ok"[..]));

        state
            .streams
            .get("screen")
            .unwrap()
            .record_packet(1200, Instant::now());
        assert_eq!(
            get_json(&state, "/stats").await,
            json!({
                "clients": 0,
                "total_bytes": 1200,
                "capture_alive": true,
                "streams": {"screen": {"ready": true, "viewers": 0, "bytes": 1200}},
            })
        );

        let (status, _, _) = call(&state, "GET", "/nope", vec![]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
