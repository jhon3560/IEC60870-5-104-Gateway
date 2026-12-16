//! SCADA 数据采集网关守护进程(无头)。
//!
//! 职责: IEC104 采集、主备切换、SOE 归档、InfluxDB 写入 —— 不依赖图形界面。
//! 对外提供:
//!   - REST API  http://127.0.0.1:9090/api/... (配置 CRUD / 运行控制 / 查询)
//!   - WebSocket  /api/ws (链路状态/活跃链路/数据增量/SOE 事件推送)
//!
//! 控制台(iec104master-app)通过 HTTP+WS 连接本进程进行展示与配置。
//!
//! 环境变量:
//!   SCADA_GATEWAY_BIND  监听地址(默认 0.0.0.0:9090,局域网可访问)
//!   SCADA_GATEWAY_TOKEN API 鉴权令牌(设置后所有请求须携带
//!                       `Authorization: Bearer <token>`,空=仅限本机无鉴权)

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query, State};
use std::net::SocketAddr;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use iec104master_app_lib::scada_auth::AuthManager;
use iec104master_app_lib::scada_db::Database;
use iec104master_app_lib::scada_service as svc;
use iec104master_app_lib::scada_runtime::ScadaState;
use serde::Deserialize;
use std::sync::Arc;
use tower_http::cors::CorsLayer;

type AppState = Arc<ScadaState>;



fn ok<T: serde::Serialize>(v: T) -> Response {
    Json(v).into_response()
}

fn fail(e: String) -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response()
}

fn result<T: serde::Serialize>(r: Result<T, String>) -> Response {
    match r {
        Ok(v) => ok(v),
        Err(e) => fail(e),
    }
}

/// 在阻塞线程池执行重写操作(持 std::sync::Mutex 的事务循环,如批量导入测点),
/// 避免阻塞 Tokio worker 线程(R4/P2)。返回与 svc 层一致的 Result<T,String>。
async fn spawn_blocking_result<T, F>(f: F) -> Result<T, String>
where
    T: serde::Serialize + Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(r) => r,
        Err(e) => Err(format!("后台任务执行失败: {e}")),
    }
}

// ---------------------------------------------------------------------------
// 查询参数
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct LocalQuery {
    local: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SoeQuery {
    station_id: Option<String>,
    before_id: Option<i64>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct ImportModeQuery {
    /// 点表 CSV 导入模式: "replace" = 覆盖导入(先清后导)。
    #[serde(default)]
    mode: Option<String>,
}

#[derive(Deserialize)]
struct ParseFrameReq {
    /// IEC104 报文 hex 串(可含空格/换行)。
    hex: String,
}

impl ImportModeQuery {
    fn replace(&self) -> bool {
        self.mode.as_deref().is_some_and(|m| m == "replace")
    }
}

// ---------------------------------------------------------------------------
// 鉴权: Cookie 会话(用户登录) 或 Bearer SCADA_GATEWAY_TOKEN(机器通道)。
// 登录/静态资源豁免;配置写与运行操作统一要求已认证。
// ---------------------------------------------------------------------------

const SESSION_COOKIE: &str = "scada_session";
const SESSION_MAX_AGE_SECS: u64 = 7 * 24 * 3600;

/// 提取 Cookie 头中指定名称的值。
fn cookie_value(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    let header = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    for part in header.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k == name {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// 从请求提取会话票据: Cookie 优先;其次 Bearer/查询参数(非机器令牌)。
/// 桌面壳(Tauri)跨源 fetch 不携带 SameSite=Lax Cookie,登录后改用 Bearer 会话票据。
fn session_from_request(
    headers: &axum::http::HeaderMap,
    uri: &axum::http::Uri,
    machine_token: &str,
) -> Option<String> {
    if let Some(sid) = cookie_value(headers, SESSION_COOKIE) {
        return Some(sid);
    }
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !bearer.is_empty() && bearer != machine_token {
        return Some(bearer.to_string());
    }
    if !bearer.is_empty() && machine_token.is_empty() {
        return Some(bearer.to_string());
    }
    // ?token= 查询参数(仅 WS/集群互信路径接受,其余路径只认 Header)。
    if let Some(q) = uri.query() {
        let allow_query = {
            let p = uri.path().strip_prefix("/api").unwrap_or(uri.path());
            p == "/ws" || p.starts_with("/cluster/")
        };
        if allow_query {
            for kv in q.split('&') {
                if let Some((k, v)) = kv.split_once('=') {
                    if k == "token" && !v.is_empty() && v != machine_token {
                        return Some(v.to_string());
                    }
                }
            }
        }
    }
    None
}

async fn auth_check(
    State((token, auth, require_pwd_change)): State<(String, Arc<AuthManager>, bool)>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    // 登录接口豁免(自身校验用户名密码)。
    {
        let p = path.strip_prefix("/api").unwrap_or(&path);
        if p == "/auth/login" {
            log::info!("登录请求到达: {method} {path}");
            return next.run(req).await;
        }
    }
    let denied = || {
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "未认证: 请登录或携带访问令牌" })),
        )
            .into_response()
    };
    // 1. 机器通道: Bearer 令牌(WS 经 ?token= 查询参数,浏览器 WebSocket 无法自定义头)。
    if !token.is_empty() {
        let header_ok = req
            .headers()
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|t| t == token)
            .unwrap_or(false);
        let query_ok = {
            let p = req.uri().path().strip_prefix("/api").unwrap_or(req.uri().path());
            (p == "/ws" || p.starts_with("/cluster/"))
                && req
                    .uri()
                    .query()
                    .map(|q| {
                        q.split('&').any(|kv| {
                            kv.split_once('=')
                                .map(|(k, v)| k == "token" && v == token)
                                .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false)
        };
        if header_ok || query_ok {
            return next.run(req).await;
        }
    }
    // 2. 用户通道: Cookie 会话或 Bearer 会话票据(桌面壳跨源)。
    if let Some(sid) = session_from_request(req.headers(), req.uri(), &token) {
        if let Some((_, default_pwd)) = auth.validate_session(&sid) {
            // 严格模式(SCADA_GATEWAY_REQUIRE_PWD_CHANGE 默认 1=开启):
            // 默认密码未修改前拒绝配置写与遥控(仅 GET 与 /auth/* 放行)。
            if default_pwd && require_pwd_change {
                let p = req.uri().path().strip_prefix("/api").unwrap_or(req.uri().path());
                if req.method() != axum::http::Method::GET && !p.starts_with("/auth/") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(serde_json::json!({ "error": "默认密码尚未修改: 请点击控制台左下角「修改密码」后再执行操作" })),
                    )
                        .into_response();
                }
            }
            return next.run(req).await;
        }
    }
    log::info!("鉴权失败(拒绝): {method} {path}");
    denied()
}

