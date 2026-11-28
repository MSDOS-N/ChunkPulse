use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, oneshot};

use chunkpulse_core::{
    ActionQueue, ActionResult, ChunkActionKind, ChunkPulseConfig, ChunkTelemetryView,
    SnapshotSummary, WorldOverview,
};

use crate::auth::{AuthManager, SessionInfo};

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLES_CSS: &str = include_str!("../web/styles.css");
const APP_JS: &str = include_str!("../web/app.js");
const ICON_PNG: &[u8] = include_bytes!("../../chunkpulse-mod/assets/chunkpulse/icon.png");

pub type OverviewProvider = Arc<dyn Fn() -> Arc<WorldOverview> + Send + Sync>;
pub type SnapshotsProvider = Arc<dyn Fn(&str, i32, i32) -> Vec<SnapshotSummary> + Send + Sync>;

#[derive(Clone)]
pub struct WebContext {
    pub auth: Arc<AuthManager>,
    pub config: Arc<RwLock<ChunkPulseConfig>>,
    pub overview_provider: OverviewProvider,
    pub snapshots_provider: SnapshotsProvider,
    pub action_queue: Arc<ActionQueue>,
    ws_tx: broadcast::Sender<String>,
}

impl WebContext {
    pub fn new(
        auth: Arc<AuthManager>,
        config: Arc<RwLock<ChunkPulseConfig>>,
        overview_provider: OverviewProvider,
        snapshots_provider: SnapshotsProvider,
        action_queue: Arc<ActionQueue>,
    ) -> Self {
        let (ws_tx, _) = broadcast::channel(16);
        Self {
            auth,
            config,
            overview_provider,
            snapshots_provider,
            action_queue,
            ws_tx,
        }
    }

    pub fn broadcast_overview(&self) {
        if self.ws_tx.receiver_count() == 0 {
            return;
        }
        let overview = (self.overview_provider)();
        if let Ok(json) = serde_json::to_string(&*overview) {
            let _ = self.ws_tx.send(json);
        }
    }
}

pub struct WebServerHandle {
    shutdown_tx: Option<oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
    pub bound_addr: String,
}

impl WebServerHandle {
    pub fn start(ctx: WebContext) -> Result<Self, String> {
        let cfg = ctx.config.read().web.clone();
        let bind_str = format!("{}:{}", cfg.bind_addr, cfg.port);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("chunkpulse-web")
            .build()
            .map_err(|e| format!("Failed to build tokio runtime: {e}"))?;

        let listener = rt
            .block_on(tokio::net::TcpListener::bind(&bind_str))
            .map_err(|e| format!("Failed to bind web server to {bind_str}: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or(bind_str);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let router = build_router(ctx.clone());

        let join = std::thread::Builder::new()
            .name("chunkpulse-web-main".to_string())
            .spawn(move || {
                rt.block_on(async move {
                    let push_ctx = ctx.clone();
                    let push_task = tokio::spawn(async move {
                        loop {
                            let interval_ms = push_ctx
                                .config
                                .read()
                                .web
                                .ws_push_interval_ms
                                .clamp(100, 5000);
                            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
                            push_ctx.broadcast_overview();
                        }
                    });

                    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                        let _ = shutdown_rx.await;
                    });
                    let _ = server.await;
                    push_task.abort();
                });
            })
            .map_err(|e| format!("Failed to spawn web server thread: {e}"))?;

        Ok(Self {
            shutdown_tx: Some(shutdown_tx),
            join: Some(join),
            bound_addr: local_addr,
        })
    }

    pub fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

pub fn build_router(ctx: WebContext) -> Router {
    Router::new()
        .route("/", get(serve_index))
        .route("/assets/styles.css", get(serve_css))
        .route("/assets/app.js", get(serve_js))
        .route("/assets/icon.png", get(serve_icon))
        .route("/api/auth/exchange", post(api_auth_exchange))
        .route("/api/auth/me", get(api_auth_me))
        .route("/api/overview", get(api_overview))
        .route("/api/chunk", get(api_chunk_detail))
        .route("/api/chunk/quarantine", post(api_chunk_quarantine))
        .route("/api/chunk/unfreeze", post(api_chunk_unfreeze))
        .route("/api/chunk/purge", post(api_chunk_purge))
        .route("/api/chunk/regenerate", post(api_chunk_regenerate))
        .route("/api/chunk/undo", post(api_chunk_undo))
        .route("/ws", get(ws_handler))
        .with_state(ctx)
}

async fn serve_index() -> impl IntoResponse {
    Html(INDEX_HTML)
}

async fn serve_css() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        STYLES_CSS,
    )
}

async fn serve_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        APP_JS,
    )
}

async fn serve_icon() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/png")], ICON_PNG)
}

