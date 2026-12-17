//! 本地 Web 控制台 + REST API（令牌鉴权；默认仅回环）。
use crate::control::{parse_action, CommandRequest, CommandSource};
use crate::runtime::{now_ms, Runtime};
use crate::state::SimFaultRequest;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::broadcast;

const INDEX_HTML: &str = include_str!("../web/index.html");

#[derive(Deserialize)]
struct ControlReq {
    action: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    value: Option<f64>,
    #[serde(default)]
    confirm: Option<bool>,
    #[serde(default)]
    cmd_id: Option<String>,
}

#[derive(Deserialize)]
struct ModeReq {
    mode: String,
    #[serde(default)]
    confirm: Option<bool>,
}

fn authed(rt: &Runtime, headers: &HeaderMap) -> bool {
    if let Some(v) = headers.get("x-auth-token").and_then(|v| v.to_str().ok()) {
        if v == rt.token {
            return true;
        }
    }
    if let Some(v) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
        if let Some(t) = v.strip_prefix("Bearer ") {
            if t == rt.token {
                return true;
            }
        }
    }
    false
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"ok": false, "error": "未授权：请提供正确的访问令牌"})),
    )
        .into_response()
}

fn err_resp(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({"ok": false, "error": msg.into()}))).into_response()
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn api_overview(State(rt): State<Arc<Runtime>>, headers: HeaderMap) -> Response {
    if !authed(&rt, &headers) {
        return unauthorized();
    }
    Json(rt.overview_json()).into_response()
}

async fn api_history(
    State(rt): State<Arc<Runtime>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !authed(&rt, &headers) {
        return unauthorized();
    }
    let minutes: f64 = q
        .get("minutes")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(5.0)
        .clamp(0.5, 7.0 * 24.0 * 60.0);
    let since = now_ms() - (minutes * 60_000.0) as i64;
    let rows = rt.storage.history_since(since, 3000);
    Json(json!({"minutes": minutes, "rows": rows, "now": now_ms()})).into_response()
}

async fn api_events(
    State(rt): State<Arc<Runtime>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !authed(&rt, &headers) {
        return unauthorized();
    }
    let limit: usize = q
        .get("limit")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50)
        .min(200);
    Json(json!({"events": rt.storage.recent_events(limit)})).into_response()
}

async fn api_commands(
    State(rt): State<Arc<Runtime>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !authed(&rt, &headers) {
        return unauthorized();
    }
    let limit: usize = q
        .get("limit")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50)
        .min(200);
    Json(json!({"commands": rt.storage.recent_commands(limit), "audit": rt.storage.recent_audit(limit)})).into_response()
}

async fn api_control(
    State(rt): State<Arc<Runtime>>,
    headers: HeaderMap,
    Json(req): Json<ControlReq>,
) -> Response {
    if !authed(&rt, &headers) {
        return unauthorized();
    }
    if req.confirm != Some(true) {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "控制命令必须携带 confirm=true（防误确认）",
        );
    }
    let (action, target) = match parse_action(&req.action, req.target.as_deref(), req.value) {
        Ok(v) => v,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    let cmd = CommandRequest {
        id: req.cmd_id.unwrap_or_default(),
        source: CommandSource::Local,
        action,
        target,
        actor: "local-web".into(),
    };
    match rt.execute_command(cmd).await {
        Ok(rec) => Json(json!({"ok": true, "command": rec})).into_response(),
        Err(e) => err_resp(StatusCode::CONFLICT, e),
    }
}

async fn api_mode(
    State(rt): State<Arc<Runtime>>,
    headers: HeaderMap,
    Json(req): Json<ModeReq>,
) -> Response {
    if !authed(&rt, &headers) {
        return unauthorized();
    }
    if req.confirm != Some(true) {
        return err_resp(StatusCode::BAD_REQUEST, "切换控制模式必须携带 confirm=true");
    }
    match rt.set_mode(&req.mode, "local-web") {
        Ok(()) => Json(json!({"ok": true, "mode": req.mode})).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_sim_fault(
    State(rt): State<Arc<Runtime>>,
    headers: HeaderMap,
    Json(req): Json<SimFaultRequest>,
) -> Response {
    if !authed(&rt, &headers) {
        return unauthorized();
    }
    match rt.sim_set_fault(&req.inverter_id, req.fault) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn spawn_web(
    rt: Arc<Runtime>,
    mut shutdown: broadcast::Receiver<()>,
) -> Result<(std::net::SocketAddr, tokio::task::JoinHandle<()>), String> {
    let bind = rt.config.web.bind.clone();
    let port = rt.config.web.port;
    let listener = TcpListener::bind((bind.as_str(), port))
        .await
        .map_err(|e| format!("Web 监听 {bind}:{port} 失败: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = Router::new()
        .route("/", get(index))
        .route("/api/overview", get(api_overview))
        .route("/api/history", get(api_history))
        .route("/api/events", get(api_events))
        .route("/api/commands", get(api_commands))
        .route("/api/control", post(api_control))
        .route("/api/mode", post(api_mode))
        .route("/api/sim/fault", post(api_sim_fault))
        .with_state(rt);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown.recv().await;
            })
            .await;
    });
    Ok((addr, handle))
}