fn session_user(
    headers: &axum::http::HeaderMap,
    uri: &axum::http::Uri,
    token: &str,
    auth: &Arc<AuthManager>,
) -> Option<String> {
    session_from_request(headers, uri, token).and_then(|sid| auth.validate_session(&sid).map(|(u, _)| u))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginReq {
    username: String,
    password: String,
}

// ---------------------------------------------------------------------------
// WS 广播
// ---------------------------------------------------------------------------

/// P2-36: WS 连接数上限(超限拒绝握手,防单客户端/批量连接撑爆内存)。
const WS_MAX_CONNECTIONS: usize = 128;
static WS_ACTIVE_CONNECTIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 连接计数守卫: 建连时计数 +1,连接结束(Drop)时 -1。
struct WsConnSlot;
impl Drop for WsConnSlot {
    fn drop(&mut self) {
        WS_ACTIVE_CONNECTIONS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 尝试占一个 WS 连接名额;满则拒绝(不占名额)。
fn try_acquire_ws_slot() -> Option<WsConnSlot> {
    if WS_ACTIVE_CONNECTIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= WS_MAX_CONNECTIONS {
        WS_ACTIVE_CONNECTIONS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        None
    } else {
        Some(WsConnSlot)
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(scada): State<AppState>,
    headers: axum::http::HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    // P2-36: 连接数上限 —— 超限拒绝握手(429)。
    let Some(slot) = try_acquire_ws_slot() else {
        log::warn!("WS 连接数已达上限({WS_MAX_CONNECTIONS}),拒绝新握手");
        return (StatusCode::TOO_MANY_REQUESTS, "WS 连接数超限").into_response();
    };
    // 握手时记录会话(机器令牌通道为 None,不参与会话失效)。
    // 桌面壳跨源不带 Cookie,经 ?token= 传会话票据。
    let token = scada.api_token();
    let session = session_from_request(&headers, &uri, &token);
    // P2-36: 消息/帧/写缓冲上限 —— 单客户端无法用超大帧或停滞读取撑爆内存。
    // axum 0.8 已移除 0.7 的 max_send_queue(消息数),等效约束为字节化
    // max_write_buffer_size(出站背压,慢客户端不再无界堆积)。
    ws.max_message_size(8 * 1024 * 1024)      // 入站单消息 8MB
        .max_frame_size(64 * 1024)            // 入站单帧 64KB(前端仅发小命令帧)
        .max_write_buffer_size(1024 * 1024)   // 出站缓冲 1MB(须 > write_buffer_size 128KiB)
        .on_upgrade(move |socket| ws_loop(socket, scada, session, slot))
}

async fn ws_loop(socket: WebSocket, scada: AppState, session: Option<String>, _slot: WsConnSlot) {
    let (mut tx, mut rx) = socket.split();
    let mut events = scada.runtime.subscribe();
    let auth = scada.auth.clone();
    // 连上先推一帧全站状态快照。
    let snap = serde_json::json!({
        "kind": "status_snapshot",
        "stations": scada.runtime.all_status(),
    });
    if tx.send(Message::Text(snap.to_string().into())).await.is_err() {
        return;
    }
    // 会话周期校验: 登出/过期后由服务端主动断开连接。
    let mut session_tick = tokio::time::interval(std::time::Duration::from_secs(30));
    session_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = session_tick.tick() => {
                if let (Some(auth), Some(sid)) = (&auth, &session) {
                    if auth.validate_session(sid).is_none() {
                        log::info!("WS 会话已失效,断开连接");
                        break;
                    }
                }
            }
            ev = events.recv() => {
                match ev {
                    Ok(ev) => {
                        let text = serde_json::to_string(&ev).unwrap_or_default();
                        if tx.send(Message::Text(text.into())).await.is_err() { break; }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        log::warn!("WS 广播落后 {n} 条");
                        let _ = tx.send(Message::Text(
                            serde_json::json!({ "kind": "lagged", "skipped": n }).to_string().into(),
                        )).await;
                    }
                    Err(_) => break,
                }
            }
            msg = rx.next() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 路由
// ---------------------------------------------------------------------------

fn router(scada: AppState, token: String, auth: Arc<AuthManager>, require_pwd_change: bool) -> Router {
    let api = Router::new()
        .route("/auth/login", post(move |State(scada): State<AppState>, ConnectInfo(ip): ConnectInfo<SocketAddr>, Json(b): Json<LoginReq>| async move {
            let auth = scada.auth.clone().expect("auth not mounted");
            // C1：Argon2 在 spawn_blocking + 并发闸门中执行，避免阻塞 tokio worker。
            let ip_s = ip.ip().to_string();
            let (uname, pwd) = (b.username.clone(), b.password.clone());
            match auth.login_async(&ip_s, &uname, &pwd).await {
                Ok(sid) => {
                    log::info!("登录成功: user={} ip={}", b.username, ip.ip());
                    let cookie = format!(
                        "{}={}; HttpOnly; Path=/; SameSite=Lax; Max-Age={}",
                        SESSION_COOKIE, sid, SESSION_MAX_AGE_SECS
                    );
                    let default_pwd = auth.using_default_password(&b.username);
                    let expires_at = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() + SESSION_MAX_AGE_SECS)
                        .unwrap_or(0);
                    (
                        StatusCode::OK,
                        [(axum::http::header::SET_COOKIE, cookie)],
                        Json(serde_json::json!({
                            "username": b.username,
                            "defaultPwd": default_pwd,
                            // 严格模式开关(前端据此决定是否显示改密横幅)
                            "requirePwdChange": require_pwd_change,
                            // 桌面壳跨源 Cookie 不被携带 → 用 Bearer 会话票据
                            "sessionToken": sid,
                            "expiresAt": expires_at,
                        })),
                    )
                        .into_response()
                }
                Err(e) => {
                    log::warn!("登录失败: user={} ip={} 原因={}", b.username, ip.ip(), e);
                    (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": e }))).into_response()
                }
            }
        }))
        .route("/auth/logout", post(|State(scada): State<AppState>, headers: axum::http::HeaderMap, uri: axum::http::Uri| async move {
            let auth = scada.auth.clone().expect("auth not mounted");
            let token = scada.api_token();
            if let Some(sid) = session_from_request(&headers, &uri, &token) {
                auth.logout(&sid);
            }
            let cookie = format!("{}=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0", SESSION_COOKIE);
            (
                StatusCode::OK,
                [(axum::http::header::SET_COOKIE, cookie)],
                Json(serde_json::json!({ "ok": true })),
            )
                .into_response()
        }))
        .route("/auth/me", get(|State(scada): State<AppState>, headers: axum::http::HeaderMap, uri: axum::http::Uri| async move {
            let auth = scada.auth.clone().expect("auth not mounted");
            let token = scada.api_token();
            match session_user(&headers, &uri, &token, &auth) {
                Some(u) => ok(serde_json::json!({ "username": u, "defaultPwd": auth.using_default_password(&u) })),
                None => (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": "未登录" }))).into_response(),
            }
        }))
        .route("/auth/change-password", post(|State(scada): State<AppState>, headers: axum::http::HeaderMap, uri: axum::http::Uri, Json(b): Json<serde_json::Value>| async move {
            let auth = scada.auth.clone().expect("auth not mounted");
            let token = scada.api_token();
            let Some(u) = session_user(&headers, &uri, &token, &auth) else {
                return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": "未登录" }))).into_response();
            };
            let old = b.get("oldPassword").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let new = b.get("newPassword").and_then(|v| v.as_str()).unwrap_or("").to_string();
            match auth.change_password_async(&u, &old, &new).await {
                Ok(()) => ok(serde_json::json!({ "ok": true })),
                Err(e) => fail(e),
            }
        }))
        .route("/health", get(|State(_s): State<AppState>| async move {
            ok(serde_json::json!({ "ok": true, "service": "scada-gatewayd", "version": env!("CARGO_PKG_VERSION") }))
        }))
        // 单位树
        .route("/tree", get(|State(s): State<AppState>| async move { result(spawn_blocking_result(move || svc::get_tree(&s)).await) }))
        .route("/groups", post(|State(s): State<AppState>, Json(a): Json<svc::GroupArgs>| async move { result(spawn_blocking_result(move || svc::create_group(&s, a)).await) }))
        .route("/groups/{id}/rename", post(|State(s): State<AppState>, Path(id): Path<i64>, Json(a): Json<svc::GroupArgs>| async move { result(spawn_blocking_result(move || svc::rename_group(&s, id, a.name)).await) }))
        .route("/groups/{id}/move", post(|State(s): State<AppState>, Path(id): Path<i64>, Json(a): Json<svc::GroupArgs>| async move { result(spawn_blocking_result(move || svc::move_group(&s, id, a.parent_id)).await) }))
        .route("/groups/{id}", axum::routing::delete(|State(s): State<AppState>, Path(id): Path<i64>| async move { result(spawn_blocking_result(move || svc::delete_group(&s, id)).await) }))
        // 子站
        .route("/stations", post(|State(s): State<AppState>, Json(a): Json<svc::StationArgs>| async move { result(spawn_blocking_result(move || svc::create_station(&s, a)).await) }))
        .route("/stations/{id}", post(|State(s): State<AppState>, Path(id): Path<i64>, Json(a): Json<svc::StationArgs>| async move { result(spawn_blocking_result(move || svc::update_station(&s, id, a.name, a.group_id)).await) }))
        .route("/stations/{id}/start", post(|State(s): State<AppState>, Path(id): Path<i64>| async move { result(spawn_blocking_result(move || svc::set_station_enabled_by_id(&s, id, true)).await) }))
        .route("/stations/{id}/stop", post(|State(s): State<AppState>, Path(id): Path<i64>| async move { result(spawn_blocking_result(move || svc::set_station_enabled_by_id(&s, id, false)).await) }))
        .route("/stations/{id}", axum::routing::delete(|State(s): State<AppState>, Path(id): Path<i64>| async move { result(spawn_blocking_result(move || svc::delete_station(&s, id)).await) }))
        .route("/stations/enable", post(|State(s): State<AppState>, Json(a): Json<serde_json::Value>| async move {
            let sid = a.get("stationId").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let enabled = a.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
            result(spawn_blocking_result(move || svc::set_station_enabled(&s, &sid, enabled)).await)
        }))
        // 链路
        .route("/stations/{sid}/links", get(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(spawn_blocking_result(move || svc::list_links(&s, &sid)).await) }))
        .route("/links", post(|State(s): State<AppState>, Json(a): Json<svc::LinkArgs>| async move { result(spawn_blocking_result(move || svc::create_link(&s, a)).await) }))
        .route("/links/{id}", post(|State(s): State<AppState>, Path(id): Path<i64>, Json(a): Json<svc::LinkArgs>| async move { result(spawn_blocking_result(move || svc::update_link(&s, a, id)).await) }))
        .route("/links/{id}/start", post(|State(s): State<AppState>, Path(id): Path<i64>| async move { result(spawn_blocking_result(move || svc::set_link_enabled(&s, id, true)).await) }))
        .route("/links/{id}/stop", post(|State(s): State<AppState>, Path(id): Path<i64>| async move { result(spawn_blocking_result(move || svc::set_link_enabled(&s, id, false)).await) }))
        .route("/links/{id}", axum::routing::delete(|State(s): State<AppState>, Path(id): Path<i64>| async move { result(spawn_blocking_result(move || svc::delete_link(&s, id)).await) }))
        // 测点
        .route("/stations/{sid}/points", get(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(spawn_blocking_result(move || svc::list_points(&s, &sid)).await) }))
        .route("/stations/{sid}/points", axum::routing::delete(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(spawn_blocking_result(move || svc::delete_station_points(&s, &sid)).await) }))
        .route("/stations/{sid}/points/csv", get(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(spawn_blocking_result(move || svc::export_points_csv(&s, &sid)).await) }))
        .route("/stations/{sid}/points/csv", post(|State(s): State<AppState>, Path(sid): Path<String>, Query(q): Query<ImportModeQuery>, body: String| async move { result(spawn_blocking_result(move || svc::import_points_csv(&s, &sid, &body, q.replace())).await) }))
        .route("/points/csv/template", get(|| async move { ok(svc::points_csv_template()) }))
        .route("/points", post(|State(s): State<AppState>, Json(a): Json<svc::PointArgs>| async move { result(spawn_blocking_result(move || svc::create_point(&s, a)).await) }))
        .route("/points/{id}", post(|State(s): State<AppState>, Path(id): Path<i64>, Json(a): Json<svc::PointArgs>| async move { result(spawn_blocking_result(move || svc::update_point(&s, a, id)).await) }))
        .route("/points/{id}", axum::routing::delete(|State(s): State<AppState>, Path(id): Path<i64>| async move { result(spawn_blocking_result(move || svc::delete_point(&s, id)).await) }))
        .route("/points/bulk", post(|State(s): State<AppState>, Json(a): Json<Vec<svc::PointArgs>>| async move { result(spawn_blocking_result(move || svc::bulk_create_points(&s, a)).await) }))
        // 离线报文解析(服务端复用 iec104sim-core::decode)。
        .route("/tools/parse-frame", post(|Json(b): Json<ParseFrameReq>| async move { result(spawn_blocking_result(move || svc::parse_frame_hex(&b.hex)).await) }))
        // 参数
        .route("/stations/{sid}/params", get(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(spawn_blocking_result(move || svc::get_params(&s, &sid)).await) }))
        .route("/params", post(|State(s): State<AppState>, Json(p): Json<iec104master_app_lib::scada_db::StationParams>| async move { result(spawn_blocking_result(move || svc::save_params(&s, p)).await) }))
        // SOE
        .route("/trend", get(|State(s): State<AppState>, Query(q): Query<iec104master_app_lib::scada_service::TrendQuery>| async move { result(spawn_blocking_result(move || svc::trend_query(&s, q)).await) }))
        .route("/soe", get(|State(s): State<AppState>, Query(q): Query<SoeQuery>| async move { result(spawn_blocking_result(move || svc::query_soe(&s, q.station_id.as_deref(), q.before_id, q.limit)).await) }))
        // 运行时状态
        .route("/status", get(|State(s): State<AppState>, Query(q): Query<LocalQuery>| async move {
            let local = q.local.as_deref().is_some_and(|v| v == "1" || v == "true");
            match spawn_blocking_result(move || {
                if local { Ok(svc::all_status_local(&s)) } else { Ok(svc::all_status(&s)) }
            }).await {
                Ok(v) => ok(v),
                Err(e) => fail(e),
            }
        }))
        .route("/stations/{sid}/detail", get(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(spawn_blocking_result(move || svc::station_detail(&s, &sid)).await) }))
        .route("/stations/{sid}/links/status", get(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(spawn_blocking_result(move || svc::list_link_status(&s, &sid)).await) }))
        .route("/stations/{sid}/links/{lid}/logs", get(|State(s): State<AppState>, Path((sid, lid)): Path<(String, String)>| async move { result(spawn_blocking_result(move || svc::link_logs(&s, &sid, &lid)).await) }))
        // 运行控制
        .route("/stations/{sid}/gi", post(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(svc::send_gi(&s, &sid).await) }))
        .route("/stations/{sid}/clock", post(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(svc::send_clock_sync(&s, &sid).await) }))
        .route("/stations/{sid}/counter", post(|State(s): State<AppState>, Path(sid): Path<String>| async move { result(svc::send_counter_read(&s, &sid).await) }))
        .route("/control", post(|State(s): State<AppState>, Json(a): Json<svc::ControlArgs>| async move { result(svc::send_control(&s, a).await) }))
        // InfluxDB
        .route("/influx/config", get(|State(s): State<AppState>| async move { ok(svc::get_influx_config(&s)) }))
        .route("/influx/config", post(|State(s): State<AppState>, Json(c): Json<iec104master_app_lib::scada_influx::InfluxConfig>| async move { result(spawn_blocking_result(move || svc::save_influx_config(&s, c)).await) }))
        .route("/influx/stats", get(|State(s): State<AppState>| async move { ok(svc::get_influx_stats(&s)) }))
        .route("/influx/test", post(|Json(c): Json<iec104master_app_lib::scada_influx::InfluxConfig>| async move { result(spawn_blocking_result(move || svc::test_influx(c)).await) }))
        // MQTT
        .route("/mqtt/config", get(|State(s): State<AppState>| async move { ok(svc::get_mqtt_config(&s)) }))
        .route("/mqtt/config", post(|State(s): State<AppState>, Json(c): Json<iec104master_app_lib::scada_mqtt::MqttConfig>| async move { result(spawn_blocking_result(move || svc::save_mqtt_config(&s, c)).await) }))
        .route("/mqtt/stats", get(|State(s): State<AppState>| async move { ok(svc::get_mqtt_stats(&s)) }))
        .route("/mqtt/test", post(|Json(c): Json<iec104master_app_lib::scada_mqtt::MqttConfig>| async move { result(spawn_blocking_result(move || svc::test_mqtt(c)).await) }))
        // 集群
        .route("/cluster/status", get(|State(s): State<AppState>| async move { ok(svc::cluster_report(&s)) }))
        .route("/cluster/config", get(|State(s): State<AppState>| async move { ok(svc::get_cluster_config(&s)) }))
        .route("/cluster/config", post(|State(s): State<AppState>, Json(c): Json<iec104master_app_lib::scada_cluster::ClusterConfig>| async move { result(spawn_blocking_result(move || svc::save_cluster_config(&s, c)).await) }))
        .route("/cluster/config-dump", get(|State(s): State<AppState>| async move {
            // P1-18: 集群未启用(或无管理器/令牌为空)时该端点不透出任何配置 ——
            // 加密形同虚设的明文泄露路径直接封死(404);启用时 payload 已脱敏
            // (口令置空)再 AES-GCM 加密返回。
            let cm = s.runtime.cluster.read().unwrap().clone();
            let Some(cm) = cm else {
                return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "集群未启用" })))
                    .into_response();
            };
            if !cm.config().enabled || cm.api_token().is_empty() {
                return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "集群未启用" })))
                    .into_response();
            }
            let s2 = s.clone();
            match spawn_blocking_result(move || svc::get_config_dump(&s2)).await {
                Ok(d) => {
                    let plain = serde_json::to_string(&d).unwrap_or_default();
                    let enc = iec104master_app_lib::scada_cluster::encrypt_sync_payload(
                        &plain, &cm.api_token(),
                    )
                    .unwrap_or_else(|e| {
                        log::error!("config-dump 加密失败: {e}");
                        plain.clone()
                    });
                    Response::builder()
                        .header("Content-Type", "text/plain")
                        .body(axum::body::Body::from(enc))
                        .unwrap()
                        .into_response()
                }
                Err(e) => fail(e),
            }
        }))
        .route("/cluster/config-sync", post(|State(s): State<AppState>, body: String| async move {
            // P1-13 fail-closed: 集群未启用时直接拒绝(不再把明文当合法负载导入);
            // 集群启用时解密失败(令牌不符/篡改/base64 损坏)同样拒绝,不回退原文。
            let cm = s.runtime.cluster.read().unwrap().clone();
            let Some(cm) = cm else {
                return fail("集群未启用,拒绝配置同步".into());
            };
            if !cm.config().enabled {
                return fail("集群未启用,拒绝配置同步".into());
            }
            // P1-17 复核: 「集群启用但令牌为空」时 decrypt_sync_payload 会明文直通
            // (encrypt/decrypt 空令牌=原样透传)。启动时 main() 已自动禁用空令牌
            // 集群,此处兜底拒绝运行时被 API 重新启用的边角,杜绝明文负载当合法
            // 配置导入。
            if cm.api_token().is_empty() {
                return fail("集群已启用但未配置访问令牌(SCADA_GATEWAY_TOKEN),拒绝配置同步".into());
            }
            let plain = match iec104master_app_lib::scada_cluster::decrypt_sync_payload(&body, &cm.api_token()) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            match serde_json::from_str::<iec104master_app_lib::scada_db::ConfigDump>(&plain) {
                Ok(d) => result(spawn_blocking_result(move || svc::apply_config_sync(&s, d)).await),
                Err(e) => fail(format!("同步负载解析失败: {e}")),
            }
        }))
        // WS
        .route("/ws", get(ws_handler))
        .layer(axum::middleware::from_fn_with_state(
            (token.clone(), auth.clone(), require_pwd_change),
            auth_check,
        ))
        .with_state(scada);

    // 静态前端(公开,任意主机浏览器即可打开控制台)。
    let ui_path = std::env::var("SCADA_GATEWAY_UI")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../master-frontend/dist")
        });
    let static_svc = tower_http::services::ServeDir::new(&ui_path)
        .fallback(tower_http::services::ServeFile::new(ui_path.join("index.html")));
    // P2-37: 静态白名单过滤 —— dotfile 与非前端后缀一律 404。
    // 防静态根误配(默认回落到源码树)时提供 .git/config、.rs、.db 等敏感文件。
    let static_router = Router::new()
        .fallback_service(static_svc)
        .layer(axum::middleware::from_fn(static_guard));

    // CORS 白名单: 桌面壳(tauri://)与本机浏览器;凭据模式不允许通配 origin。
    let cors = CorsLayer::new()
        .allow_origin(tower_http::cors::AllowOrigin::predicate(
            |origin: &axum::http::HeaderValue, _req: &axum::http::request::Parts| {
                let Ok(o) = origin.to_str() else { return false };
                o.starts_with("http://127.0.0.1:")
                    || o.starts_with("http://localhost:")
                    || o.starts_with("https://127.0.0.1:")
                    || o.starts_with("https://localhost:")
                    || o.starts_with("tauri://localhost")
                    || o.starts_with("http://tauri.localhost")
            },
        ))
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::PUT,
            axum::http::Method::DELETE,
            axum::http::Method::OPTIONS,
        ])
        .allow_headers([axum::http::header::CONTENT_TYPE, axum::http::header::AUTHORIZATION])
        .allow_credentials(true);
    // P1-15: 全局安全响应头(SetResponseHeaderLayer,对所有 /api 与静态页生效)。
    //   - X-Content-Type-Options: nosniff —— 防 MIME 类型嗅探;
    //   - X-Frame-Options: DENY —— 防点击劫持(前端无 iframe 嵌套,可 DENY);
    //   - Referrer-Policy: no-referrer —— 防经 Referer 泄露令牌/内网地址。
    // 说明: 本项目默认 HTTP 明文局域网部署,不强制 HSTS;Cookie 不追加 Secure
    // (桌面壳走 http://127.0.0.1 跨源),HTTPS 场景可在反向代理层补全。
    Router::new()
        .nest("/api", api)
        .fallback_service(static_router)
        .layer(cors)
        // P1-16: 全局请求体上限 8MB(axum 默认 2MB,CSV 导入放宽到 8MB;
        // 超限返回 413,防止超大请求体拖垮解析/导入)。
        .layer(tower_http::limit::RequestBodyLimitLayer::new(8 * 1024 * 1024))
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::X_CONTENT_TYPE_OPTIONS,
            axum::http::HeaderValue::from_static("nosniff"),
        ))
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::X_FRAME_OPTIONS,
            axum::http::HeaderValue::from_static("DENY"),
        ))
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::REFERRER_POLICY,
            axum::http::HeaderValue::from_static("no-referrer"),
        ))
}