fn extract_session_token(headers: &HeaderMap, query_session: Option<&str>) -> Option<String> {
    if let Some(s) = query_session {
        if !s.is_empty() {
            return Some(s.to_string());
        }
    }
    if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(bearer) = auth.strip_prefix("Bearer ") {
            return Some(bearer.trim().to_string());
        }
    }
    if let Some(cookie_hdr) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for part in cookie_hdr.split(';') {
            let trimmed = part.trim();
            if let Some(val) = trimmed.strip_prefix("cp_session=") {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn require_auth(
    ctx: &WebContext,
    headers: &HeaderMap,
    query_session: Option<&str>,
) -> Result<SessionInfo, StatusCode> {
    let token = extract_session_token(headers, query_session).ok_or(StatusCode::UNAUTHORIZED)?;
    ctx.auth
        .verify_session(&token)
        .ok_or(StatusCode::UNAUTHORIZED)
}

#[derive(Deserialize)]
struct ExchangeReq {
    token: String,
}

#[derive(Serialize)]
struct ExchangeResp {
    session: String,
    actor: String,
    expires_at_unix: u64,
}

async fn api_auth_exchange(
    State(ctx): State<WebContext>,
    Json(req): Json<ExchangeReq>,
) -> Response {
    let session_ttl = ctx.config.read().web.session_ttl_secs;
    let Some(info) = ctx.auth.exchange_token(req.token.trim(), session_ttl) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "Invalid or expired login token" })),
        )
            .into_response();
    };

    let cookie = format!(
        "cp_session={}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}",
        info.token, session_ttl
    );
    let mut resp = Json(ExchangeResp {
        session: info.token,
        actor: info.actor,
        expires_at_unix: info.expires_at_unix,
    })
    .into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn api_auth_me(State(ctx): State<WebContext>, headers: HeaderMap) -> Response {
    match require_auth(&ctx, &headers, None) {
        Ok(sess) => Json(serde_json::json!({
            "authenticated": true,
            "actor": sess.actor,
            "expires_at_unix": sess.expires_at_unix,
        }))
        .into_response(),
        Err(code) => (
            code,
            Json(serde_json::json!({ "authenticated": false })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct OverviewQuery {
    dim: Option<String>,
}

async fn api_overview(
    State(ctx): State<WebContext>,
    headers: HeaderMap,
    Query(q): Query<OverviewQuery>,
) -> Response {
    if let Err(code) = require_auth(&ctx, &headers, None) {
        return code.into_response();
    }
    let mut ov = (*((ctx.overview_provider)())).clone();
    if let Some(dim) = q.dim.filter(|d| !d.is_empty()) {
        ov.active_chunks.retain(|c| c.dim == dim);
        ov.players.retain(|p| p.dim == dim);
    }
    Json(ov).into_response()
}

#[derive(Deserialize)]
struct ChunkQuery {
    dim: String,
    cx: i32,
    cz: i32,
}

#[derive(Serialize)]
struct ChunkDetailResp {
    chunk: Option<ChunkTelemetryView>,
    snapshots: Vec<SnapshotSummary>,
}

async fn api_chunk_detail(
    State(ctx): State<WebContext>,
    headers: HeaderMap,
    Query(q): Query<ChunkQuery>,
) -> Response {
    if let Err(code) = require_auth(&ctx, &headers, None) {
        return code.into_response();
    }
    let ov = (ctx.overview_provider)();
    let chunk = ov
        .active_chunks
        .iter()
        .find(|c| c.dim == q.dim && c.cx == q.cx && c.cz == q.cz)
        .cloned();
    let snapshots = (ctx.snapshots_provider)(&q.dim, q.cx, q.cz);
    Json(ChunkDetailResp { chunk, snapshots }).into_response()
}

#[derive(Deserialize)]
struct ChunkActionReq {
    dim: String,
    cx: i32,
    cz: i32,
    reason: Option<String>,
    confirm: Option<String>,
    snapshot_id: Option<String>,
}

async fn dispatch_action(
    ctx: &WebContext,
    actor: String,
    dim: String,
    cx: i32,
    cz: i32,
    kind: ChunkActionKind,
) -> (StatusCode, Json<ActionResult>) {
    let rx = ctx.action_queue.submit(dim, cx, cz, actor, kind);
    match tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(20))).await {
        Ok(Ok(res)) => {
            let status = if res.ok {
                StatusCode::OK
            } else {
                StatusCode::BAD_REQUEST
            };
            (status, Json(res))
        }
        Ok(Err(_)) => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(ActionResult::err("Server tick did not process action in time")),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ActionResult::err(format!("Internal join error: {e}"))),
        ),
    }
}

async fn api_chunk_quarantine(
    State(ctx): State<WebContext>,
    headers: HeaderMap,
    Json(req): Json<ChunkActionReq>,
) -> Response {
    let Ok(sess) = require_auth(&ctx, &headers, None) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    dispatch_action(
        &ctx,
        sess.actor,
        req.dim,
        req.cx,
        req.cz,
        ChunkActionKind::Quarantine { reason: req.reason },
    )
    .await
    .into_response()
}

async fn api_chunk_unfreeze(
    State(ctx): State<WebContext>,
    headers: HeaderMap,
    Json(req): Json<ChunkActionReq>,
) -> Response {
    let Ok(sess) = require_auth(&ctx, &headers, None) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    dispatch_action(
        &ctx,
        sess.actor,
        req.dim,
        req.cx,
        req.cz,
        ChunkActionKind::Unfreeze,
    )
    .await
    .into_response()
}