/// P2-37: 静态文件白名单中间件。拒绝两类请求:
/// - 任意路径段以 `.` 开头(dotfile: /.git/config、/.env、/.ssh/...);
/// - 带非前端后缀的路径(.db/.rs/.php/...),防静态根误配时泄露源码树敏感文件。
/// 无扩展名路径放行(SPA 路由经 ServeDir fallback 回退 index.html)。
async fn static_guard(
    req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path();
    let dotfile = path.split('/').any(|seg| seg.starts_with('.') && !seg.is_empty());
    let ext = path.rsplit('.').next().unwrap_or("");
    let bad_ext = path.contains('.') && !matches!(
        ext.to_ascii_lowercase().as_str(),
        "html" | "js" | "css" | "woff" | "woff2" | "png" | "jpg" | "jpeg"
            | "gif" | "svg" | "ico" | "json" | "webp" | "map" | "txt"
    );
    if dotfile || bad_ext {
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    }
    next.run(req).await
}

fn init_logging() {
    let log_dir = std::env::var("SCADA_GATEWAY_LOG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let base = std::env::var("XDG_DATA_HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| {
                    std::path::PathBuf::from(
                        std::env::var("HOME").unwrap_or_else(|_| ".".into()),
                    )
                    .join(".local/share")
                });
            base.join("com.iec104master.dev/logs")
        });
    if let Err(e) = std::fs::create_dir_all(&log_dir) {
        eprintln!("创建日志目录失败: {e}");
        env_logger::init();
        return;
    }
    let log_file = log_dir.join("scada-gatewayd.log");
    let stdout = log4rs::append::console::ConsoleAppender::builder().build();
    // 滚动策略: 单文件 20MB 触发滚动,保留 5 个历史文件(scada-gatewayd.1.log ... .5.log)。
    use log4rs::append::rolling_file::policy::compound::roll::fixed_window::FixedWindowRollerBuilder;
    use log4rs::append::rolling_file::policy::compound::trigger::size::SizeTrigger;
    use log4rs::append::rolling_file::policy::compound::CompoundPolicy;
    let policy = CompoundPolicy::new(
        Box::new(SizeTrigger::new(20 * 1024 * 1024)),
        Box::new(
            FixedWindowRollerBuilder::default()
                .build("scada-gatewayd.{}.log", 5)
                .expect("构建滚动策略失败"),
        ),
    );
    let rolling = log4rs::append::rolling_file::RollingFileAppender::builder()
        .encoder(Box::new(log4rs::encode::pattern::PatternEncoder::new(
            "{d(%Y-%m-%d %H:%M:%S%.3f)} {l} {m}{n}",
        )))
        .build(log_file, Box::new(policy))
        .unwrap_or_else(|e| panic!("创建日志文件 appender 失败: {e}"));
    let config = log4rs::Config::builder()
        .appender(log4rs::config::Appender::builder().build("stdout", Box::new(stdout)))
        .appender(log4rs::config::Appender::builder().build("file", Box::new(rolling)))
        .build(
            log4rs::config::Root::builder()
                .appender("stdout")
                .appender("file")
                .build(log::LevelFilter::Info),
        )
        .unwrap();
    log4rs::init_config(config).expect("初始化日志失败");
    log::info!("日志文件: {}", log_dir.join("scada-gatewayd.log").display());
}

#[tokio::main]
async fn main() {
    init_logging();
    let db_path = daemon_db_path();
    log::info!("SCADA 守护进程启动,配置库: {}", db_path.display());
    let db = Arc::new(Database::open(db_path).expect("打开配置库失败"));
    let auth = AuthManager::new(db.clone());
    let scada = ScadaState::with_auth(db, Some(auth.clone()));
    *scada.api_token.write().unwrap() = std::env::var("SCADA_GATEWAY_TOKEN").unwrap_or_default();
    // 会话表/登录限速表周期清理(防长期运行内存缓慢增长)。
    {
        let auth_gc = auth.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(600));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                auth_gc.gc();
            }
        });
    }
    // 集群管理器: 读取配置;enabled 时先挂门控再拉起链路(仅拥有者上线)。
    let api_token = std::env::var("SCADA_GATEWAY_TOKEN").unwrap_or_default();
    let mut cluster_cfg = iec104master_app_lib::scada_cluster::load_cluster_config(&scada.db);
    if cluster_cfg.enabled && api_token.is_empty() {
        // 空令牌时节点互信必断(心跳/config-sync 全 401)→ 自动禁用集群并持久化,
        // 单机运行,避免 HA 节点互相判死。
        log::error!(
            "集群模式已启用但未设置 SCADA_GATEWAY_TOKEN: 节点互信将全部失败,已自动禁用集群(单机运行)。请配置令牌后重新启用。"
        );
        cluster_cfg.enabled = false;
        let _ = svc::save_cluster_config(&scada, cluster_cfg.clone());
    }
    let cm = iec104master_app_lib::scada_cluster::ClusterManager::new(
        cluster_cfg,
        scada.db.clone(),
        scada.runtime.clone(),
        api_token,
    );
    *scada.runtime.cluster.write().unwrap() = Some(cm.clone());
    cm.start();
    // 为所有 enabled 子站拉起链路(集群模式下仅本节点拥有的子站)。
    scada.runtime.start_all();

    // 严格模式(默认开启): 1=true 时,默认密码未改前拒绝配置写/遥控。
    // P0-8: 原默认 0(允许默认密码直接操作),生产部署即被利用,改默认 1。
    let require_pwd_change = std::env::var("SCADA_GATEWAY_REQUIRE_PWD_CHANGE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(true);
    if require_pwd_change {
        log::info!("已启用默认密码严格模式: 未改密前配置写/遥控将被拒绝。");
        // P0-8: 启动时检测默认口令未修改 → 显式告警引导改密。
        if auth.using_default_password(iec104master_app_lib::scada_auth::DEFAULT_USER) {
            log::warn!(
                "检测到管理员仍在使用默认口令(hxzn@8888): 请立即登录并修改密码;修改前配置写/遥控被拒绝。"
            );
        }
    }
    let bind = std::env::var("SCADA_GATEWAY_BIND").unwrap_or_else(|_| "0.0.0.0:9090".into());
    let token = std::env::var("SCADA_GATEWAY_TOKEN").unwrap_or_default();
    if token.is_empty() {
        log::warn!("未设置 SCADA_GATEWAY_TOKEN: 用户通道仍可用(登录密码);集群互信与机器通道不可用。");
    } else {
        log::info!("已启用 Bearer 令牌鉴权。");
    }
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .unwrap_or_else(|e| panic!("绑定 {bind} 失败: {e}"));
    log::info!("REST API 就绪: http://{bind} (WS: /api/ws)");
    axum::serve(
        listener,
        router(scada, token, auth, require_pwd_change).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("HTTP 服务失败");
}

fn daemon_db_path() -> std::path::PathBuf {
    std::env::var("SCADA_GATEWAY_DB")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let base = std::env::var("XDG_DATA_HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| {
                    std::path::PathBuf::from(
                        std::env::var("HOME").unwrap_or_else(|_| ".".into()),
                    )
                    .join(".local/share")
                });
            base.join("com.iec104master.dev/scada.db")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    /// 测试用网关状态: 临时目录 SQLite 库 + 认证管理器。
    /// 每次调用独立目录(cargo test 并行跑,同一路径会互踩)。
    static TEST_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    fn test_state() -> (AppState, Arc<AuthManager>) {
        let seq = TEST_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("scada-gw-test-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("scada-gatewayd-test.db");
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", db_path.display(), suffix));
        }
        let db = Arc::new(Database::open(db_path).unwrap());
        let auth = AuthManager::new(db.clone());
        (ScadaState::with_auth(db, Some(auth.clone())), auth)
    }

    /// 构建完整 router 后对指定 URI 发一次请求,返回响应。
    fn get(uri: &str, token: &str) -> Response {
        let (scada, auth) = test_state();
        let app = router(scada, token.to_string(), auth, false);
        app.oneshot(
            axum::http::Request::builder()
                .uri(uri)
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .block_on_ok()
    }

    trait BlockOnOk:
        std::future::Future<Output = Result<Response, std::convert::Infallible>> + Sized
    {
        fn block_on_ok(self) -> Response {
            tokio::runtime::Runtime::new().unwrap().block_on(self).unwrap()
        }
    }
    impl<F: std::future::Future<Output = Result<Response, std::convert::Infallible>>> BlockOnOk for F {}

    /// P1-15: 所有响应(含 401)均携带安全响应头。
    #[test]
    fn security_headers_present_on_all_responses() {
        let res = get("/api/health", "test-token");
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()
                .get(axum::http::header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            res.headers()
                .get(axum::http::header::X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert_eq!(
            res.headers()
                .get(axum::http::header::REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
    }

    /// P1-15: 未认证请求同样携带安全响应头(防点击劫持不能因 401 缺失)。
    #[test]
    fn security_headers_present_even_when_unauthorized() {
        let (scada, auth) = test_state();
        let app = router(scada, "test-token".into(), auth, false);
        let res = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/health")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .block_on_ok();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            res.headers()
                .get(axum::http::header::X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
    }

    /// P1-18: 集群未启用时 /api/cluster/config-dump 返回 404,不透出明文配置。
    #[test]
    fn config_dump_rejected_when_cluster_disabled() {
        let (scada, auth) = test_state();
        // 不挂集群管理器(runtime.cluster = None)= 集群未启用。
        let app = router(scada, "test-token".into(), auth, false);
        let res = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/cluster/config-dump")
                    .header(axum::http::header::AUTHORIZATION, "Bearer test-token")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .block_on_ok();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    /// P1-21: SoeQuery 按 camelCase 解析前端参数(stationId/beforeId/limit),
    /// 子站过滤与 loadMore 游标不再被忽略。
    #[test]
    fn soe_query_accepts_camel_case_params() {
        let uri: axum::http::Uri = "/api/soe?stationId=S1&beforeId=42&limit=7".parse().unwrap();
        let q = Query::<SoeQuery>::try_from_uri(&uri).unwrap();
        assert_eq!(q.station_id.as_deref(), Some("S1"));
        assert_eq!(q.before_id, Some(42));
        assert_eq!(q.limit, Some(7));
        // snake_case 不再被识别(前端从未发送过),避免误以为双通道兼容。
        let uri2: axum::http::Uri = "/api/soe?station_id=S1".parse().unwrap();
        let q2 = Query::<SoeQuery>::try_from_uri(&uri2).unwrap();
        assert_eq!(q2.station_id, None, "snake_case 参数应被忽略");
    }

    /// P2-36: WS 连接数上限 —— 满员后拒绝新握手,释放后恢复可用。
    #[test]
    fn ws_connection_cap_rejects_when_full() {
        use std::sync::atomic::Ordering;
        // 先记录当前占用,结束后还原(防并行测试相互踩踏)。
        let before = WS_ACTIVE_CONNECTIONS.load(Ordering::SeqCst);
        let mut held: Vec<WsConnSlot> = Vec::new();
        // 填满剩余名额。
        while let Some(s) = try_acquire_ws_slot() {
            held.push(s);
        }
        assert_eq!(
            WS_ACTIVE_CONNECTIONS.load(Ordering::SeqCst),
            WS_MAX_CONNECTIONS,
            "应恰好占满 {WS_MAX_CONNECTIONS} 个名额"
        );
        assert!(try_acquire_ws_slot().is_none(), "满员后应拒绝新握手");
        drop(held);
        assert_eq!(
            WS_ACTIVE_CONNECTIONS.load(Ordering::SeqCst),
            before,
            "连接结束应归还名额"
        );
        assert!(try_acquire_ws_slot().is_some(), "释放后应可再建连");
        WS_ACTIVE_CONNECTIONS.store(before, Ordering::SeqCst);
    }

    /// P2-37: 静态白名单 —— dotfile 与非前端后缀一律 404,前端资源/SPA 路由正常。
    #[test]
    fn static_guard_rejects_dotfiles_and_bad_extensions() {
        for bad in ["/.git/config", "/.env", "/scada.db", "/config.rs", "/secret.yaml", "/../etc/passwd"] {
            let res = get(bad, "test-token");
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{bad} 应被静态白名单拒绝");
        }
        // 前端资源正常出;SPA 无扩展名路由回退 index.html。
        let ok = get("/index.html", "test-token");
        assert_eq!(ok.status(), StatusCode::OK, "index.html 应正常提供");
        let spa = get("/station/1", "test-token");
        assert_eq!(spa.status(), StatusCode::OK, "SPA 路由应回退 index.html");
        let asset = get("/assets/index.js", "test-token");
        assert_eq!(asset.status(), StatusCode::OK, "白名单内前端资源应正常提供");
        // 静态守卫只作用于静态路径,/api 不受影响。
        let api = get("/api/health", "test-token");
        assert_eq!(api.status(), StatusCode::OK, "/api 不受静态守卫影响");
    }
}