async fn api_chunk_purge(
    State(ctx): State<WebContext>,
    headers: HeaderMap,
    Json(req): Json<ChunkActionReq>,
) -> Response {
    let Ok(sess) = require_auth(&ctx, &headers, None) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    dispatch_action(
        &ctx,
        sess.actor,
        req.dim,
        req.cx,
        req.cz,
        ChunkActionKind::Purge,
    )
    .await
    .into_response()
}

async fn api_chunk_regenerate(
    State(ctx): State<WebContext>,
    headers: HeaderMap,
    Json(req): Json<ChunkActionReq>,
) -> Response {
    let Ok(sess) = require_auth(&ctx, &headers, None) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let expected = format!("{},{}", req.cx, req.cz);
    if req.confirm.as_deref().map(str::trim) != Some(expected.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(ActionResult::err(format!(
                "Confirmation mismatch: pass confirm=\"{expected}\" to regenerate chunk"
            ))),
        )
            .into_response();
    }
    dispatch_action(
        &ctx,
        sess.actor,
        req.dim,
        req.cx,
        req.cz,
        ChunkActionKind::Regenerate,
    )
    .await
    .into_response()
}

async fn api_chunk_undo(
    State(ctx): State<WebContext>,
    headers: HeaderMap,
    Json(req): Json<ChunkActionReq>,
) -> Response {
    let Ok(sess) = require_auth(&ctx, &headers, None) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    dispatch_action(
        &ctx,
        sess.actor,
        req.dim,
        req.cx,
        req.cz,
        ChunkActionKind::Undo {
            snapshot_id: req.snapshot_id,
        },
    )
    .await
    .into_response()
}

#[derive(Deserialize)]
struct WsQuery {
    session: Option<String>,
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(ctx): State<WebContext>,
    headers: HeaderMap,
    Query(q): Query<WsQuery>,
) -> Response {
    if let Err(code) = require_auth(&ctx, &headers, q.session.as_deref()) {
        return code.into_response();
    }
    ws.on_upgrade(move |socket| handle_ws(socket, ctx))
}

async fn handle_ws(socket: WebSocket, ctx: WebContext) {
    let (mut sender, mut receiver) = socket.split();
    let initial = (ctx.overview_provider)();
    if let Ok(json) = serde_json::to_string(&*initial) {
        if sender.send(Message::Text(json.into())).await.is_err() {
            return;
        }
    }

    let mut rx = ctx.ws_tx.subscribe();
    loop {
        tokio::select! {
            msg = rx.recv() => {
                match msg {
                    Ok(payload) => {
                        if sender.send(Message::Text(payload.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(Message::Ping(p))) => {
                        let _ = sender.send(Message::Pong(p)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn test_ctx() -> WebContext {
        let auth = Arc::new(AuthManager::new());
        let cfg = Arc::new(RwLock::new(ChunkPulseConfig::default()));
        let ov = Arc::new(WorldOverview::default());
        let overview_provider: OverviewProvider = Arc::new(move || ov.clone());
        let snapshots_provider: SnapshotsProvider = Arc::new(|_, _, _| Vec::new());
        let action_queue = Arc::new(ActionQueue::new());
        WebContext::new(auth, cfg, overview_provider, snapshots_provider, action_queue)
    }

    #[tokio::test]
    async fn auth_and_regenerate_confirmation_flow() {
        let ctx = test_ctx();
        let ott = ctx.auth.issue_one_time_token("Console", 60);
        let app = build_router(ctx.clone());

        // Unauthenticated overview fails
        let res = app
            .clone()
            .oneshot(Request::get("/api/overview").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

        // Exchange OTT for session
        let ex_req = Request::post("/api/auth/exchange")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(format!(r#"{{"token":"{ott}"}}"#)))
            .unwrap();
        let ex_res = app.clone().oneshot(ex_req).await.unwrap();
        assert_eq!(ex_res.status(), StatusCode::OK);
        let body = ex_res.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let session = parsed["session"].as_str().unwrap().to_string();

        // Replay OTT fails
        let replay = app
            .clone()
            .oneshot(
                Request::post("/api/auth/exchange")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"token":"{ott}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);

        // Regenerate without confirmation fails 400
        let regen_bad = app
            .clone()
            .oneshot(
                Request::post("/api/chunk/regenerate")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, format!("Bearer {session}"))
                    .body(Body::from(r#"{"dim":"minecraft:overworld","cx":3,"cz":-2}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(regen_bad.status(), StatusCode::BAD_REQUEST);

        // Regenerate with confirmation submits to ActionQueue and receives response
        let q = ctx.action_queue.clone();
        tokio::spawn(async move {
            loop {
                if let Some(req) = q.pop() {
                    let _ = req
                        .reply
                        .send(ActionResult::ok_with_snapshot("Regenerated", "snap_1".to_string()));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });

        let regen_ok = app
            .oneshot(
                Request::post("/api/chunk/regenerate")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, format!("Bearer {session}"))
                    .body(Body::from(
                        r#"{"dim":"minecraft:overworld","cx":3,"cz":-2,"confirm":"3,-2"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(regen_ok.status(), StatusCode::OK);
    }
}
