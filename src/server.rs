use crate::open_target::{resolve_open_target, OpenTargetError, TargetKind};
use crate::protocol::{
    DriverState, ElementDomInfo, ElementRef, ExecResult, RectInfo, Session, SnapshotCache, TabInfo,
    WsIncoming,
};
use crate::{config, html};
use anyhow::{anyhow, Result};
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header::ORIGIN, HeaderMap, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{mpsc, oneshot, Mutex, Notify};
use uuid::Uuid;

const HOST: &str = "127.0.0.1";
const API_PORT: u16 = 18767;
const LOOPBACK_API_ORIGIN: &str = "http://127.0.0.1:18767";
const LOCALHOST_API_ORIGIN: &str = "http://localhost:18767";
const CHROME_EXTENSION_ORIGIN_PREFIX: &str = "chrome-extension://";
// daemon 在无 CLI/API 业务请求后自动退出，避免浏览器扩展长期保持“已连接”浮层。
const IDLE_SHUTDOWN_TTL: Duration = Duration::from_secs(300);
const IDLE_SHUTDOWN_CHECK_INTERVAL: Duration = Duration::from_secs(5);
/// 等待扩展注册会话的时长，CLI 短命令不应该无限等浏览器上线。
const SESSION_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
/// 不依赖 CLI 参数的内部探测（扩展能力查询、关标签页、读标题等）使用的预算。
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// WebSocket 监听的真实结果。health/doctor 只认这个值，不再拿配置值冒充。
#[derive(Debug, Clone, Default)]
struct WsBinding {
    bound_port: Option<u16>,
    error: Option<String>,
}

#[derive(Clone)]

pub struct AppState {
    driver: Arc<Mutex<DriverState>>,
    receipts: Arc<Mutex<receipts::Registry>>,
    ax_cache: Arc<Mutex<ax::Cache>>,
    locators: Arc<Mutex<locator::Registry>>,
    started_at: SystemTime,
    last_activity: Arc<Mutex<Instant>>,
    shutdown: mpsc::UnboundedSender<()>,
    sessions_ready: Arc<Notify>,
    extension_port: u16,
    api_token: String,
    ws_binding: Arc<Mutex<WsBinding>>,
    conn_seq: Arc<AtomicU64>,
    cleanup_started: Arc<AtomicBool>,
}

#[derive(Debug, Deserialize)]
struct ScanRequest {
    #[serde(default)]
    tabs_only: bool,
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    #[serde(default)]
    text_only: bool,
    #[serde(default = "default_page_timeout")]
    timeout: f64,
}

#[derive(Debug, Deserialize)]
struct ExecRequest {
    #[serde(default)]
    script: String,
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    #[serde(default)]
    no_monitor: bool,
    wait_js: Option<String>,
    #[serde(default = "default_wait_timeout")]
    wait_timeout: f64,
    #[serde(default = "default_wait_interval")]
    wait_interval: f64,
    #[serde(default = "default_page_timeout")]
    timeout: f64,
}

#[derive(Debug, Deserialize)]
struct OpenRequest {
    target: Option<String>,
    url: Option<String>,
    cwd: Option<PathBuf>,
    #[serde(default = "default_active")]
    active: bool,
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    session: Option<String>,
    group_title: Option<String>,
    #[serde(default)]
    window: bool,
    #[serde(default)]
    allow_focus: bool,
    #[serde(default = "default_open_readiness_timeout")]
    readiness_timeout: f64,
}

#[derive(Debug, Deserialize)]
struct CloseRequest {
    tab_id: String,
    browser: Option<String>,
    profile: Option<String>,
}

mod extension;
pub(crate) mod locator;

#[derive(Debug, Clone, Deserialize)]
struct SnapshotRequest {
    #[serde(default)]
    diff: bool,
    #[serde(default)]
    fresh: bool,
    ax_cache_ms: Option<u32>,
    depth: Option<u32>,
    #[serde(flatten)]
    filters: locator::Filters,
    #[serde(default)]
    find: bool,
    query: Option<String>,
    save_locator: Option<String>,
    max_chars: Option<usize>,
    #[serde(default)]
    compact: bool,
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_snapshot_limit")]
    limit: usize,
    #[serde(default)]
    details: bool,
    #[serde(default)]
    controls: bool,
    #[serde(default)]
    viewport: bool,
    #[serde(default = "default_high_level_timeout")]
    timeout: f64,
}

#[derive(Debug, Deserialize)]
struct TargetActionRequest {
    #[serde(flatten)]
    locator: locator::Options,
    wait_response: Option<String>,
    match_request: Option<Value>,
    expect_text: Option<String>,
    expect_json: Option<Value>,
    wait_url: Option<String>,
    wait_change: Option<String>,
    #[serde(default)]
    wait_new_tab: bool,
    target: String,
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    #[serde(default)]
    monitor: bool,
    wait_js: Option<String>,
    #[serde(default = "default_wait_timeout")]
    wait_timeout: f64,
    #[serde(default = "default_wait_interval")]
    wait_interval: f64,
    #[serde(default = "default_high_level_timeout")]
    timeout: f64,
}

#[derive(Debug, Deserialize)]
struct FillRequest {
    #[serde(flatten)]
    locator: locator::Options,
    target: String,
    #[serde(default)]
    value: String,
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    #[serde(default)]
    append: bool,
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    has_value: bool,
    #[serde(default)]
    monitor: bool,
    wait_js: Option<String>,
    #[serde(default = "default_wait_timeout")]
    wait_timeout: f64,
    #[serde(default = "default_wait_interval")]
    wait_interval: f64,
    #[serde(default = "default_high_level_timeout")]
    timeout: f64,
}

#[derive(Debug, Deserialize)]
struct SendKeysRequest {
    keys: String,
    target: Option<String>,
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    #[serde(default)]
    monitor: bool,
    wait_js: Option<String>,
    #[serde(default = "default_wait_timeout")]
    wait_timeout: f64,
    #[serde(default = "default_wait_interval")]
    wait_interval: f64,
    #[serde(default = "default_high_level_timeout")]
    timeout: f64,
}

#[derive(Debug, Deserialize)]
struct ScreenshotRequest {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    target: Option<String>,
    selector: Option<String>,
    out: Option<PathBuf>,
    #[serde(default = "default_screenshot_format")]
    format: String,
    quality: Option<u8>,
    #[serde(default)]
    full_page: bool,
    #[serde(default = "default_high_level_timeout")]
    timeout: f64,
}

#[derive(Debug, Deserialize)]
struct SavePdfRequest {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    out: Option<PathBuf>,
    #[serde(default = "default_pdf_paper")]
    paper: String,
    #[serde(default)]
    landscape: bool,
    #[serde(default = "default_pdf_scale")]
    scale: f64,
    #[serde(default = "default_true")]
    print_background: bool,
    #[serde(default = "default_high_level_timeout")]
    timeout: f64,
}

#[derive(Debug, Deserialize, Default)]
struct TabsQuery {
    browser: Option<String>,
    profile: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct LookupTabQuery {
    browser: Option<String>,
    profile: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct TabtreeQuery {
    tab: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    #[serde(default)]
    full: bool,
}

#[derive(Debug, Clone)]
struct SessionTreeItem {
    browser_id: String,
    profile_id: String,
    profile_label: Option<String>,
    tab_id: String,
    session_key: String,
    title: String,
    url: String,
}

#[derive(Debug, Deserialize)]
struct ProfileLabelRequest {
    label: Option<String>,
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TabRequest {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
}

#[derive(Debug, Deserialize)]
struct NetworkListRequest {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    filter: Option<String>,
    #[serde(default = "default_debug_list_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
struct NetworkDetailRequest {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    request_id: String,
}

#[derive(Debug, Deserialize)]
struct ConsoleListRequest {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    level: Option<String>,
    #[serde(default = "default_debug_list_limit")]
    limit: usize,
}

fn default_active() -> bool {
    true
}

fn default_wait_timeout() -> f64 {
    3.0
}

fn default_open_readiness_timeout() -> f64 {
    10.0
}

fn default_wait_interval() -> f64 {
    0.1
}

fn default_snapshot_limit() -> usize {
    200
}

fn default_high_level_timeout() -> f64 {
    30.0
}

/// exec/scan 的页面脚本预算，与 CLI 的 `--timeout` 默认值保持一致。
fn default_page_timeout() -> f64 {
    60.0
}

fn default_screenshot_format() -> String {
    "png".to_string()
}

fn default_pdf_paper() -> String {
    "a4".to_string()
}

fn default_pdf_scale() -> f64 {
    1.0
}

fn default_true() -> bool {
    true
}

fn default_debug_list_limit() -> usize {
    100
}

#[derive(Debug, Clone, Default)]
struct SessionSelector {
    tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
}

impl SessionSelector {
    fn new(tab_id: Option<String>, browser: Option<String>, profile: Option<String>) -> Self {
        Self {
            tab_id,
            browser,
            profile,
        }
    }
}

pub async fn run_daemon() -> Result<()> {
    let extension_port = config::load_or_create()?.extension_port;
    let addr: SocketAddr = format!("{HOST}:{API_PORT}").parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let api_token = Uuid::new_v4().simple().to_string();
    config::save_api_token(&api_token)?;
    let (shutdown_tx, mut shutdown_rx) = mpsc::unbounded_channel::<()>();
    let state = AppState {
        driver: Arc::new(Mutex::new(DriverState::default())),
        receipts: Default::default(),
        ax_cache: Default::default(),
        locators: Default::default(),
        started_at: SystemTime::now(),
        last_activity: Arc::new(Mutex::new(Instant::now())),
        shutdown: shutdown_tx,
        sessions_ready: Arc::new(Notify::new()),
        extension_port,
        api_token,
        ws_binding: Arc::new(Mutex::new(WsBinding::default())),
        conn_seq: Arc::new(AtomicU64::new(1)),
        cleanup_started: Arc::new(AtomicBool::new(false)),
    };

    let ws_state = state.clone();
    tokio::spawn(async move {
        if let Err(err) = run_ws_server(ws_state).await {
            eprintln!("WebSocket 服务异常: {err:?}");
        }
    });

    let idle_state = state.clone();
    tokio::spawn(async move {
        monitor_idle_shutdown(idle_state).await;
    });

    // token 文件被外部清理后 CLI 会整条链路 401，这里让 daemon 自己把文件补回来。
    let token_state = state.clone();
    tokio::spawn(async move {
        keep_api_token_file(token_state).await;
    });

    let app = build_api_router(state.clone());

    println!("agent-browser-cli rust server listening on http://{addr}");
    let cleanup_state = state.clone();
    let serve_result = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.recv().await;
            cleanup_on_shutdown(&cleanup_state).await;
        })
        .await;
    // Keep the last token file after shutdown. The next daemon rotates it after binding the API
    // port, avoiding an exiting daemon racing with and deleting a newer daemon's token.
    serve_result?;
    Ok(())
}

fn build_api_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .route("/tabs", get(tabs))
        .route("/tabtree", get(tabtree))
        .route("/lookup/tab/:tab_id", get(lookup_tab))
        .route("/lookup/browser/:browser_id", get(lookup_browser))
        .route("/lookup/profile/:profile", get(lookup_profile))
        .route("/profile-label", post(set_profile_label))
        .route("/scan", post(scan))
        .route("/exec", post(exec))
        .route("/open", post(open_tab))
        .route("/close", post(close))
        .route("/batch", post(batch_actions))
        .route("/batch/tracked", post(receipts::submit))
        .route("/batch/result", post(receipts::query))
        .route("/wait", post(actions::wait))
        .route("/snapshot", post(snapshot))
        .route("/snapshot/controls", post(snapshot))
        .route("/snapshot/diff", post(snapshot))
        .route("/frames", post(frames::read))
        .route("/frames/wait", post(frames::wait))
        .route("/snapshot/locate", post(snapshot))
        .route("/find", post(locator::find))
        .route("/locator/click", post(click))
        .route("/locator/fill", post(fill))
        .route("/eval", post(eval_page))
        .route("/click", post(click))
        .route("/click/verify", post(click))
        .route("/fill", post(fill))
        .route("/send-keys", post(send_keys))
        .route("/mouse-click", post(mouse_click))
        .route("/screenshot", post(screenshot))
        .route("/save-pdf", post(save_pdf))
        .route("/network/start", post(network_start))
        .route("/network/list", post(network_list))
        .route("/network/detail", post(network_detail))
        .route("/network/clear", post(network_clear))
        .route("/network/stop", post(network_stop))
        .route("/console/start", post(console_start))
        .route("/console/list", post(console_list))
        .route("/console/clear", post(console_clear))
        .route("/console/stop", post(console_stop))
        .route("/shutdown", post(shutdown))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_api_access,
        ))
        .with_state(state)
}

async fn require_api_access(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if let Err((status, code, message)) = validate_api_access(request.headers(), &state.api_token) {
        return (
            status,
            Json(json!({ "ok": false, "error": message, "error_code": code })),
        )
            .into_response();
    }
    let started = Instant::now();
    let bridge_us = Arc::new(AtomicU64::new(0));
    let mut response = BRIDGE_TIMING_US
        .scope(Arc::clone(&bridge_us), next.run(request))
        .await;
    let daemon_ms = started.elapsed().as_secs_f64() * 1000.0;
    if let Ok(val) = axum::http::HeaderValue::from_str(&format!("{daemon_ms:.2}")) {
        response.headers_mut().insert(TIMING_DAEMON_MS_HEADER, val);
    }
    let bridge_total_us = bridge_us.load(Ordering::Relaxed);
    if bridge_total_us > 0 {
        let bridge_ms = bridge_total_us as f64 / 1000.0;
        if let Ok(val) = axum::http::HeaderValue::from_str(&format!("{bridge_ms:.2}")) {
            response.headers_mut().insert(TIMING_BRIDGE_MS_HEADER, val);
        }
    }
    response
}

pub(crate) const TIMING_DAEMON_MS_HEADER: &str = "x-abc-daemon-ms";
pub(crate) const TIMING_BRIDGE_MS_HEADER: &str = "x-abc-bridge-ms";

tokio::task_local! {
    static BRIDGE_TIMING_US: Arc<AtomicU64>;
}

pub(super) fn record_bridge_duration(elapsed: Duration) {
    let _ = BRIDGE_TIMING_US.try_with(|acc| {
        acc.fetch_add(
            elapsed.as_micros().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    });
}

fn validate_api_access(
    headers: &HeaderMap,
    expected_token: &str,
) -> std::result::Result<(), (StatusCode, &'static str, &'static str)> {
    if let Some(origin) = headers.get(ORIGIN) {
        let allowed = origin
            .to_str()
            .map(|value| matches!(value, LOOPBACK_API_ORIGIN | LOCALHOST_API_ORIGIN))
            .unwrap_or(false);
        if !allowed {
            return Err((
                StatusCode::FORBIDDEN,
                "origin_not_allowed",
                "Browser origins are not allowed to access the local API",
            ));
        }
    }
    let authorized = headers
        .get(config::API_TOKEN_HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == expected_token);
    if !authorized {
        return Err((
            StatusCode::UNAUTHORIZED,
            "invalid_api_token",
            "A valid API token is required",
        ));
    }
    Ok(())
}

fn build_ws_router(state: AppState) -> Router {
    Router::new().route("/", get(ws_handler)).with_state(state)
}

async fn run_ws_server(state: AppState) -> Result<()> {
    let extension_port = state.extension_port;
    let app = build_ws_router(state.clone());
    let addr: SocketAddr = format!("{HOST}:{extension_port}").parse()?;
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(err) => {
            let message = format!("监听 {addr} 失败: {err}");
            let mut binding = state.ws_binding.lock().await;
            binding.bound_port = None;
            binding.error = Some(message.clone());
            return Err(anyhow!(message));
        }
    };
    {
        let mut binding = state.ws_binding.lock().await;
        binding.bound_port = Some(extension_port);
        binding.error = None;
    }
    println!("WebSocket server running on ws://{addr}");
    axum::serve(listener, app).await?;
    Ok(())
}

/// daemon 启动时写过一次 token；文件被清理后在运行期补回，避免 CLI 永久 401。
async fn keep_api_token_file(state: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let Ok(path) = config::api_token_path() else {
            continue;
        };
        let missing = match fs::metadata(&path) {
            Ok(meta) => meta.len() == 0,
            Err(err) => err.kind() == std::io::ErrorKind::NotFound,
        };
        if !missing {
            continue;
        }
        match config::save_api_token(&state.api_token) {
            Ok(()) => eprintln!(
                "API token 文件已丢失，已按当前 token 重新写入: {}",
                path.display()
            ),
            Err(err) => eprintln!("API token 文件补写失败: {err}"),
        }
    }
}

fn is_allowed_extension_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let Some(extension_id) = origin.strip_prefix(CHROME_EXTENSION_ORIGIN_PREFIX) else {
        return false;
    };
    extension_id.len() == 32 && extension_id.bytes().all(|byte| matches!(byte, b'a'..=b'p'))
}

async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !is_allowed_extension_origin(&headers) {
        return (
            StatusCode::FORBIDDEN,
            "WebSocket connections require a Chrome extension Origin",
        )
            .into_response();
    }
    ws.on_upgrade(move |socket| handle_socket(socket, state))
        .into_response()
}

async fn monitor_idle_shutdown(state: AppState) {
    loop {
        tokio::time::sleep(IDLE_SHUTDOWN_CHECK_INTERVAL).await;
        let idle_for = state.last_activity.lock().await.elapsed();
        if idle_for >= IDLE_SHUTDOWN_TTL {
            eprintln!(
                "agent-browser-cli daemon idle for {}s, shutting down",
                idle_for.as_secs()
            );
            cleanup_on_shutdown(&state).await;
            let _ = state.shutdown.send(());
            break;
        }
    }
}

async fn handle_socket(mut socket: WebSocket, state: AppState) {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    // 每条连接一个序号：会话记住自己由哪条连接注册，旧连接断开时只清理自己的会话。
    let conn_id = state.conn_seq.fetch_add(1, Ordering::Relaxed);
    let mut registered_ids: Vec<String> = Vec::new();
    loop {
        tokio::select! {
            Some(outgoing) = rx.recv() => {
                if socket.send(Message::Text(outgoing)).await.is_err() {
                    break;
                }
            }
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { break; };
                let Message::Text(text) = msg else { continue; };
                if text.trim() == r#"{"type":"ping"}"# {
                    continue;
                }
                match serde_json::from_str::<WsIncoming>(&text) {
                    Ok(incoming) => {
                        handle_ws_message(
                            incoming,
                            &state,
                            tx.clone(),
                            &mut registered_ids,
                            conn_id,
                        )
                        .await
                    }
                    Err(err) => eprintln!("WebSocket 消息解析失败: {err}，长度 {} 字节",text.len()),
                }
            }
        }
    }
    {
        let mut driver = state.driver.lock().await;
        driver.extensions.retain(|_, ext| ext.conn_id != conn_id);
        let owned: HashSet<String> = registered_ids.into_iter().collect();
        for id in &owned {
            if let Some(session) = driver.sessions.get_mut(id) {
                // 只标记本连接注册的会话。重连后新连接会用新序号重新注册，
                // 不会被旧连接迟到的清理误标成断开。
                if session.conn_id == conn_id {
                    session.disconnected_at = Some(Instant::now());
                }
            }
        }
        // 挂在断开的连接上的执行请求没必要等到超时，立刻回一条明确错误。
        let pending_ids: Vec<_> = driver
            .pending
            .iter()
            .filter(|(_, p)| p.conn_id == conn_id)
            .map(|(id, _)| id.clone())
            .collect();
        for exec_id in pending_ids {
            if let Some(pending) = driver.pending.remove(&exec_id) {
                let _ = pending.tx.send(Err(anyhow!("浏览器扩展连接已断开")));
            }
            driver.acked.remove(&exec_id);
            driver.active_exec_sessions.remove(&exec_id);
        }
    }
}

fn should_set_default_session(driver: &DriverState, session_key: &str) -> bool {
    match driver.preferred_default_session_key.as_deref() {
        Some(preferred) => preferred == session_key,
        None => driver.default_session_key.is_none(),
    }
}

async fn handle_ws_message(
    incoming: WsIncoming,
    state: &AppState,
    sender: mpsc::UnboundedSender<String>,
    registered_ids: &mut Vec<String>,
    conn_id: u64,
) {
    let mut driver = state.driver.lock().await;
    match incoming {
        WsIncoming::ExtReady {
            browser_id,
            profile_id,
            profile_label,
            extension_version,
            file_scheme_access,
            tabs,
        }
        | WsIncoming::TabsUpdate {
            browser_id,
            profile_id,
            profile_label,
            extension_version,
            file_scheme_access,
            tabs,
        } => {
            let key = (browser_id.clone(), profile_id.clone());
            // 忽略旧连接迟到的列表，避免覆盖刚重连的扩展。
            if driver
                .extensions
                .get(&key)
                .is_some_and(|e| e.conn_id > conn_id)
            {
                return;
            }
            driver.extensions.insert(
                key,
                crate::protocol::Extension {
                    browser_id: browser_id.clone(),
                    profile_id: profile_id.clone(),
                    profile_label: profile_label.clone(),
                    extension_version,
                    file_scheme_access,
                    sender: sender.clone(),
                    conn_id,
                },
            );
            let current: std::collections::HashSet<String> = tabs
                .iter()
                .map(|t| {
                    let tab_id = t.id.to_string().trim_matches('"').to_string();
                    crate::protocol::make_session_key(&browser_id, &profile_id, &tab_id)
                })
                .collect();
            let mut closed = Vec::new();
            for session in driver.sessions.values_mut() {
                if session.info.tab_type == "ext_ws"
                    && session.browser_id == browser_id
                    && session.profile_id == profile_id
                    && !current.contains(&session.session_key)
                {
                    if session.disconnected_at.is_none() {
                        closed.push(session.session_key.clone());
                    }
                    session.disconnected_at = Some(Instant::now());
                }
            }
            if !closed.is_empty() {
                let mut locators = state.locators.lock().await;
                for key in closed {
                    driver.snapshots.remove(&key);
                    locators.remove_session(&key);
                }
            }
            for tab in tabs {
                let info = tab.into_tab_info(&browser_id, &profile_id, profile_label.clone());
                let session_key = info.session_key.clone();
                let tab_id = info.tab_id.clone();
                if !registered_ids.contains(&session_key) {
                    registered_ids.push(session_key.clone());
                }
                driver.latest_session_key = Some(session_key.clone());
                if should_set_default_session(&driver, &session_key) {
                    driver.default_session_key = Some(session_key.clone());
                    if driver.preferred_default_session_key.as_deref() == Some(&session_key) {
                        driver.preferred_default_session_key = None;
                    }
                }
                driver.sessions.insert(
                    session_key.clone(),
                    Session {
                        session_key,
                        tab_id,
                        browser_id: browser_id.clone(),
                        profile_id: profile_id.clone(),
                        profile_label: profile_label.clone(),
                        info,
                        sender: sender.clone(),
                        conn_id,
                        disconnected_at: None,
                    },
                );
            }
            state.sessions_ready.notify_waiters();
        }
        WsIncoming::Ack { id } => {
            // 超时后迟到的 ack 已经没有对应 pending，直接丢弃，否则 acked 会无界增长。
            if driver.pending.contains_key(&id) {
                driver.acked.insert(id.clone());
                if let Some(pending) = driver.pending.get_mut(&id) {
                    pending.delivered_at = Some(Instant::now());
                }
            }
        }
        WsIncoming::Result {
            id,
            result,
            new_tabs,
        } => {
            if let Some(pending) = driver.pending.remove(&id) {
                let _ = pending.tx.send(Ok(ExecResult {
                    data: Some(result),
                    result: None,
                    closed: None,
                    new_tabs,
                }));
            }
            driver.acked.remove(&id);
            driver.active_exec_sessions.remove(&id);
        }
        WsIncoming::Error {
            id,
            error,
            new_tabs,
        } => {
            if let Some(pending) = driver.pending.remove(&id) {
                let mut value = json!({ "error": error });
                if let Some(tabs) = new_tabs {
                    value["newTabs"] = tabs;
                }
                let _ = pending.tx.send(Err(anyhow!(value.to_string())));
            }
            driver.acked.remove(&id);
            driver.active_exec_sessions.remove(&id);
        }
        WsIncoming::Other => {}
    }
}

async fn root() -> &'static str {
    "agent-browser-cli"
}

async fn health(State(state): State<AppState>) -> Json<Value> {
    let active_tabs_count = active_tabs(&state, false).await.len();
    let extension_connected = has_extension_connection(&state).await;
    let profile_capabilities = extension_profile_capabilities(&state).await;
    let ready = extension_connected && active_tabs_count > 0;
    let uptime = state
        .started_at
        .elapsed()
        .map(|d| d.as_secs_f64())
        .unwrap_or_default();
    let idle_for = state.last_activity.lock().await.elapsed().as_secs_f64();
    let ttl = IDLE_SHUTDOWN_TTL.as_secs_f64();
    let configured_extension_port = config::load_existing()
        .map(|config| config.extension_port)
        .unwrap_or(state.extension_port);
    let ws_binding = state.ws_binding.lock().await.clone();
    let matched = ws_binding.bound_port == Some(configured_extension_port);
    Json(json!({
        "ok": true,
        "running": true,
        "ready": ready,
        "ports": {
            "api": API_PORT,
            "extension": {
                "configured": configured_extension_port,
                "listening": ws_binding.bound_port,
                "bound": ws_binding.bound_port.is_some(),
                "matched": matched,
                "error": ws_binding.error
            }
        },
        "connection": {
            "extension_connected": extension_connected,
            "active_tabs": active_tabs_count,
            "profiles": profile_capabilities
        },
        "uptime": uptime,
        "idle_for": idle_for,
        "ttl": ttl,
        "ttl_remaining": (ttl - idle_for).max(0.0)
    }))
}

async fn tabs(State(state): State<AppState>, Query(query): Query<TabsQuery>) -> Json<Value> {
    touch(&state).await;
    extension::wait_connected(&state).await;
    match active_tabs_filtered(
        &state,
        false,
        query.browser.as_deref(),
        query.profile.as_deref(),
    )
    .await
    {
        Ok(tabs) => Json(
            json!({ "ok": true, "result": { "status": "success", "metadata": { "tabs_count": tabs.len(), "tabs": tabs } } }),
        ),
        Err(err) => Json(json!({ "ok": false, "error": err.to_string() })),
    }
}

async fn tabtree(State(state): State<AppState>, Query(query): Query<TabtreeQuery>) -> Json<Value> {
    touch(&state).await;
    extension::wait_connected(&state).await;
    let mut labels = HashMap::new();
    let items: Vec<SessionTreeItem> = {
        let driver = state.driver.lock().await;
        if query.tab.is_none() {
            for (key, ext) in &driver.extensions {
                if query.browser.as_ref().is_none_or(|b| b == &ext.browser_id)
                    && query.profile.as_ref().is_none_or(|p| {
                        p == &ext.profile_id || ext.profile_label.as_ref() == Some(p)
                    })
                {
                    labels.insert(key.clone(), ext.profile_label.clone());
                }
            }
        }
        driver
            .sessions
            .values()
            .filter(|s| s.is_active())
            .filter(|s| {
                query
                    .browser
                    .as_deref()
                    .map(|browser| s.browser_id == browser)
                    .unwrap_or(true)
            })
            .filter(|s| {
                query
                    .profile
                    .as_deref()
                    .map(|profile| {
                        s.profile_id == profile || s.profile_label.as_deref() == Some(profile)
                    })
                    .unwrap_or(true)
            })
            .filter(|s| {
                query
                    .tab
                    .as_deref()
                    .map(|tab| s.tab_id == tab || s.session_key == tab)
                    .unwrap_or(true)
            })
            .map(|s| SessionTreeItem {
                browser_id: s.browser_id.clone(),
                profile_id: s.profile_id.clone(),
                profile_label: s.profile_label.clone(),
                tab_id: s.tab_id.clone(),
                session_key: s.session_key.clone(),
                title: s.info.title.clone(),
                url: s.info.url.clone(),
            })
            .collect()
    };

    let mut browser_map: HashMap<String, HashMap<String, Vec<SessionTreeItem>>> = HashMap::new();
    for item in items {
        browser_map
            .entry(item.browser_id.clone())
            .or_default()
            .entry(item.profile_id.clone())
            .or_default()
            .push(item);
    }

    for (browser, profile) in labels.keys() {
        browser_map
            .entry(browser.clone())
            .or_default()
            .entry(profile.clone())
            .or_default();
    }
    let mut browsers: Vec<Value> = browser_map
        .into_iter()
        .map(|(browser_id, profiles)| {
            let mut profile_nodes: Vec<Value> = profiles
                .into_iter()
                .map(|(profile_id, mut sessions)| {
                    sessions.sort_by(|a, b| a.tab_id.cmp(&b.tab_id));
                    let profile_label = labels
                        .get(&(browser_id.clone(), profile_id.clone()))
                        .cloned()
                        .flatten()
                        .or_else(|| sessions.iter().find_map(|s| s.profile_label.clone()));
                    let tabs: Vec<Value> = sessions
                        .iter()
                        .map(|s| tabtree_tab_json(s, query.full))
                        .collect();
                    json!({
                        "profile_id": profile_id,
                        "profile_label": profile_label,
                        "tabs_count": tabs.len(),
                        "tabs": tabs,
                    })
                })
                .collect();
            profile_nodes.sort_by(|a, b| {
                a.get("profile_label")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .cmp(b.get("profile_label").and_then(Value::as_str).unwrap_or(""))
                    .then_with(|| {
                        a.get("profile_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .cmp(b.get("profile_id").and_then(Value::as_str).unwrap_or(""))
                    })
            });
            let tabs_count: usize = profile_nodes
                .iter()
                .map(|p| p.get("tabs_count").and_then(Value::as_u64).unwrap_or(0) as usize)
                .sum();
            json!({
                "browser_id": browser_id,
                "profiles_count": profile_nodes.len(),
                "tabs_count": tabs_count,
                "profiles": profile_nodes,
            })
        })
        .collect();
    browsers.sort_by(|a, b| {
        a.get("browser_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("browser_id").and_then(Value::as_str).unwrap_or(""))
    });
    let profiles_count: usize = browsers
        .iter()
        .map(|b| b.get("profiles_count").and_then(Value::as_u64).unwrap_or(0) as usize)
        .sum();
    let tabs_count: usize = browsers
        .iter()
        .map(|b| b.get("tabs_count").and_then(Value::as_u64).unwrap_or(0) as usize)
        .sum();
    Json(json!({
        "ok": true,
        "result": {
            "status": "success",
            "compact": !query.full,
            "filters": {
                "tab": query.tab,
                "browser": query.browser,
                "profile": query.profile,
            },
            "browsers_count": browsers.len(),
            "profiles_count": profiles_count,
            "tabs_count": tabs_count,
            "browsers": browsers,
        }
    }))
}

fn tabtree_tab_json(item: &SessionTreeItem, full: bool) -> Value {
    if full {
        json!({
            "tab_id": item.tab_id,
            "session_key": item.session_key,
            "title": item.title,
            "url": item.url,
        })
    } else {
        json!({
            "tab_id": item.tab_id,
            "title": item.title,
            "url": truncate_for_tree(&item.url, 120),
        })
    }
}

fn truncate_for_tree(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    format!("{}...", input.chars().take(max_chars).collect::<String>())
}

async fn lookup_tab(
    State(state): State<AppState>,
    AxumPath(tab_id): AxumPath<String>,
    Query(query): Query<LookupTabQuery>,
) -> Json<Value> {
    touch(&state).await;
    wait_for_sessions(&state, Duration::from_secs(5)).await;
    let driver = state.driver.lock().await;
    let matches: Vec<&Session> = driver
        .sessions
        .values()
        .filter(|s| s.is_active())
        .filter(|s| s.tab_id == tab_id || s.session_key == tab_id)
        .filter(|s| {
            query
                .browser
                .as_deref()
                .map(|browser| s.browser_id == browser)
                .unwrap_or(true)
        })
        .filter(|s| {
            query
                .profile
                .as_deref()
                .map(|profile| {
                    s.profile_id == profile || s.profile_label.as_deref() == Some(profile)
                })
                .unwrap_or(true)
        })
        .collect();
    if matches.is_empty() {
        return Json(json!({ "ok": false, "error": format!("tab {tab_id} 未连接") }));
    }
    if matches.len() > 1 {
        let sessions: Vec<Value> = matches.iter().map(|s| session_lookup_json(s)).collect();
        return Json(json!({
            "ok": false,
            "error": format!("tab {tab_id} 存在歧义，匹配到 {} 个会话，请补 --profile 或 --browser", sessions.len()),
            "matches": sessions,
        }));
    }
    Json(json!({ "ok": true, "result": session_lookup_json(matches[0]) }))
}

async fn lookup_browser(
    State(state): State<AppState>,
    AxumPath(browser_id): AxumPath<String>,
) -> Json<Value> {
    touch(&state).await;
    extension::wait_connected(&state).await;
    let driver = state.driver.lock().await;
    let sessions: Vec<&Session> = driver
        .sessions
        .values()
        .filter(|s| s.is_active() && s.browser_id == browser_id)
        .collect();
    let Some(first) = driver
        .extensions
        .values()
        .find(|e| e.browser_id == browser_id)
    else {
        return Json(json!({ "ok": false, "error": format!("browser {browser_id} 未连接") }));
    };
    Json(json!({
        "ok": true,
        "result": {
            "browser_id": browser_id,
            "profile_id": first.profile_id,
            "profile_label": first.profile_label,
            "tabs_count": sessions.len(),
            "tabs": sessions.iter().map(|s| session_lookup_json(s)).collect::<Vec<_>>(),
        }
    }))
}

async fn lookup_profile(
    State(state): State<AppState>,
    AxumPath(profile): AxumPath<String>,
) -> Json<Value> {
    touch(&state).await;
    extension::wait_connected(&state).await;
    let driver = state.driver.lock().await;
    let sessions: Vec<&Session> = driver
        .sessions
        .values()
        .filter(|s| {
            s.is_active()
                && (s.profile_id == profile || s.profile_label.as_deref() == Some(profile.as_str()))
        })
        .collect();
    let profiles: Vec<_> = driver
        .extensions
        .values()
        .filter(|e| e.profile_id == profile || e.profile_label.as_ref() == Some(&profile))
        .collect();
    if profiles.is_empty() {
        return Json(json!({ "ok": false, "error": format!("profile {profile} 未连接") }));
    }
    let profile_ids: HashSet<String> = profiles.iter().map(|s| s.profile_id.clone()).collect();
    if profile_ids.len() > 1 {
        let matches: Vec<Value> = sessions.iter().map(|s| session_lookup_json(s)).collect();
        return Json(json!({
            "ok": false,
            "error": format!("profile {profile:?} 存在歧义，匹配到多个 profile"),
            "matches": matches,
        }));
    }
    let first = profiles[0];
    let mut browser_ids: Vec<String> = profiles.iter().map(|s| s.browser_id.clone()).collect();
    browser_ids.sort();
    browser_ids.dedup();
    Json(json!({
        "ok": true,
        "result": {
            "profile_id": first.profile_id,
            "profile_label": first.profile_label,
            "browser_ids": browser_ids,
            "browser_count": browser_ids.len(),
            "tabs_count": sessions.len(),
            "tabs": sessions.iter().map(|s| session_lookup_json(s)).collect::<Vec<_>>(),
        }
    }))
}

fn session_lookup_json(session: &Session) -> Value {
    json!({
        "browser_id": session.browser_id,
        "profile_id": session.profile_id,
        "profile_label": session.profile_label,
        "tab_id": session.tab_id,
        "session_key": session.session_key,
        "title": session.info.title,
        "url": session.info.url,
    })
}

async fn set_profile_label(
    State(state): State<AppState>,
    Json(req): Json<ProfileLabelRequest>,
) -> Json<Value> {
    touch(&state).await;
    let result = update_profile_label(&state, req).await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn scan(State(state): State<AppState>, Json(req): Json<ScanRequest>) -> Json<Value> {
    touch(&state).await;
    let result = scan_page(
        &state,
        req.tabs_only,
        SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        req.text_only,
        req.timeout,
    )
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn exec(State(state): State<AppState>, Json(req): Json<ExecRequest>) -> Json<Value> {
    touch(&state).await;
    let script = if req.wait_js.is_some() && !is_extension_json(&req.script) {
        wrap_script_with_wait(
            &req.script,
            req.wait_js.as_deref().unwrap_or_default(),
            req.wait_timeout,
            req.wait_interval,
        )
    } else {
        req.script.clone()
    };
    let result = execute_page_js(
        &state,
        &script,
        SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        req.no_monitor,
        Duration::from_secs_f64(req.timeout.max(0.1)),
        0,
    )
    .await;
    Json(match result {
        Ok(value) => {
            json!({ "ok": true, "result": value, "combined_wait": req.wait_js.is_some() && !is_extension_json(&req.script) })
        }
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn open_tab(State(state): State<AppState>, Json(req): Json<OpenRequest>) -> Json<Value> {
    touch(&state).await;
    let target = match resolve_request_target(req.target.as_deref(), req.url.as_deref()) {
        Ok(target) => target,
        Err(err) => return Json(open_target_error_json(err)),
    };
    let resolved = match resolve_open_target(target, req.cwd.as_deref()) {
        Ok(resolved) => resolved,
        Err(err) => return Json(open_target_error_json(err)),
    };
    let selector = SessionSelector::new(req.switch_tab_id, req.browser, req.profile);

    if resolved.kind == TargetKind::LocalResource
        && (!req.readiness_timeout.is_finite() || req.readiness_timeout <= 0.0)
    {
        return Json(json!({
            "ok": false,
            "error": "File readiness timeout must be a finite number greater than zero",
            "error_code": "invalid_readiness_timeout",
            "details": { "readiness_timeout": req.readiness_timeout }
        }));
    }

    let target = match extension::select(&state, selector).await {
        Ok(target) => target,
        Err(err) => return Json(json!({"ok":false,"error":err.to_string()})),
    };
    if resolved.kind == TargetKind::LocalResource {
        let status = match target
            .send(&state, json!({"cmd":"status"}), PROBE_TIMEOUT)
            .await
        {
            Ok(value) => value,
            Err(err) => {
                return Json(json!({
                    "ok": false,
                    "error": format!("Could not query extension file capability: {err}"),
                    "error_code": "extension_upgrade_required",
                    "details": { "minimum_extension_version": "2.1" }
                }))
            }
        };
        let installed_version = status
            .get("extensionVersion")
            .and_then(Value::as_str)
            .unwrap_or("0");
        if !version_at_least(installed_version, "2.1") {
            return Json(json!({
                "ok": false,
                "error": format!("Agent Browser CLI Bridge {installed_version} does not support local files; version 2.1 or newer is required"),
                "error_code": "extension_upgrade_required",
                "details": {
                    "installed_extension_version": installed_version,
                    "minimum_extension_version": "2.1"
                }
            }));
        }
        if status.get("fileSchemeAccess").and_then(Value::as_bool) != Some(true) {
            return Json(json!({
                "ok": false,
                "error": "Agent Browser CLI Bridge is not allowed to access file URLs",
                "error_code": "file_scheme_access_denied",
                "details": {
                    "extension_id": status.get("extensionId").cloned().unwrap_or(Value::Null),
                    "instructions": [
                        "Open chrome://extensions",
                        "Select Agent Browser CLI Bridge",
                        "Enable Allow access to file URLs"
                    ]
                }
            }));
        }
    }

    let group_title = req.group_title.or(req.session);
    let payload = json!({
        "cmd": "openTab",
        "url": resolved.navigation_url.clone(),
        "active": req.active,
        "window": req.window,
        "allowFocus": req.allow_focus,
        "groupTitle": group_title,
    });
    let value = match target.send(&state, payload, PROBE_TIMEOUT).await {
        Ok(value) => value,
        Err(err) => return Json(json!({ "ok": false, "error": err.to_string() })),
    };
    let result = normalize_open_result(
        &state,
        json!({
            "js_return":value,
            "browser_id":target.extension.browser_id,
            "profile_id":target.extension.profile_id,
            "session_key":target.executor.as_ref().map(|(key,_)| key),
            "tab_id":target.executor.as_ref().map(|(_,tab)| tab),
        }),
    )
    .await;
    let opened_tab_id = result
        .get("opened_tab_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let expected_session_key = result
        .get("opened_session_key")
        .and_then(Value::as_str)
        .map(str::to_string);

    if resolved.kind == TargetKind::LocalResource {
        let ready = if let Some(key) = expected_session_key.as_deref() {
            wait_for_session_key(&state, key, req.readiness_timeout).await
        } else {
            false
        };
        if !ready {
            return Json(json!({
                "ok": false,
                "error": format!("File tab was created but did not become controllable within {} seconds", req.readiness_timeout),
                "error_code": "file_tab_readiness_timeout",
                "opened_tab_id": opened_tab_id,
                "opened_session_key": expected_session_key,
                "details": {
                    "timeout_seconds": req.readiness_timeout,
                    "tab_preserved": true,
                    "navigation_url": resolved.navigation_url
                }
            }));
        }
    }

    if req.active {
        let mut driver = state.driver.lock().await;
        if let Some(key) = expected_session_key.clone() {
            if driver.sessions.get(&key).is_some_and(Session::is_active) {
                driver.default_session_key = Some(key);
                driver.preferred_default_session_key = None;
            } else {
                driver.preferred_default_session_key = Some(key);
            }
        }
    }
    Json(json!({ "ok": true, "result": result }))
}

fn resolve_request_target<'a>(
    target: Option<&'a str>,
    url: Option<&'a str>,
) -> Result<&'a str, OpenTargetError> {
    match (target, url) {
        (Some(target), Some(url)) if target != url => Err(OpenTargetError {
            code: "ambiguous_open_target",
            message: "Open request contains conflicting target and url fields".to_string(),
            details: json!({ "target": target, "url": url }),
        }),
        (Some(target), _) => Ok(target),
        (_, Some(url)) => Ok(url),
        (None, None) => Err(OpenTargetError {
            code: "missing_open_target",
            message: "Open request requires target or url".to_string(),
            details: json!({}),
        }),
    }
}

fn open_target_error_json(err: OpenTargetError) -> Value {
    json!({
        "ok": false,
        "error": err.message,
        "error_code": err.code,
        "details": err.details,
    })
}

fn version_at_least(installed: &str, minimum: &str) -> bool {
    let parse = |value: &str| {
        value
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    let mut installed = parse(installed);
    let mut minimum = parse(minimum);
    let len = installed.len().max(minimum.len());
    installed.resize(len, 0);
    minimum.resize(len, 0);
    installed >= minimum
}

async fn wait_for_session_key(state: &AppState, session_key: &str, timeout: f64) -> bool {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.1));
    loop {
        {
            let driver = state.driver.lock().await;
            if driver
                .sessions
                .get(session_key)
                .is_some_and(Session::is_active)
            {
                return true;
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let remaining = deadline.saturating_duration_since(now);
        tokio::select! {
            _ = state.sessions_ready.notified() => {}
            _ = tokio::time::sleep(remaining.min(Duration::from_millis(100))) => {}
        }
    }
}

async fn normalize_open_result(state: &AppState, value: Value) -> Value {
    let opened = value.get("js_return").cloned().unwrap_or(Value::Null);
    let opened_tab_id = opened.get("id").and_then(|v| {
        v.as_i64()
            .map(|n| n.to_string())
            .or_else(|| v.as_str().map(str::to_string))
    });
    let executor_session_key = value
        .get("session_key")
        .and_then(Value::as_str)
        .map(str::to_string);
    let opened_session_key = if let Some(tab_id) = opened_tab_id.as_deref() {
        match executor_session_key.as_deref() {
            Some(executor_key) => derive_session_key(executor_key, tab_id),
            None => match (value["browser_id"].as_str(), value["profile_id"].as_str()) {
                (Some(browser), Some(profile)) => {
                    Some(crate::protocol::make_session_key(browser, profile, tab_id))
                }
                _ => find_unique_session_key_by_tab_id(state, tab_id).await,
            },
        }
    } else {
        None
    };
    json!({
        "status": "success",
        "opened_tab_id": opened_tab_id,
        "opened_session_key": opened_session_key,
        "window_id": opened.get("windowId").cloned().unwrap_or(Value::Null),
        "window": opened.get("window").and_then(Value::as_bool).unwrap_or(false),
        "url": opened.get("url").cloned().unwrap_or(Value::Null),
        "title": opened.get("title").cloned().unwrap_or(Value::Null),
        "active": opened.get("active").cloned().unwrap_or(Value::Null),
        "group": opened.get("group").cloned().unwrap_or(Value::Null),
        "metadata": {
            "executor": {
                "tab_id": value.get("tab_id").cloned().unwrap_or(Value::Null),
                "session_key": value.get("session_key").cloned().unwrap_or(Value::Null)
            },
            "raw": opened
        }
    })
}

async fn find_unique_session_key_by_tab_id(state: &AppState, tab_id: &str) -> Option<String> {
    let driver = state.driver.lock().await;
    let mut matches = driver
        .sessions
        .values()
        .filter(|session| session.is_active() && session.tab_id == tab_id)
        .map(|session| session.session_key.clone());
    let session_key = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(session_key)
}

fn derive_session_key(executor_session_key: &str, opened_tab_id: &str) -> Option<String> {
    let mut parts = executor_session_key.splitn(3, ':');
    let browser_id = parts.next()?;
    let profile_id = parts.next()?;
    let executor_tab_id = parts.next()?;
    if browser_id.is_empty() || profile_id.is_empty() || executor_tab_id.is_empty() {
        return None;
    }
    Some(crate::protocol::make_session_key(
        browser_id,
        profile_id,
        opened_tab_id,
    ))
}

async fn close(State(state): State<AppState>, Json(req): Json<CloseRequest>) -> Json<Value> {
    touch(&state).await;
    let selector = SessionSelector::new(Some(req.tab_id), req.browser, req.profile);
    let session_key = match select_tab(&state, selector).await {
        Ok(value) => value,
        Err(err) => return Json(json!({ "ok": false, "error": err.to_string() })),
    };
    let physical_tab_id = match session_tab_id(&state, &session_key).await {
        Ok(value) => value,
        Err(err) => return Json(json!({ "ok": false, "error": err.to_string() })),
    };
    let tab_id_number = match parse_tab_id(&physical_tab_id) {
        Ok(value) => value,
        Err(err) => return Json(json!({ "ok": false, "error": err.to_string() })),
    };
    let payload = json!({
        "cmd": "closeTab",
        "tabId": tab_id_number,
    })
    .to_string();
    let result = execute_page_js(
        &state,
        &payload,
        SessionSelector::new(Some(session_key.clone()), None, None),
        true,
        PROBE_TIMEOUT,
        0,
    )
    .await;
    // 只有确认标签页真的没了才删本地会话：扩展报错时标签页通常还开着，
    // 提前删掉会让后续命令一直报“会话未连接”，要等一次 tabs_update 才恢复。
    let still_tracked = state
        .driver
        .lock()
        .await
        .sessions
        .get(&session_key)
        .is_some_and(Session::is_active);
    if result.is_ok() || !still_tracked {
        let mut driver = state.driver.lock().await;
        driver.sessions.remove(&session_key);
        driver.snapshots.remove(&session_key);
        state.locators.lock().await.remove_session(&session_key);
        driver
            .active_exec_sessions
            .retain(|_, active_session_key| active_session_key != &session_key);
        if driver.default_session_key.as_deref() == Some(&session_key) {
            driver.default_session_key = driver
                .latest_session_key
                .clone()
                .filter(|id| id != &session_key);
        }
        if driver.latest_session_key.as_deref() == Some(&session_key) {
            driver.latest_session_key = None;
        }
    }
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn shutdown(State(state): State<AppState>) -> Json<Value> {
    touch(&state).await;
    let cleanup = cleanup_on_shutdown(&state).await;
    let _ = state.shutdown.send(());
    Json(json!({
        "ok": true,
        "status": "shutdown_requested",
        "cleanup": cleanup
    }))
}

async fn cleanup_on_shutdown(state: &AppState) -> Value {
    // idle 退出和优雅退出是两条路径，清理只做一次，避免重复给扩展发 debugClearAll。
    if state.cleanup_started.swap(true, Ordering::SeqCst) {
        return json!({ "already_cleaned": true });
    }
    let (snapshot_count, pending_count, active_exec_count, sessions) = {
        let mut driver = state.driver.lock().await;
        let snapshot_count = driver.snapshots.len();
        let pending_count = driver.pending.len();
        let active_exec_count = driver.active_exec_sessions.len();
        let sessions: Vec<(String, String, tokio::sync::mpsc::UnboundedSender<String>)> = driver
            .sessions
            .iter()
            .filter(|(_, session)| session.is_active())
            .map(|(key, session)| (key.clone(), session.tab_id.clone(), session.sender.clone()))
            .collect();
        driver.snapshots.clear();
        driver.pending.clear();
        driver.active_exec_sessions.clear();
        driver.acked.clear();
        (snapshot_count, pending_count, active_exec_count, sessions)
    };

    let mut plugin_results = Vec::new();
    for (session_key, tab_id, sender) in sessions {
        let Ok(physical_tab_id) = parse_tab_id(&tab_id) else {
            continue;
        };
        let exec_id = uuid::Uuid::new_v4().to_string();
        let payload = json!({
            "id": exec_id,
            "code": json!({ "cmd": "debugClearAll" }).to_string(),
            "tabId": physical_tab_id,
        })
        .to_string();
        let ok = sender.send(payload).is_ok();
        plugin_results.push(json!({ "session_key": session_key, "tab_id": tab_id, "sent": ok }));
    }

    json!({
        "daemon": {
            "snapshots": snapshot_count,
            "pending": pending_count,
            "active_exec_sessions": active_exec_count
        },
        "plugin": {
            "sent": plugin_results
        }
    })
}

fn normalize_profile_label(label: Option<String>) -> Result<Option<String>> {
    let Some(label) = label else {
        return Ok(None);
    };
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > 40 {
        return Err(anyhow!("profile label 长度不能超过 40 个字符"));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(anyhow!("profile label 只能包含英文、数字、-、_、."));
    }
    Ok(Some(trimmed.to_string()))
}

async fn update_profile_label(state: &AppState, req: ProfileLabelRequest) -> Result<Value> {
    let label = normalize_profile_label(req.label)?;
    let target = extension::select(
        state,
        SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
    )
    .await?;
    let ext = &target.extension;
    let (browser_id, profile_id) = (&ext.browser_id, &ext.profile_id);
    if let Some(label) = label.as_deref() {
        let driver = state.driver.lock().await;
        if let Some(duplicate) = driver
            .extensions
            .values()
            .find(|e| &e.profile_id != profile_id && e.profile_label.as_deref() == Some(label))
        {
            return Err(anyhow!(
                "profile label {label:?} 已被 profile {} 使用",
                duplicate.profile_id
            ));
        }
    }
    target
        .send(
            state,
            json!({"cmd":"setProfileLabel","label":label}),
            Duration::from_secs(10),
        )
        .await?;
    let mut driver = state.driver.lock().await;
    if let Some(current) = driver
        .extensions
        .values_mut()
        .find(|e| e.conn_id == ext.conn_id)
    {
        current.profile_label = label.clone();
    }
    for session in driver.sessions.values_mut() {
        if session.conn_id == ext.conn_id {
            session.profile_label = label.clone();
            session.info.profile_label = label.clone();
        }
    }
    Ok(json!({
        "status": "success",
        "profile_id": profile_id,
        "browser_id": browser_id,
        "profile_label": label,
    }))
}

async fn active_tabs(state: &AppState, wait_ready: bool) -> Vec<TabInfo> {
    active_tabs_filtered(state, wait_ready, None, None)
        .await
        .unwrap_or_default()
}

async fn active_tabs_filtered(
    state: &AppState,
    wait_ready: bool,
    browser: Option<&str>,
    profile: Option<&str>,
) -> Result<Vec<TabInfo>> {
    if wait_ready {
        wait_for_sessions(state, Duration::from_secs(5)).await;
    }
    let driver = state.driver.lock().await;
    if let Some(profile) = profile {
        let matched_profile_ids: HashSet<String> = driver
            .sessions
            .values()
            .filter(|s| s.is_active())
            .filter(|s| browser.map(|b| s.browser_id == b).unwrap_or(true))
            .filter(|s| s.profile_label.as_deref() == Some(profile))
            .map(|s| s.profile_id.clone())
            .collect();
        if matched_profile_ids.len() > 1 {
            let mut ids: Vec<String> = matched_profile_ids.into_iter().collect();
            ids.sort();
            return Err(anyhow!(
                "profile label {profile:?} 存在歧义，匹配到多个 profile: {}",
                ids.join(", ")
            ));
        }
    }
    Ok(driver
        .sessions
        .values()
        .filter(|s| s.is_active())
        .filter(|s| browser.map(|b| s.browser_id == b).unwrap_or(true))
        .filter(|s| {
            profile
                .map(|p| s.profile_id == p || s.profile_label.as_deref() == Some(p))
                .unwrap_or(true)
        })
        .map(|s| {
            let mut info = s.info.clone();
            if info.url.len() > 50 {
                info.url = format!("{}...", info.url.chars().take(50).collect::<String>());
            }
            info
        })
        .collect())
}

async fn extension_profile_capabilities(state: &AppState) -> Vec<Value> {
    let driver = state.driver.lock().await;
    let mut values: Vec<Value> = driver
        .extensions
        .values()
        .map(|session| {
            json!({
                "browser_id": session.browser_id,
                "profile_id": session.profile_id,
                "profile_label": session.profile_label,
                "extension_version": session.extension_version,
                "file_scheme_access": session.file_scheme_access,
            })
        })
        .collect();
    values.sort_by(|a, b| {
        a.get("profile_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("profile_id").and_then(Value::as_str).unwrap_or(""))
    });
    values
}

async fn has_extension_connection(state: &AppState) -> bool {
    !state.driver.lock().await.extensions.is_empty()
}

async fn wait_for_sessions(state: &AppState, timeout: Duration) -> bool {
    if has_active_sessions(state).await {
        return true;
    }
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return has_active_sessions(state).await;
        }
        let remaining = deadline.saturating_duration_since(now);
        tokio::select! {
            _ = state.sessions_ready.notified() => {
                if has_active_sessions(state).await {
                    return true;
                }
            }
            _ = tokio::time::sleep(remaining.min(Duration::from_millis(200))) => {
                if has_active_sessions(state).await {
                    return true;
                }
            }
        }
    }
}

/// 等指定标签页的会话出现。`open` 之后要等扩展下一次 tabs_update 才把新标签页推给 daemon，
/// 这里给显式 `--tab` 一个短暂等待，避免刚打开就操作时报“会话未连接”。
async fn wait_for_tab_session(state: &AppState, tab_id: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let found = {
            let driver = state.driver.lock().await;
            driver.sessions.values().any(|session| {
                session.is_active() && (session.tab_id == tab_id || session.session_key == tab_id)
            })
        };
        if found || Instant::now() >= deadline {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = state.sessions_ready.notified() => {}
            _ = tokio::time::sleep(remaining.min(Duration::from_millis(100))) => {}
        }
    }
}

async fn has_active_sessions(state: &AppState) -> bool {
    let driver = state.driver.lock().await;
    driver.sessions.values().any(|s| s.is_active())
}

async fn scan_page(
    state: &AppState,
    tabs_only: bool,
    selector: SessionSelector,
    text_only: bool,
    timeout: f64,
) -> Result<Value> {
    let explicit =
        selector.tab_id.is_some() || selector.browser.is_some() || selector.profile.is_some();
    let mut tabs = active_tabs(state, true).await;
    let single = selector.tab_id.is_some();
    if tabs.is_empty() {
        return Ok(
            json!({ "status": "error", "msg": "没有可用的浏览器标签页，查L3记忆分析原因。" }),
        );
    }
    // 读哪个标签页在这里定死：显式选择优先，否则沿用默认/最近会话并写回默认会话，
    // 保证 metadata.active_tab 和实际读取的页面是同一个。
    let session_key = if explicit {
        select_tab(state, selector).await?
    } else {
        let key = resolve_session_key(state, None).await?;
        state.driver.lock().await.default_session_key = Some(key.clone());
        key
    };
    // 指定标签时只返回该会话的元信息，避免把其他页面标题和 URL 发送给调用方。
    if single {
        tabs.retain(|t| t.session_key == session_key);
    }
    let mut result = json!({
        "status": "success",
        "metadata": {
            "tabs_count": tabs.len(),
            "tabs": tabs,
            "active_tab": session_key,
        }
    });
    if !tabs_only {
        let content = get_html(
            state,
            &session_key,
            true,
            35000,
            text_only,
            Duration::from_secs_f64(timeout.max(0.1)),
        )
        .await?;
        result["content"] = Value::String(content);
    }
    Ok(result)
}

async fn execute_page_js(
    state: &AppState,
    script: &str,
    selector: SessionSelector,
    no_monitor: bool,
    timeout: Duration,
    grace_ms: u64,
) -> Result<Value> {
    let executor_session_key = select_tab(state, selector).await?;
    let before = if no_monitor {
        None
    } else {
        get_html(
            state,
            &executor_session_key,
            false,
            9_999_999,
            false,
            timeout,
        )
        .await
        .ok()
    };
    let before_tabs: std::collections::HashSet<String> = active_tabs(state, true)
        .await
        .into_iter()
        .map(|t| t.session_key)
        .collect();
    let execution = execute_raw_js_with_session(
        state,
        script,
        timeout,
        Some(&executor_session_key),
        grace_ms,
    )
    .await?;
    let current_session_key = execution.session_key;
    let current_tab_id = execution.tab_id;
    let response = execution.result;
    let mut result = json!({
        "status": "success",
        "js_return": response.data.or(response.result).unwrap_or(Value::Null),
        "tab_id": current_tab_id,
        "session_key": current_session_key,
    });
    if let Some(tabs) = response.new_tabs {
        result["newTabs"] = tabs;
    } else {
        let after_tabs = active_tabs(state, false).await;
        let new_tabs: Vec<_> = after_tabs
            .into_iter()
            .filter(|t| !before_tabs.contains(&t.session_key))
            .map(|t| json!({ "id": t.id, "tab_id": t.tab_id, "session_key": t.session_key, "url": t.url }))
            .collect();
        if !new_tabs.is_empty() {
            result["newTabs"] = json!(new_tabs);
        }
    }
    if !no_monitor {
        if let Some(before_html) = before {
            if let Ok(current_html) = get_html(
                state,
                &executor_session_key,
                false,
                9_999_999,
                false,
                timeout,
            )
            .await
            {
                result["change"] = html::changed_elements(&before_html, &current_html);
            }
        }
    }
    Ok(result)
}

struct ExecWithSession {
    result: ExecResult,
    session_key: String,
    tab_id: String,
}

/// 解析执行脚本的目标会话：显式指定优先，否则用默认会话/最近会话/任意活跃会话。
async fn resolve_session_key(state: &AppState, requested: Option<&str>) -> Result<String> {
    wait_for_sessions(state, SESSION_WAIT_TIMEOUT).await;
    let driver = state.driver.lock().await;
    if let Some(requested) = requested {
        return driver
            .sessions
            .get(requested)
            .filter(|session| session.is_active())
            .map(|session| session.session_key.clone())
            .ok_or_else(|| anyhow!("会话ID {requested} 未连接"));
    }
    let active = |key: &Option<String>| {
        key.as_ref()
            .and_then(|key| driver.sessions.get(key))
            .filter(|session| session.is_active())
            .map(|session| session.session_key.clone())
    };
    active(&driver.default_session_key)
        .or_else(|| active(&driver.latest_session_key))
        .or_else(|| {
            driver
                .sessions
                .values()
                .find(|session| session.is_active())
                .map(|session| session.session_key.clone())
        })
        .ok_or_else(|| anyhow!("没有可用的浏览器标签页，查L3记忆分析原因。"))
}

async fn execute_raw_js_with_session(
    state: &AppState,
    code: &str,
    timeout: Duration,
    requested_session_key: Option<&str>,
    grace_ms: u64,
) -> Result<ExecWithSession> {
    let session_key = resolve_session_key(state, requested_session_key).await?;
    let (tab_id, sender, conn_id) = {
        let driver = state.driver.lock().await;
        let session = driver
            .sessions
            .get(&session_key)
            .filter(|session| session.is_active())
            .ok_or_else(|| anyhow!("会话ID {session_key} 未连接"))?;
        (
            session.tab_id.clone(),
            session.sender.clone(),
            session.conn_id,
        )
    };
    let exec_id = Uuid::new_v4().to_string();
    let physical_tab_id: i64 = tab_id
        .parse()
        .map_err(|_| anyhow!("标签页 ID 不是数字: {tab_id}"))?;
    // grace_ms 由调用方声明：只有可能新开标签页的操作才等扩展的收敛窗口，
    // 缺省 0 表示脚本一返回就回传结果。
    let payload = json!({
        "id": exec_id,
        "code": code,
        "tabId": physical_tab_id,
        "graceMs": grace_ms,
    })
    .to_string();
    let (tx, rx) = oneshot::channel();
    {
        let mut driver = state.driver.lock().await;
        driver.pending.insert(
            exec_id.clone(),
            crate::protocol::PendingExec {
                conn_id,
                delivered_at: None,
                tx,
            },
        );
        driver
            .active_exec_sessions
            .insert(exec_id.clone(), session_key.clone());
    }
    sender
        .send(payload)
        .map_err(|_| anyhow!("浏览器扩展连接已断开"))?;
    let bridge_started = Instant::now();
    let result = match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(value)) => value,
        Ok(Err(_)) => Err(anyhow!("执行结果通道已关闭")),
        Err(_) => {
            let mut driver = state.driver.lock().await;
            let acked = driver.acked.remove(&exec_id);
            driver.pending.remove(&exec_id);
            driver.active_exec_sessions.remove(&exec_id);
            if acked {
                Ok(ExecResult {
                    data: None,
                    result: Some(json!(format!(
                        "No response data in {}s (ACK received, script may still be running)",
                        timeout.as_secs()
                    ))),
                    closed: None,
                    new_tabs: None,
                })
            } else {
                Ok(ExecResult {
                    data: None,
                    result: Some(json!(format!(
                        "No response data in {}s (no ACK, script may not have been delivered)",
                        timeout.as_secs()
                    ))),
                    closed: None,
                    new_tabs: None,
                })
            }
        }
    };
    record_bridge_duration(bridge_started.elapsed());
    let result = result?;
    Ok(ExecWithSession {
        result,
        session_key,
        tab_id,
    })
}

async fn get_html(
    state: &AppState,
    session_key: &str,
    cutlist: bool,
    maxchars: usize,
    text_only: bool,
    timeout: Duration,
) -> Result<String> {
    let want_lists = cutlist && !text_only;
    let list_script = if want_lists {
        html::js_find_main_list()
    } else {
        ""
    };
    // findMainList 和 optHTML 合并成一次页面调用：少一次往返，也保证裁剪用的
    // 选择器和这份 HTML 来自同一时刻的 DOM。
    let page_script = format!(
        r#"{list_script}
{opt}
let __lists = [];
// 列表识别失败只放弃裁剪，不能让整次 scan 失败。
if ({want_lists}) {{ try {{ __lists = findMainList(document.body); }} catch (e) {{ __lists = []; }} }}
return {{ html: optHTML({text_only}), lists: __lists }};"#,
        list_script = list_script,
        opt = html::js_opt_html(),
        want_lists = want_lists,
        text_only = text_only,
    );
    let response =
        execute_raw_js_with_session(state, &page_script, timeout, Some(session_key), 0).await?;
    let value = response.result.data.unwrap_or(Value::Null);
    let raw_html = value
        .get("html")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if text_only {
        return Ok(clean_text(&raw_html));
    }
    let lists = want_lists.then(|| {
        value
            .get("lists")
            .cloned()
            .unwrap_or(Value::Array(Vec::new()))
    });
    let page = html::optimize_html_for_tokens(&raw_html, lists.as_ref());
    Ok(html::truncate_to_budget(page, maxchars))
}

fn clean_text(input: &str) -> String {
    input
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_extension_json(script: &str) -> bool {
    let trimmed = script.trim();
    trimmed.starts_with('{')
        && serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|v| v.get("cmd").cloned())
            .is_some()
}

fn wrap_script_with_wait(script: &str, wait_js: &str, timeout: f64, interval: f64) -> String {
    format!(
        r#"
const __agentBrowserMain = {script_json};
const __agentBrowserWait = {wait_json};
const __agentBrowserTimeoutMs = {timeout_ms};
const __agentBrowserIntervalMs = {interval_ms};
const AsyncFunction = Object.getPrototypeOf(async function(){{}}).constructor;
const __runUser = async (code) => {{
  const trimmed = String(code || '').trim();
  if (!trimmed) return undefined;
  if (/^return\b/.test(trimmed)) return await (new AsyncFunction(trimmed))();
  try {{
    const value = eval(trimmed);
    return value instanceof Promise ? await value : value;
  }} catch (e) {{
    if (e instanceof SyntaxError && (/return/i.test(e.message) || /await/i.test(e.message))) {{
      return await (new AsyncFunction(trimmed))();
    }}
    throw e;
  }}
}};
const __mainResult = await __runUser(__agentBrowserMain);
let __matched = false;
let __waitValue = undefined;
let __waitError = null;
const __deadline = Date.now() + __agentBrowserTimeoutMs;
while (true) {{
  try {{
    __waitValue = await __runUser(__agentBrowserWait);
    __waitError = null;
    if (__waitValue) {{ __matched = true; break; }}
  }} catch (e) {{
    __waitError = e.message || String(e);
  }}
  if (Date.now() >= __deadline) break;
  await new Promise(resolve => setTimeout(resolve, __agentBrowserIntervalMs));
}}
return {{ result: __mainResult, wait: {{ ok: __matched, matched: __matched, value: __waitValue, error: __waitError }} }};
"#,
        script_json = serde_json::to_string(script).unwrap_or_else(|_| "\"\"".to_string()),
        wait_json = serde_json::to_string(wait_js).unwrap_or_else(|_| "\"\"".to_string()),
        timeout_ms = (timeout.max(0.0) * 1000.0) as u64,
        interval_ms = ((interval.max(0.02)) * 1000.0) as u64,
    )
}

async fn touch(state: &AppState) {
    *state.last_activity.lock().await = Instant::now();
}

#[allow(dead_code)]
async fn not_found() -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": "not found" })),
    )
}

#[derive(Debug, Clone, Serialize)]
struct CdpCallResult {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OperationKind {
    Click,
    Fill,
    MouseClick,
}

#[derive(Debug, Clone)]
struct OperationOptions {
    monitor: bool,
    wait_js: Option<String>,
    wait_timeout: f64,
    wait_interval: f64,
    timeout: f64,
}

#[derive(Debug, Deserialize)]
struct AxNode {
    #[serde(rename = "nodeId")]
    node_id: String,
    #[serde(rename = "childIds", default)]
    child_ids: Vec<String>,
    #[serde(rename = "backendDOMNodeId")]
    backend_dom_node_id: Option<i64>,
    role: Option<AxValue>,
    name: Option<AxValue>,
    value: Option<AxValue>,
    description: Option<AxValue>,
}

#[derive(Debug, Deserialize)]
struct AxValue {
    value: Option<Value>,
    #[serde(rename = "type")]
    value_type: Option<String>,
}

async fn snapshot(State(state): State<AppState>, Json(req): Json<SnapshotRequest>) -> Json<Value> {
    touch(&state).await;
    Json(match snapshot_page(&state, req).await {
        Ok(value) => {
            let mut response = json!({"ok":true});
            response["result"] = value;
            response
        }
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

// 只有点击已返回成功、后续校验失败时才声明已执行。未知状态不推断可重试。
fn action_failure(err: anyhow::Error) -> Value {
    let mut result = json!({"ok":false,"error":err.to_string()});
    if let Some(miss) = err.downcast_ref::<locator::Miss>() {
        result["matched"] = json!(miss.0);
        result["error_code"] = json!(if miss.0 == 0 {
            "LOCATOR_NOT_FOUND"
        } else {
            "LOCATOR_AMBIGUOUS"
        });
        result["step_execution"] = json!("not_executed");
        result["next_action"] = json!("refine_locator");
    }
    if err.is::<actions::ClickVerificationError>() {
        result["error_code"] = json!("CLICK_VERIFICATION_FAILED");
        result["executed"] = json!(true);
        result["retryable"] = json!(false);
    }
    result
}
async fn click(State(state): State<AppState>, Json(req): Json<TargetActionRequest>) -> Json<Value> {
    touch(&state).await;
    let options = OperationOptions {
        monitor: req.monitor,
        wait_js: req.wait_js,
        wait_timeout: req.wait_timeout,
        wait_interval: req.wait_interval,
        timeout: req.timeout,
    };
    Json(
        match run_target_operation(
            &state,
            OperationKind::Click,
            req.locator.clone(),
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
            &req.target,
            Some(json!({"wait_response":req.wait_response,"match_request":req.match_request,"expect_text":req.expect_text,"expect_json":req.expect_json,"wait_url":req.wait_url,"wait_change":req.wait_change,"wait_new_tab":req.wait_new_tab,"deep":req.locator.filters.deep})),
            options,
        )
        .await
        {
            Ok(value) => json!({ "ok": true, "result": value }),
            Err(err) => action_failure(err),
        },
    )
}

async fn fill(State(state): State<AppState>, Json(req): Json<FillRequest>) -> Json<Value> {
    touch(&state).await;
    if req.clear && req.has_value {
        return Json(json!({ "ok": false, "error": "fill: --clear 不能和 value 同时使用" }));
    }
    if req.clear && req.append {
        return Json(json!({ "ok": false, "error": "fill: --clear 不能和 --append 同时使用" }));
    }
    if !req.clear && !req.has_value {
        return Json(
            json!({ "ok": false, "error": "fill: value is required unless --clear is used" }),
        );
    }
    let value = if req.clear { String::new() } else { req.value };
    let options = OperationOptions {
        monitor: req.monitor,
        wait_js: req.wait_js,
        wait_timeout: req.wait_timeout,
        wait_interval: req.wait_interval,
        timeout: req.timeout,
    };
    let payload = json!({ "value": value, "append": req.append, "clear": req.clear });
    Json(
        match run_target_operation(
            &state,
            OperationKind::Fill,
            req.locator,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
            &req.target,
            Some(payload),
            options,
        )
        .await
        {
            Ok(value) => json!({ "ok": true, "result": value }),
            Err(err) => json!({ "ok": false, "error": err.to_string() }),
        },
    )
}

async fn mouse_click(
    State(state): State<AppState>,
    Json(req): Json<TargetActionRequest>,
) -> Json<Value> {
    touch(&state).await;
    let options = OperationOptions {
        monitor: req.monitor,
        wait_js: req.wait_js,
        wait_timeout: req.wait_timeout,
        wait_interval: req.wait_interval,
        timeout: req.timeout,
    };
    Json(
        match run_target_operation(
            &state,
            OperationKind::MouseClick,
            locator::Options::default(),
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
            &req.target,
            None,
            options,
        )
        .await
        {
            Ok(value) => json!({ "ok": true, "result": value }),
            Err(err) => json!({ "ok": false, "error": err.to_string() }),
        },
    )
}

async fn send_keys(State(state): State<AppState>, Json(req): Json<SendKeysRequest>) -> Json<Value> {
    touch(&state).await;
    let options = OperationOptions {
        monitor: req.monitor,
        wait_js: req.wait_js,
        wait_timeout: req.wait_timeout,
        wait_interval: req.wait_interval,
        timeout: req.timeout,
    };
    let payload = json!({ "keys": req.keys, "target": req.target });
    Json(
        match run_send_keys_operation(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
            payload,
            options,
        )
        .await
        {
            Ok(value) => json!({ "ok": true, "result": value }),
            Err(err) => json!({ "ok": false, "error": err.to_string() }),
        },
    )
}

pub(crate) mod delta;
mod frames;

async fn evaluate_value(
    state: &AppState,
    key: &str,
    expression: &str,
    timeout: Duration,
) -> Result<Value> {
    evaluate_with_gesture(state, key, expression, timeout, false).await
}

async fn evaluate_with_gesture(
    state: &AppState,
    key: &str,
    expression: &str,
    timeout: Duration,
    user_gesture: bool,
) -> Result<Value> {
    let reply = cdp_call(
        state,
        key,
        "Runtime.evaluate",
        json!({
            "expression": expression, "returnByValue": true, "awaitPromise": true,
            "userGesture":user_gesture,
            "timeout": timeout.as_secs_f64() * 1000.0
        }),
        timeout,
    )
    .await?;
    if !reply.ok {
        return Err(anyhow!(
            "{}",
            reply
                .error
                .unwrap_or_else(|| "Runtime.evaluate failed".into())
        ));
    }
    evaluation_value(reply.data.ok_or_else(|| anyhow!("CDP 缺少返回值"))?)
}

fn evaluation_value(mut data: Value) -> Result<Value> {
    check_evaluation(&data)?;
    // 后台页超时等情况下扩展可能返回非对象，不能用可变索引触发 panic。
    let result = data
        .get_mut("result")
        .ok_or_else(|| anyhow!("Runtime.evaluate 返回格式异常，执行状态未知，请先核实页面"))?;
    if result["type"] == "undefined" {
        return Ok(Value::Null);
    }
    result
        .get_mut("value")
        .map(Value::take)
        .ok_or_else(|| anyhow!("请返回可 JSON 序列化的值"))
}

fn check_evaluation(data: &Value) -> Result<()> {
    if let Some(err) = data.get("exceptionDetails") {
        return Err(anyhow!(
            "{}",
            err.pointer("/exception/description")
                .or_else(|| err.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("页面脚本执行失败")
        ));
    }
    Ok(())
}

// 独立路由避免旧 daemon 忽略参数，误用普通 exec 重放有副作用的脚本。
async fn eval_page(State(state): State<AppState>, Json(req): Json<ExecRequest>) -> Json<Value> {
    touch(&state).await;
    let result: Result<Value> = async {
        let key = select_tab(&state, SessionSelector::new(req.switch_tab_id, req.browser, req.profile)).await?;
        let timeout = Duration::from_secs_f64(req.timeout.max(0.1));
        let expression = format!("(async () => {{\n{}\n}})()", req.script);
        let value = evaluate_value(&state, &key, &expression, timeout).await?;
        Ok(json!({"status":"success","js_return":value,"tab_id":session_tab_id(&state,&key).await?,"session_key":key}))
    }.await;
    Json(match result {
        Ok(value) => json!({"ok":true,"result":value}),
        Err(error) => json!({"ok":false,"error":error.to_string()}),
    })
}

#[derive(Deserialize)]
struct ControlPage {
    url: String,
    #[serde(default)]
    document: Value,
    #[serde(default)]
    version: Option<String>,
    total: usize,
    rows: Vec<Value>,
}

fn deep_control_items(data: &Value) -> Result<&Vec<Value>> {
    check_evaluation(data)?;
    data.pointer("/result/deepSerializedValue/value")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("浏览器未返回深度序列化节点，请使用普通 snapshot"))
}

fn decode_control_item(
    data: &Value,
    offset: usize,
) -> Result<(ControlPage, HashMap<String, ElementRef>)> {
    let items = deep_control_items(data)?;
    let mut page: ControlPage = serde_json::from_str(
        items
            .first()
            .and_then(|v| v["value"].as_str())
            .ok_or_else(|| anyhow!("缺少控件信息"))?,
    )?;
    if items.len() != page.rows.len() + 1 || page.rows.len() > page.total.saturating_sub(offset) {
        return Err(anyhow!("控件数量与节点不一致"));
    }
    let mut refs = HashMap::new();
    for (i, row) in page.rows.iter_mut().enumerate() {
        let backend_dom_node_id = items[i + 1]
            .pointer("/value/backendNodeId")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .ok_or_else(|| anyhow!("无法定位控件，请重新 snapshot"))?;
        let guard = row
            .as_object_mut()
            .and_then(|object| object.remove("_guard"))
            .filter(Value::is_object);
        let index = offset + i;
        let ref_id = format!("@e{}", index + 1);
        row["ref"] = json!(ref_id);
        refs.insert(
            ref_id.clone(),
            ElementRef {
                ref_id,
                backend_dom_node_id,
                index,
                role: row["role"].as_str().unwrap_or_default().into(),
                name: row["name"].as_str().unwrap_or_default().into(),
                value: None,
                description: None,
                dom: guard.map(|guard| ElementDomInfo {
                    guard: Some(guard),
                    ..Default::default()
                }),
            },
        );
    }
    Ok((page, refs))
}

// 扩展既可能直接返回结果数组，也可能用 results 字段包装。
fn decode_controls(
    data: &Value,
    offset: usize,
) -> Result<(ControlPage, HashMap<String, ElementRef>)> {
    let data = &data.get("results").unwrap_or(data)[0];
    decode_control_item(data, offset)
}

const CONTROLS_INCREMENTAL_SCRIPT: &str = include_str!("../assets/controls_incremental.js");
const CONTROLS_SCRIPT: &str = include_str!("../assets/controls.js");

enum IncrementalControls {
    Hit {
        url: String,
        document: Value,
        version: String,
        total: usize,
        returned: usize,
    },
    Full(ControlPage, HashMap<String, ElementRef>),
}

fn controls_incremental_enabled() -> bool {
    match std::env::var("AGENT_BROWSER_CLI_CONTROLS_INCREMENTAL") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

fn control_scope(req: &SnapshotRequest) -> &'static str {
    match (req.find, req.viewport) {
        (true, true) => "find-viewport",
        (true, false) => "find",
        (false, true) => "viewport",
        (false, false) => "controls",
    }
}

async fn try_incremental_controls(
    state: &AppState,
    key: &str,
    req: &SnapshotRequest,
    limit: usize,
    timeout: Duration,
) -> Option<IncrementalControls> {
    let options = json!({
        "viewport": req.viewport,
        "offset": req.offset,
        "limit": limit,
        "incremental": true
    });
    // 隔离世界不会污染页面主世界，也不会被页面脚本覆盖内置原型。
    let expression = format!(
        "({})(({}), {})",
        CONTROLS_INCREMENTAL_SCRIPT, CONTROLS_SCRIPT, options
    );
    let group = Uuid::new_v4().to_string();
    let batch = batch_cdp_call(
        state,
        key,
        vec![
            json!({"cmd":"cdp","method":"Page.getFrameTree","params":{}}),
            json!({"cmd":"cdp","method":"Page.createIsolatedWorld","params":{
                "frameId":"$0.frameTree.frame.id",
                "worldName":"agent-browser-cli-controls-incremental"
            }}),
            json!({"cmd":"cdp","method":"Runtime.evaluate","controlRefs":true,"params":{
                "contextId":"$1.executionContextId",
                "expression":expression,
                "objectGroup":group,
                "serializationOptions":{"serialization":"deep","additionalParameters":{"maxNodeDepth":0}}
            }}),
            json!({"cmd":"cdp","method":"Runtime.releaseObjectGroup","params":{"objectGroup":group}}),
        ],
        timeout,
    )
    .await
    .ok()?;
    let results = batch.get("results").unwrap_or(&batch).as_array()?;
    let eval_item = results.get(2)?;
    let items = deep_control_items(eval_item).ok()?;
    let header_text = items.first()?.get("value")?.as_str()?;
    let header: Value = serde_json::from_str(header_text).ok()?;
    if header.get("cached").and_then(Value::as_bool) == Some(true) {
        if items.len() != 1 {
            return None;
        }
        let url = header.get("url")?.as_str()?.to_owned();
        let document = header.get("document").cloned().unwrap_or(Value::Null);
        let total = usize::try_from(header.get("total")?.as_u64()?).ok()?;
        let returned = usize::try_from(header.get("returned")?.as_u64()?).ok()?;
        if returned != total.saturating_sub(req.offset).min(limit) {
            return None;
        }
        if header
            .get("rows")
            .and_then(Value::as_array)
            .is_some_and(|rows| !rows.is_empty())
        {
            return None;
        }
        return Some(IncrementalControls::Hit {
            version: header["version"].as_str()?.to_owned(),
            url,
            document,
            total,
            returned,
        });
    }
    match decode_control_item(eval_item, req.offset) {
        Ok((page, refs)) => Some(IncrementalControls::Full(page, refs)),
        Err(_) => None,
    }
}

async fn controls_snapshot(
    state: &AppState,
    key: &str,
    tab: &TabInfo,
    mut req: SnapshotRequest,
    limit: usize,
    timeout: Duration,
) -> Result<Value> {
    locator::prepare_snapshot(state, key, &mut req, timeout).await?;
    let incremental = req.diff
        // 视口通常只有几个控件，实测直接采集比建立隔离世界及逐项检查更快。
        && !req.viewport
        && !req.find
        && req.query.is_none()
        && !req.filters.active()
        && req.max_chars.is_none()
        && controls_incremental_enabled();
    let mut collected = None;
    if incremental {
        match try_incremental_controls(state, key, &req, limit, timeout).await {
            Some(IncrementalControls::Hit {
                url,
                document,
                version,
                total,
                returned,
            }) => {
                let next = req.offset + returned;
                let has_more = next < total;
                let scope = control_scope(&req);
                let mut result = json!({
                    "status": "success",
                    "title": tab.title,
                    "url": tab.url,
                    "tab_id": tab.tab_id,
                    "session_key": key,
                    "scope": scope,
                    "_control_version": version,
                    "pagination": {
                        "total_operable": total,
                        "offset": req.offset,
                        "limit": limit,
                        "returned": returned,
                        "has_more": has_more,
                        "next_offset": has_more.then_some(next)
                    }
                });
                result["tree"] = Value::Array(Vec::new());
                if let Some(done) =
                    delta::commit_unchanged(state, key, url, &req, document, result).await
                {
                    return Ok(done);
                }
                // 基线或范围不匹配时回退完整采集，避免复用错误基线。
            }
            Some(IncrementalControls::Full(page, refs)) => {
                collected = Some((page, refs));
            }
            None => {}
        }
    }
    let (page, mut refs) = if let Some(found) = collected {
        found
    } else {
        let options = json!({"viewport":req.viewport, "offset":req.offset, "limit":limit});
        let expression = locator::snapshot_expression(&req, options)?;
        // 深度序列化会分配远程对象。每次独立分组，在同一批指令里释放，避免跨请求误释放。
        let group = Uuid::new_v4().to_string();
        let batch = batch_cdp_call(state, key, vec![
            json!({"cmd":"cdp","method":"Runtime.evaluate","controlRefs":true,"params":{
                "expression":expression,"objectGroup":group,
                "serializationOptions":{"serialization":"deep","additionalParameters":{"maxNodeDepth":0}}
            }}),
            json!({"cmd":"cdp","method":"Runtime.releaseObjectGroup","params":{"objectGroup":group}})
        ], timeout).await?;
        decode_controls(&batch, req.offset)?
    };
    if req.filters.strict && page.total != 1 {
        return Err(anyhow!(
            "strict locator matched {} elements, expected 1",
            page.total
        ));
    }
    let returned = refs.len();
    let next = req.offset + returned;
    let scope = control_scope(&req);
    let mut result = json!({"status":"success","title":tab.title,"url":tab.url,"tab_id":tab.tab_id,"session_key":key,
        "scope":scope,
        "pagination":{"total_operable":page.total,"offset":req.offset,"limit":limit,"returned":returned,
            "has_more":next<page.total,"next_offset":(next<page.total).then_some(next)}});
    result["tree"] = Value::Array(page.rows);
    // batch 同样限制 JSON 的长度。紧凑文本的长度由 CLI 渲染后判断。
    if let Some(max) = req.max_chars.filter(|_| !req.compact) {
        let count = locator::fit_page(&mut result, max, locator::json_size)?;
        refs.retain(|_, entry| entry.index < req.offset + count);
    }
    let page_url = page.url.clone();
    if let Some(version) = page.version {
        result["_control_version"] = json!(version);
    }
    let mut result = delta::commit(state, key, page.url, refs, &req, page.document, result).await;
    if let Some(name) = req.save_locator.as_deref() {
        locator::save_named(
            state,
            key,
            name,
            locator::rule_from_snapshot(&req),
            &page_url,
        )
        .await?;
        result["saved_locator"] = json!(name);
        result["locator_target"] = json!(format!("locator={name}"));
    }
    Ok(result)
}
async fn snapshot_page(state: &AppState, req: SnapshotRequest) -> Result<Value> {
    let limit = req.limit.clamp(1, 1000);
    let tab_id = select_tab(
        state,
        SessionSelector::new(
            req.switch_tab_id.clone(),
            req.browser.clone(),
            req.profile.clone(),
        ),
    )
    .await?;
    let timeout = Duration::from_secs_f64(req.timeout.max(0.1));
    let tabs = active_tabs(state, true).await;
    let tab = tabs
        .iter()
        .find(|tab| tab.session_key == tab_id)
        .cloned()
        .ok_or_else(|| anyhow!("snapshot: tab {tab_id} is not active"))?;
    if req.controls
        || req.viewport
        || req.find
        || req.query.is_some()
        || req.filters.active()
        || req.max_chars.is_some()
    {
        if req.diff && req.max_chars.is_some() {
            return Err(anyhow!("--diff cannot be combined with --max-chars"));
        }
        if req.details || req.max_chars == Some(0) {
            return Err(anyhow!(
                "controls require positive --max-chars and do not support --details"
            ));
        }
        return controls_snapshot(state, &tab_id, &tab, req, limit, timeout).await;
    }
    let (nodes, cache_hit) = ax::fetch(
        state,
        &tab_id,
        timeout,
        req.fresh || req.details,
        req.ax_cache_ms,
        req.depth,
    )
    .await?;
    let document = json!(nodes.first().and_then(|node| node.backend_dom_node_id));
    let mut builder = SnapshotBuilder::new(req.offset, limit, req.details);
    let tree = builder.build(nodes.as_slice());
    let mut all_refs = builder.refs;
    // 普通快照只依赖 backendNodeId。仅 --details 需要逐个解析节点和读取属性。
    let tree = if req.details {
        let visible: Vec<_> = all_refs
            .values()
            .filter(|entry| {
                entry.index >= req.offset && entry.index < req.offset.saturating_add(limit)
            })
            .cloned()
            .collect();
        for (id, detail) in collect_dom_details(state, &tab_id, &visible, true, timeout).await {
            if let Some(entry) = all_refs.get_mut(&id) {
                entry.dom = Some(detail);
            }
        }
        attach_details_to_tree(tree, &all_refs)
    } else {
        tree
    };
    let total = all_refs.len();
    let returned = total.saturating_sub(req.offset).min(limit);
    // `active_tabs` 返回的是面向 CLI 展示的 TabInfo，其中长 URL 会被截断。
    // snapshot 缓存必须保存完整 URL，否则后续 `@e` 操作会把截断 URL
    // 和页面真实 `location.href` 比较，误判为 `ref expired`。
    // 读不到真实 URL 时宁可留空（校验会跳过），也不能把截断值写进缓存。
    let snapshot_url = current_location(state, &tab_id, timeout)
        .await
        .unwrap_or_default();
    let has_more = req.offset + returned < total;
    Ok(delta::commit(
        state,
        &tab_id,
        snapshot_url,
        all_refs,
        &req,
        document,
        json!({
            "status": "success",
            "url": tab.url,
            "title": tab.title,
            "tab_id": tab.tab_id,
            "session_key": tab_id,
            "cache_hit": cache_hit,
            "tree": tree,
            "pagination": {
                "total_operable": total,
                "offset": req.offset,
                "limit": limit,
                "returned": returned,
                "has_more": has_more,
                "next_offset": if has_more { Some(req.offset + limit) } else { None::<usize> }
            }
        }),
    )
    .await)
}

mod ax;

struct SnapshotBuilder {
    offset: usize,
    limit: usize,
    operable_seen: usize,
    refs: HashMap<String, ElementRef>,
}

impl SnapshotBuilder {
    fn new(offset: usize, limit: usize, _details: bool) -> Self {
        Self {
            offset,
            limit,
            operable_seen: 0,
            refs: HashMap::new(),
        }
    }

    fn build(&mut self, nodes: impl AsRef<[AxNode]>) -> Vec<Value> {
        let nodes = nodes.as_ref();
        let mut by_id = HashMap::with_capacity(nodes.len());
        let mut child_ids = std::collections::HashSet::with_capacity(nodes.len());
        for node in nodes {
            by_id.insert(node.node_id.as_str(), node);
            child_ids.extend(node.child_ids.iter().map(String::as_str));
        }
        let mut roots: Vec<_> = nodes
            .iter()
            .map(|node| node.node_id.as_str())
            .filter(|id| !child_ids.contains(id))
            .collect();
        if roots.is_empty() {
            if let Some(first) = nodes.first() {
                roots.push(&first.node_id);
            }
        }
        roots
            .into_iter()
            .filter_map(|id| self.format_node(id, &by_id))
            .flat_map(|value| match value {
                Value::Array(items) => items,
                other => vec![other],
            })
            .collect()
    }

    fn format_node(&mut self, id: &str, nodes: &HashMap<&str, &AxNode>) -> Option<Value> {
        let node = nodes.get(id)?;
        let mut children = Vec::new();
        for child_id in &node.child_ids {
            if let Some(child) = self.format_node(child_id, nodes) {
                match child {
                    Value::Array(items) => children.extend(items),
                    other => children.push(other),
                }
            }
        }
        let role_str = ax_string(&node.role).unwrap_or_default();
        if matches!(role_str.as_str(), "" | "none" | "generic") {
            return match children.len() {
                0 => None,
                1 => children.pop(),
                _ => Some(Value::Array(children)),
            };
        }
        let operable_id = node
            .backend_dom_node_id
            .filter(|_| is_operable_role(&role_str));
        let visible = operable_id.is_some()
            && self.operable_seen >= self.offset
            && self.operable_seen - self.offset < self.limit;
        let render = visible || !children.is_empty() || role_is_context(&role_str);
        if !render && operable_id.is_none() {
            return None;
        }
        let display = |text: String| truncate_text(&text, 160);
        let name = non_empty(ax_string(&node.name)).map(display);
        let value = non_empty(ax_string(&node.value)).map(display);
        let description = ax_string(&node.description);
        // Off-page controls still participate in postorder numbering and the
        // cache, but need no JSON object unless they contain visible children.
        let mut obj = serde_json::Map::new();
        if let Some(backend_dom_node_id) = operable_id {
            self.operable_seen += 1;
            let index = self.operable_seen - 1;
            let ref_id = format!("@e{}", self.operable_seen);
            self.refs.insert(
                ref_id.clone(),
                ElementRef {
                    ref_id: ref_id.clone(),
                    backend_dom_node_id,
                    index,
                    role: role_str.clone(),
                    name: name.clone().unwrap_or_default(),
                    value: value.clone(),
                    description: description.clone(),
                    dom: None,
                },
            );
            if visible {
                obj.insert("ref".to_string(), Value::String(ref_id));
            }
        }
        if !render {
            return None;
        }
        obj.insert("role".to_string(), Value::String(role_str));
        if let Some(name) = name {
            obj.insert("name".to_string(), Value::String(name));
        }
        if let Some(value) = value {
            obj.insert("value".to_string(), Value::String(value));
        }
        if let Some(description) = non_empty(description) {
            obj.insert(
                "description".to_string(),
                Value::String(display(description)),
            );
        }
        if !children.is_empty() {
            obj.insert("children".to_string(), Value::Array(children));
        }
        Some(Value::Object(obj))
    }
}

fn attach_details_to_tree(mut tree: Vec<Value>, refs: &HashMap<String, ElementRef>) -> Vec<Value> {
    for item in &mut tree {
        attach_details_to_node(item, refs);
    }
    tree
}

fn attach_details_to_node(node: &mut Value, refs: &HashMap<String, ElementRef>) {
    let Some(obj) = node.as_object_mut() else {
        return;
    };
    if let Some(ref_id) = obj.get("ref").and_then(Value::as_str) {
        if let Some(entry) = refs.get(ref_id).and_then(|entry| entry.dom.as_ref()) {
            if let Ok(Value::Object(map)) = serde_json::to_value(entry) {
                for (key, value) in map {
                    if !value.is_null() {
                        obj.insert(key, value);
                    }
                }
            }
        }
    }
    if let Some(children) = obj.get_mut("children").and_then(Value::as_array_mut) {
        for child in children {
            attach_details_to_node(child, refs);
        }
    }
}

const ELEMENT_DOM_INFO_FN: &str = r#"function() {
      const el = this;
      const rect = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
      const style = el.ownerDocument.defaultView.getComputedStyle(el);
      const visible = !!rect && rect.width > 0 && rect.height > 0 && style.visibility !== 'hidden' && style.display !== 'none';
      function cssPath(node) {
        if (!node || node.nodeType !== 1) return '';
        if (node.id) return '#' + CSS.escape(node.id);
        const parts = [];
        let cur = node;
        while (cur && cur.nodeType === 1 && parts.length < 5) {
          let part = cur.localName;
          if (cur.classList && cur.classList.length) part += '.' + [...cur.classList].slice(0, 2).map(c => CSS.escape(c)).join('.');
          const parent = cur.parentElement;
          if (parent) {
            const same = [...parent.children].filter(c => c.localName === cur.localName);
            if (same.length > 1) part += `:nth-of-type(${same.indexOf(cur) + 1})`;
          }
          parts.unshift(part);
          cur = parent;
        }
        return parts.join(' > ');
      }
      const text = (el.innerText || el.textContent || '').trim().slice(0, 160);
      return {
        tag: el.tagName || '', text,
        placeholder: el.getAttribute && el.getAttribute('placeholder') || undefined,
        type: el.getAttribute && (el.getAttribute('type') || undefined),
        href: el.href ? String(el.href).slice(0, 300) : undefined,
        disabled: !!el.disabled,
        readonly: !!el.readOnly,
        checked: typeof el.checked === 'boolean' ? el.checked : undefined,
        selected: typeof el.selected === 'boolean' ? el.selected : undefined,
        rect: rect ? { x: rect.x, y: rect.y, width: rect.width, height: rect.height } : undefined,
        selector: cssPath(el), visible
      };
    }"#;

fn missing_dom_info(error: Option<String>) -> ElementDomInfo {
    ElementDomInfo {
        tag: None,
        text: None,
        placeholder: None,
        input_type: None,
        href: None,
        disabled: None,
        readonly: None,
        checked: None,
        selected: None,
        rect: None,
        selector: None,
        visible: None,
        dom_error: error,
        guard: None,
    }
}

fn parse_dom_info_value(value: &Value) -> ElementDomInfo {
    let rect = value
        .get("rect")
        .and_then(|rect| serde_json::from_value::<RectInfo>(rect.clone()).ok());
    ElementDomInfo {
        tag: value.get("tag").and_then(Value::as_str).map(str::to_string),
        text: value
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string),
        placeholder: value
            .get("placeholder")
            .and_then(Value::as_str)
            .map(str::to_string),
        input_type: value
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_string),
        href: value
            .get("href")
            .and_then(Value::as_str)
            .map(str::to_string),
        disabled: value.get("disabled").and_then(Value::as_bool),
        readonly: value.get("readonly").and_then(Value::as_bool),
        checked: value.get("checked").and_then(Value::as_bool),
        selected: value.get("selected").and_then(Value::as_bool),
        rect,
        selector: value
            .get("selector")
            .and_then(Value::as_str)
            .map(str::to_string),
        visible: value.get("visible").and_then(Value::as_bool),
        dom_error: None,
        guard: None,
    }
}

async fn collect_dom_details(
    state: &AppState,
    tab_id: &str,
    refs: &[ElementRef],
    include_errors: bool,
    timeout: Duration,
) -> HashMap<String, ElementDomInfo> {
    // 每个元素两条 CDP 命令（resolveNode + callFunctionOn），整批只走一次 WS 往返。
    const MAX_REFS_PER_BATCH: usize = 40;
    let mut map = HashMap::new();
    for chunk in refs.chunks(MAX_REFS_PER_BATCH) {
        let mut commands = Vec::with_capacity(chunk.len() * 2);
        for entry in chunk {
            let resolve_index = commands.len();
            commands.push(json!({
                "cmd": "cdp",
                "method": "DOM.resolveNode",
                "params": { "backendNodeId": entry.backend_dom_node_id }
            }));
            commands.push(json!({
                "cmd": "cdp",
                "method": "Runtime.callFunctionOn",
                "params": {
                    "objectId": format!("${resolve_index}.object.objectId"),
                    "functionDeclaration": ELEMENT_DOM_INFO_FN,
                    "returnByValue": true
                }
            }));
        }
        let results = match batch_cdp_call_partial(state, tab_id, commands, timeout).await {
            Ok(value) => value
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                // 扩展对 batch 直接回传 results 数组，而不是 { ok, results }。
                .or_else(|| value.as_array().cloned())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        for (index, entry) in chunk.iter().enumerate() {
            if let Some(detail) = results
                .get(index * 2 + 1)
                .and_then(|data| data.get("result"))
                .and_then(|result| result.get("value"))
                .map(parse_dom_info_value)
            {
                map.insert(entry.ref_id.clone(), detail);
                continue;
            }
            // 批量里失败的条目单独重试：一个失效节点不该带崩这一批里的其他元素。
            let detail =
                match single_dom_info(state, tab_id, entry.backend_dom_node_id, timeout).await {
                    Ok(detail) => detail,
                    Err(err) => missing_dom_info(include_errors.then(|| err.to_string())),
                };
            map.insert(entry.ref_id.clone(), detail);
        }
    }
    map
}

async fn single_dom_info(
    state: &AppState,
    tab_id: &str,
    backend_dom_node_id: i64,
    timeout: Duration,
) -> Result<ElementDomInfo> {
    let value = batch_cdp_call(
        state,
        tab_id,
        vec![
            json!({ "cmd": "cdp", "method": "DOM.resolveNode", "params": { "backendNodeId": backend_dom_node_id } }),
            json!({ "cmd": "cdp", "method": "Runtime.callFunctionOn", "params": { "objectId": "$0.object.objectId", "functionDeclaration": ELEMENT_DOM_INFO_FN, "returnByValue": true } }),
        ],
        timeout,
    )
    .await?;
    let value = value
        .get("results")
        .and_then(Value::as_array)
        .and_then(|items| items.get(1))
        .or_else(|| value.as_array().and_then(|items| items.get(1)))
        .and_then(|data| data.get("result").and_then(|result| result.get("value")))
        .ok_or_else(|| anyhow!("DOM detail response missing value"))?;
    Ok(parse_dom_info_value(value))
}

#[derive(Deserialize)]
struct BatchRequest {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    steps: Vec<BatchStep>,
    #[serde(default = "default_high_level_timeout")]
    timeout: f64,
}

mod actions;
mod receipts;
pub(crate) use actions::{BatchStep, ClickChecks, WaitCondition};

async fn batch_actions(
    State(state): State<AppState>,
    Json(req): Json<BatchRequest>,
) -> Json<Value> {
    touch(&state).await;
    Json(run_batch(state, req, None).await)
}

// 状态存放在步骤 Future 外，整批超时取消等待时仍可区分派发前后。
#[derive(Clone, Copy, PartialEq, Eq)]
enum StepExecution {
    NotExecuted,
    Arming,
    Unknown,
    Executed,
}
async fn run_batch(
    state: AppState,
    req: BatchRequest,
    progress: Option<tokio::sync::watch::Sender<receipts::Progress>>,
) -> Value {
    let mut execution = StepExecution::NotExecuted;
    let mut next_action = "fix_request";
    let mut completed = 0;
    let mut failed_step = 1;
    let result: Result<Value> = async {
        if req.steps.is_empty() {
            return Err(anyhow!("batch 至少需要一步操作"));
        }
        for (index, step) in req.steps.iter().enumerate() {
            if let Err(e) = step.validate() {
                failed_step = index + 1;
                return Err(e);
            }
        }
        let timeout = actions::duration(req.timeout)?;
        // 只选一次会话，用户切换标签时不改变后续步骤的目标。
        next_action = "check_target";
        let key = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        let deadline = tokio::time::Instant::now() + timeout;
        let mut last = Value::Null;
        for step in req.steps {
            execution = StepExecution::NotExecuted;
            next_action = "check_timeout";
            failed_step = completed + 1;
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(anyhow!("batch 超时，当前步骤未执行"));
            }
            if let Some(tx) = &progress {
                tx.send_replace(receipts::Progress {
                    completed,
                    current_step: Some(failed_step),
                });
            }
            execution = StepExecution::Unknown;
            last = match tokio::time::timeout_at(
                deadline,
                step.run(&state, &key, remaining, &mut execution),
            )
            .await
            {
                Ok(result) => result?,
                Err(_) => {
                    let message = match execution {
                        StepExecution::Arming => "batch 超时，点击监听注册未完成，未派发点击",
                        StepExecution::Executed if matches!(step, BatchStep::Click { .. }) => {
                            return Err(anyhow::Error::msg(actions::ClickVerificationError(
                                "batch 超时，点击已执行，结果校验未完成".into(),
                            )));
                        }
                        StepExecution::Executed => "batch 超时，动作已执行，结果校验未完成",
                        _ => "batch 超时，当前步骤可能已执行，请先检查页面",
                    };
                    return Err(anyhow!(message));
                }
            };
            completed += 1;
            if let Some(tx) = &progress {
                tx.send_replace(receipts::Progress {
                    completed,
                    current_step: None,
                });
            }
        }
        Ok(json!({"session_key":key,"completed":completed,"last":last}))
    }
    .await;
    match result {
        Ok(value) => json!({"ok":true,"result":value}),
        Err(err) => {
            if err.is::<locator::Miss>() {
                execution = StepExecution::NotExecuted;
                next_action = "refine_locator";
            } else if execution == StepExecution::Arming {
                next_action = "check_listener";
            }
            let mut failure = action_failure(err);
            failure["completed"] = json!(completed);
            failure["failed_step"] = json!(failed_step);
            // 当前动作未派发也不代表前面已完成的步骤可以安全重跑。
            failure["step_execution"] = json!(match execution {
                StepExecution::NotExecuted | StepExecution::Arming => "not_executed",
                StepExecution::Executed => {
                    failure["executed"] = json!(true);
                    "executed"
                }
                StepExecution::Unknown => "unknown",
            });
            let safe = completed == 0
                && matches!(
                    execution,
                    StepExecution::NotExecuted | StepExecution::Arming
                );
            failure["retryable"] = json!(safe);
            failure["next_action"] = json!(if safe { next_action } else { "verify_state" });
            failure
        }
    }
}
async fn run_target_operation(
    state: &AppState,
    kind: OperationKind,
    locator: locator::Options,
    selector: SessionSelector,
    target: &str,
    payload: Option<Value>,
    options: OperationOptions,
) -> Result<Value> {
    if matches!(&kind, OperationKind::Click) {
        if let Some(checks) = payload.as_ref() {
            actions::ClickChecks::from_value(checks)?.validate()?;
        }
    }
    let tab_id = select_tab(state, selector).await?;
    let timeout = Duration::from_secs_f64(options.timeout.max(0.1));
    let before = if options.monitor {
        get_html(state, &tab_id, false, 9_999_999, false, timeout)
            .await
            .ok()
    } else {
        None
    };
    let operation = match kind {
        OperationKind::Click => {
            let checks = actions::ClickChecks::from_value(&payload.unwrap_or_default())?;
            let mut locator = locator;
            locator.new_tab = checks.wait_new_tab;
            actions::checked_click(
                state,
                &tab_id,
                checks,
                options.wait_timeout,
                timeout,
                &mut StepExecution::NotExecuted,
                locator::act(
                    state,
                    &tab_id,
                    target,
                    locator::Action::Click,
                    &locator,
                    timeout,
                ),
            )
            .await?
        }
        OperationKind::Fill => {
            locator::act(
                state,
                &tab_id,
                target,
                locator::Action::Fill(payload.unwrap_or_default()),
                &locator,
                timeout,
            )
            .await?
        }
        OperationKind::MouseClick => {
            let object_id = resolve_target_object(state, &tab_id, target, timeout).await?;
            dom_mouse_click(state, &tab_id, &object_id, timeout).await?
        }
    };
    finish_operation(state, tab_id, operation, before, options).await
}

async fn run_send_keys_operation(
    state: &AppState,
    selector: SessionSelector,
    payload: Value,
    options: OperationOptions,
) -> Result<Value> {
    let tab_id = select_tab(state, selector).await?;
    let timeout = Duration::from_secs_f64(options.timeout.max(0.1));
    let before = if options.monitor {
        get_html(state, &tab_id, false, 9_999_999, false, timeout)
            .await
            .ok()
    } else {
        None
    };
    if let Some(target) = payload.get("target").and_then(Value::as_str) {
        let object_id = resolve_target_object(state, &tab_id, target, timeout).await?;
        focus_object(state, &tab_id, &object_id, timeout).await?;
    }
    let operation = dispatch_keys(
        state,
        &tab_id,
        payload
            .get("keys")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        timeout,
    )
    .await?;
    finish_operation(state, tab_id, operation, before, options).await
}

async fn finish_operation(
    state: &AppState,
    session_key: String,
    operation: Value,
    before: Option<String>,
    options: OperationOptions,
) -> Result<Value> {
    let physical_tab_id = session_tab_id(state, &session_key)
        .await
        .unwrap_or_default();
    let mut result = json!({ "status": "success", "tab_id": physical_tab_id, "session_key": session_key, "operation": operation });
    if let Some(wait_js) = options.wait_js.as_deref() {
        let wait = wait_for_js_condition(
            state,
            &session_key,
            wait_js,
            options.wait_timeout,
            options.wait_interval,
        )
        .await?;
        if !wait.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            return Err(anyhow!(json!({ "error": format!("wait-js timeout after {}s", options.wait_timeout), "operation": result["operation"].clone(), "wait": wait }).to_string()));
        }
        result["wait"] = wait;
    }
    if let Some(before_html) = before {
        let timeout = Duration::from_secs_f64(options.timeout.max(0.1));
        match get_html(state, &session_key, false, 9_999_999, false, timeout).await {
            Ok(after) => result["change"] = html::changed_elements(&before_html, &after),
            Err(err) => result["monitor"] = json!({ "ok": false, "error": err.to_string() }),
        }
    }
    Ok(result)
}

async fn wait_for_js_condition(
    state: &AppState,
    session_key: &str,
    wait_js: &str,
    timeout: f64,
    interval: f64,
) -> Result<Value> {
    let predicate = format!(
        r#"async () => {{
            const code = {}.trim();
            if (/^return\b/.test(code)) {{
                const AsyncFunction = Object.getPrototypeOf(async function(){{}}).constructor;
                return new AsyncFunction(code)();
            }}
            return eval(code);
        }}"#,
        json!(wait_js),
    );
    actions::observe(
        state,
        session_key,
        &predicate,
        actions::duration(timeout.max(0.001))?,
        interval,
    )
    .await
}

async fn select_tab(state: &AppState, selector: SessionSelector) -> Result<String> {
    wait_for_sessions(state, Duration::from_secs(5)).await;
    // 刚 open 的标签页要等扩展推 tabs_update；显式 --tab 先给它一点注册时间。
    if let Some(tab_id) = selector.tab_id.as_deref() {
        wait_for_tab_session(state, tab_id, Duration::from_millis(1500)).await;
    }
    let mut driver = state.driver.lock().await;
    let mut matches: Vec<&Session> = driver
        .sessions
        .values()
        .filter(|s| s.is_active())
        .filter(|s| {
            selector
                .browser
                .as_deref()
                .map(|b| s.browser_id == b)
                .unwrap_or(true)
        })
        .filter(|s| {
            selector
                .profile
                .as_deref()
                .map(|p| s.profile_id == p || s.profile_label.as_deref() == Some(p))
                .unwrap_or(true)
        })
        .collect();

    if let Some(tab_id) = selector.tab_id.as_deref() {
        matches.retain(|s| s.tab_id == tab_id || s.session_key == tab_id);
        if matches.is_empty() {
            return Err(anyhow!("会话ID {tab_id} 未连接"));
        }
        if matches.len() > 1 {
            return Err(anyhow!(
                "ambiguous tab {tab_id}, matched {} sessions; please specify --profile or --browser",
                matches.len()
            ));
        }
        let session_key = matches[0].session_key.clone();
        driver.default_session_key = Some(session_key.clone());
        return Ok(session_key);
    }

    if let Some(profile) = selector.profile.as_deref() {
        let matched_profile_ids: HashSet<String> = matches
            .iter()
            .filter(|s| s.profile_label.as_deref() == Some(profile))
            .map(|s| s.profile_id.clone())
            .collect();
        if matched_profile_ids.len() > 1 {
            let mut ids: Vec<String> = matched_profile_ids.into_iter().collect();
            ids.sort();
            return Err(anyhow!(
                "profile label {profile:?} 存在歧义，匹配到多个 profile: {}",
                ids.join(", ")
            ));
        }
    }

    if selector.browser.is_some() || selector.profile.is_some() {
        let preferred = driver
            .default_session_key
            .as_ref()
            .and_then(|key| matches.iter().find(|s| &s.session_key == key))
            .or_else(|| {
                driver
                    .latest_session_key
                    .as_ref()
                    .and_then(|key| matches.iter().find(|s| &s.session_key == key))
            })
            .or_else(|| matches.first());
        let session_key = preferred
            .map(|s| s.session_key.clone())
            .ok_or_else(|| anyhow!("没有匹配 --browser/--profile 的可用浏览器标签页"))?;
        driver.default_session_key = Some(session_key.clone());
        return Ok(session_key);
    }

    let session_key = driver
        .default_session_key
        .as_ref()
        .and_then(|key| {
            driver
                .sessions
                .get(key)
                .filter(|s| s.is_active())
                .map(|s| s.session_key.clone())
        })
        .or_else(|| {
            driver.latest_session_key.as_ref().and_then(|key| {
                driver
                    .sessions
                    .get(key)
                    .filter(|s| s.is_active())
                    .map(|s| s.session_key.clone())
            })
        })
        .or_else(|| {
            driver
                .sessions
                .values()
                .find(|s| s.is_active())
                .map(|s| s.session_key.clone())
        })
        .ok_or_else(|| anyhow!("没有可用的浏览器标签页"))?;
    driver.default_session_key = Some(session_key.clone());
    Ok(session_key)
}

async fn session_tab_id(state: &AppState, session_key: &str) -> Result<String> {
    let driver = state.driver.lock().await;
    driver
        .sessions
        .get(session_key)
        .filter(|s| s.is_active())
        .map(|s| s.tab_id.clone())
        .ok_or_else(|| anyhow!("会话ID {session_key} 未连接"))
}

/// 扩展的 tabId 必须是数字；解析失败直接报错，不能静默发 tabId=0。
fn parse_tab_id(tab_id: &str) -> Result<i64> {
    tab_id
        .trim()
        .parse()
        .map_err(|_| anyhow!("标签页 ID 不是数字: {tab_id}"))
}

async fn cdp_call(
    state: &AppState,
    session_key: &str,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<CdpCallResult> {
    let tab_id = session_tab_id(state, session_key).await?;
    let script = json!({ "cmd": "cdp", "tabId": parse_tab_id(&tab_id)?, "method": method, "params": params }).to_string();
    let response = execute_raw_js_on_tab(state, &script, session_key, timeout).await?;
    let value = response.data.or(response.result).unwrap_or(Value::Null);
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => Ok(CdpCallResult {
            ok: true,
            data: value.get("data").cloned(),
            error: None,
        }),
        Some(false) => Ok(CdpCallResult {
            ok: false,
            data: value.get("data").cloned(),
            error: value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| Some(value.to_string())),
        }),
        None => Ok(CdpCallResult {
            ok: true,
            data: Some(value),
            error: None,
        }),
    }
}

async fn execute_raw_js_on_tab(
    state: &AppState,
    code: &str,
    session_key: &str,
    timeout: Duration,
) -> Result<ExecResult> {
    // 显式传会话，不再临时改 default_session_key：并发请求下改/还原会互相覆盖，
    // 甚至把 CDP 命令发到另一个标签页。
    Ok(
        execute_raw_js_with_session(state, code, timeout, Some(session_key), 0)
            .await?
            .result,
    )
}

async fn batch_cdp_call(
    state: &AppState,
    session_key: &str,
    commands: Vec<Value>,
    timeout: Duration,
) -> Result<Value> {
    let value = batch_cdp_call_partial(state, session_key, commands, timeout).await?;
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        return Err(anyhow!(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("batch cdp failed")
            .to_string()));
    }
    Ok(value)
}

/// 和 `batch_cdp_call` 一样发一批 CDP 命令，但 ok:false 时也把已经执行的部分 results
/// 交回调用方：批量读 DOM 详情时，个别节点失效不该让其余节点一起丢。
async fn batch_cdp_call_partial(
    state: &AppState,
    session_key: &str,
    commands: Vec<Value>,
    timeout: Duration,
) -> Result<Value> {
    let tab_id = session_tab_id(state, session_key).await?;
    let script = json!({
        "cmd": "batch",
        "tabId": parse_tab_id(&tab_id)?,
        "commands": commands,
    })
    .to_string();
    let response = execute_raw_js_on_tab(state, &script, session_key, timeout).await?;
    Ok(response.data.or(response.result).unwrap_or(Value::Null))
}

pub(super) const DOM_QUERY_JS: &str = include_str!("../assets/dom_query.js");

pub(super) fn selector_expression(selector: &str, deep: bool) -> Result<String> {
    let quoted = serde_json::to_string(selector)?;
    if deep {
        Ok(format!(
            "(() => {{ {DOM_QUERY_JS} return __abcDomQuery.queryOne(document, {quoted}, true); }})()"
        ))
    } else {
        Ok(format!("document.querySelector({quoted})"))
    }
}

async fn resolve_target_object(
    state: &AppState,
    tab_id: &str,
    target: &str,
    timeout: Duration,
) -> Result<String> {
    resolve_target_object_with_deep(state, tab_id, target, false, timeout).await
}

async fn resolve_target_object_with_deep(
    state: &AppState,
    tab_id: &str,
    target: &str,
    deep: bool,
    timeout: Duration,
) -> Result<String> {
    if is_ref_target(target) {
        let entry = {
            let driver = state.driver.lock().await;
            let cache = driver.snapshots.get(tab_id).ok_or_else(|| {
                anyhow!("unknown ref {target} in tab {tab_id}; run snapshot --tab {tab_id} again")
            })?;
            cache.refs.get(target).cloned().ok_or_else(|| {
                anyhow!("unknown ref {target} in tab {tab_id}; run snapshot --tab {tab_id} again")
            })?
        };
        let current_url = current_location(state, tab_id, timeout)
            .await
            .unwrap_or_default();
        let snapshot_url = state
            .driver
            .lock()
            .await
            .snapshots
            .get(tab_id)
            .map(|cache| cache.url.clone())
            .unwrap_or_default();
        if !snapshot_url.is_empty() && !current_url.is_empty() && current_url != snapshot_url {
            return Err(anyhow!("ref expired: page url changed, run snapshot again"));
        }
        let object_id = format!("__backend:{}", entry.backend_dom_node_id);
        Ok(object_id)
    } else if deep {
        Ok(format!("__deep_selector:{}", target))
    } else {
        Ok(format!("__selector:{}", target))
    }
}
// 仅当 @e 控件快照带有行身份时返回；旧 AX 引用与无行控件不产生额外分支。
async fn ref_row_guard(state: &AppState, tab_id: &str, target: &str) -> Option<Value> {
    let driver = state.driver.lock().await;
    driver
        .snapshots
        .get(tab_id)?
        .refs
        .get(target)?
        .dom
        .as_ref()?
        .guard
        .clone()
}

async fn current_location(state: &AppState, tab_id: &str, timeout: Duration) -> Result<String> {
    let response = evaluate_value(state, tab_id, "location.href", timeout).await?;
    response
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("无法读取当前页面 URL"))
}

fn is_ref_target(target: &str) -> bool {
    let Some(rest) = target.strip_prefix("@e") else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
}

async fn call_function_resolved(
    state: &AppState,
    tab_id: &str,
    object_id: &str,
    function_declaration: &str,
    timeout: Duration,
) -> Result<Value> {
    let value = if let Some(raw) = object_id.strip_prefix("__backend:") {
        let backend: i64 = raw.parse()?;
        batch_cdp_call(
            state,
            tab_id,
            vec![
                json!({ "cmd": "cdp", "method": "DOM.resolveNode", "params": { "backendNodeId": backend } }),
                json!({ "cmd": "cdp", "method": "Runtime.callFunctionOn", "params": { "objectId": "$0.object.objectId", "functionDeclaration": function_declaration, "returnByValue": true } }),
            ],
            timeout,
        )
        .await?
    } else if let Some((selector, deep)) = object_id
        .strip_prefix("__deep_selector:")
        .map(|s| (s, true))
        .or_else(|| object_id.strip_prefix("__selector:").map(|s| (s, false)))
    {
        let expression = selector_expression(selector, deep)?;
        // 找不到节点时扩展无法解析后续命令的 objectId，也不会返回部分结果。
        // 在同一次求值中判断目标是否存在，保留普通 CSS 取首个匹配项的语义。
        let script = format!(
            "(() => {{ const el = {expression}; return el == null ? {{locatorMiss:0}} : ({function_declaration}).call(el); }})()"
        );
        return locator::action_result(evaluate_value(state, tab_id, &script, timeout).await?);
    } else {
        return call_function_value(state, tab_id, object_id, function_declaration, timeout).await;
    };
    value
        .get("results")
        .and_then(Value::as_array)
        .and_then(|items| items.get(1))
        .or_else(|| value.as_array().and_then(|items| items.get(1)))
        .and_then(|data| data.get("result").and_then(|r| r.get("value")).cloned())
        .ok_or_else(|| anyhow!("Runtime.callFunctionOn response missing value"))
}

async fn dom_click(
    state: &AppState,
    tab_id: &str,
    object_id: &str,
    timeout: Duration,
) -> Result<Value> {
    let script = r#"function() {
      this.scrollIntoView({ block: 'center', inline: 'center' });
      this.click();
      return { success: true, tag: this.tagName, text: (this.textContent || '').slice(0, 100) };
    }"#;
    call_function_resolved(state, tab_id, object_id, script, timeout).await
}

async fn dom_fill(
    state: &AppState,
    tab_id: &str,
    object_id: &str,
    payload: Value,
    timeout: Duration,
) -> Result<Value> {
    let value = payload
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let append = payload
        .get("append")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let script = format!(
        r#"function() {{
      const __value = {value_json};
      const __append = {append};
      const el = this;
      el.focus();
      const role = el.getAttribute && (el.getAttribute('role') || '').toLowerCase();
      const tag = (el.tagName || '').toLowerCase();
      const editable = el.isContentEditable || tag === 'input' || tag === 'textarea' || role === 'textbox' || role === 'searchbox';
      if (!editable) return {{ error: 'fill target is not editable' }};
      if (el.isContentEditable) {{
        if (!__append) el.textContent = '';
        const sel = window.getSelection();
        if (sel) {{ const range = document.createRange(); range.selectNodeContents(el); range.collapse(false); sel.removeAllRanges(); sel.addRange(range); }}
        let inserted = false;
        try {{ inserted = document.execCommand('insertText', false, __value); }} catch (_) {{ inserted = false; }}
        if (!inserted) {{ el.textContent = (__append ? el.textContent : '') + __value; el.dispatchEvent(new InputEvent('input', {{ inputType: 'insertText', data: __value, bubbles: true }})); }}
        el.dispatchEvent(new Event('change', {{ bubbles: true }}));
        return {{ success: true, tag: el.tagName, mode: 'contenteditable', value_length: __value.length }};
      }}
      if (tag === 'input' || tag === 'textarea') {{
        const setter = Object.getOwnPropertyDescriptor(tag === 'textarea' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype, 'value')?.set;
        const next = __append ? (el.value || '') + __value : __value;
        if (setter) setter.call(el, next); else el.value = next;
        el.dispatchEvent(new Event('input', {{ bubbles: true }}));
        el.dispatchEvent(new Event('change', {{ bubbles: true }}));
        return {{ success: true, tag: el.tagName, mode: 'value', value_length: __value.length }};
      }}
      try {{ document.execCommand('insertText', false, __value); }} catch (_) {{}}
      el.dispatchEvent(new Event('input', {{ bubbles: true }}));
      el.dispatchEvent(new Event('change', {{ bubbles: true }}));
      return {{ success: true, tag: el.tagName, mode: 'role-textbox', value_length: __value.length }};
    }}"#,
        value_json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string()),
        append = append,
    );
    let value = call_function_resolved(state, tab_id, object_id, &script, timeout).await?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        return Err(anyhow!(error.to_string()));
    }
    Ok(value)
}

async fn dom_mouse_click(
    state: &AppState,
    tab_id: &str,
    object_id: &str,
    timeout: Duration,
) -> Result<Value> {
    let box_data = if let Some(raw) = object_id.strip_prefix("__backend:") {
        let backend: i64 = raw.parse()?;
        batch_cdp_call(
            state,
            tab_id,
            vec![
                json!({ "cmd": "cdp", "method": "DOM.resolveNode", "params": { "backendNodeId": backend } }),
                json!({ "cmd": "cdp", "method": "Runtime.callFunctionOn", "params": { "objectId": "$0.object.objectId", "functionDeclaration": "function() { this.scrollIntoView({ block: 'center', inline: 'center' }); }", "returnByValue": true } }),
                json!({ "cmd": "cdp", "method": "Runtime.callFunctionOn", "params": { "objectId": "$0.object.objectId", "functionDeclaration": "function() { const r = this.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; }", "returnByValue": true } }),
            ],
            timeout,
        )
        .await?
    } else if let Some((selector, deep)) = object_id
        .strip_prefix("__deep_selector:")
        .map(|s| (s, true))
        .or_else(|| object_id.strip_prefix("__selector:").map(|s| (s, false)))
    {
        let expression = selector_expression(selector, deep)?;
        batch_cdp_call(
            state,
            tab_id,
            vec![
                json!({ "cmd": "cdp", "method": "Runtime.evaluate", "params": { "expression": expression, "returnByValue": false } }),
                json!({ "cmd": "cdp", "method": "Runtime.callFunctionOn", "params": { "objectId": "$0.result.objectId", "functionDeclaration": "function() { this.scrollIntoView({ block: 'center', inline: 'center' }); }", "returnByValue": true } }),
                json!({ "cmd": "cdp", "method": "Runtime.callFunctionOn", "params": { "objectId": "$0.result.objectId", "functionDeclaration": "function() { const r = this.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; }", "returnByValue": true } }),
            ],
            timeout,
        )
        .await?
    } else {
        focus_scroll(state, tab_id, object_id, timeout).await?;
        let result = cdp_call(
            state,
            tab_id,
            "DOM.getBoxModel",
            json!({ "objectId": object_id }),
            timeout,
        )
        .await?;
        json!({ "results": [null, null, result.data.unwrap_or(Value::Null)] })
    };
    let rect = box_data
        .get("results")
        .and_then(Value::as_array)
        .and_then(|items| items.get(2))
        .and_then(|data| data.get("result").and_then(|r| r.get("value")).cloned())
        .or_else(|| {
            box_data
                .as_array()
                .and_then(|items| items.get(2))
                .and_then(|data| data.get("result").and_then(|r| r.get("value")).cloned())
        });
    let (x, y) = if let Some(rect) = rect {
        let width = rect
            .get("width")
            .and_then(Value::as_f64)
            .unwrap_or_default();
        let height = rect
            .get("height")
            .and_then(Value::as_f64)
            .unwrap_or_default();
        if width <= 0.0 || height <= 0.0 {
            return Err(anyhow!("mouse-click: element has no layout box (display:none / detached / zero-size). Use click for DOM-level fallback."));
        }
        (
            rect.get("x").and_then(Value::as_f64).unwrap_or_default() + width / 2.0,
            rect.get("y").and_then(Value::as_f64).unwrap_or_default() + height / 2.0,
        )
    } else {
        let content = box_data
            .get("results")
            .and_then(Value::as_array)
            .and_then(|items| items.get(2))
            .and_then(|data| data.get("model").and_then(|m| m.get("content")).cloned())
            .and_then(|v| v.as_array().cloned())
            .ok_or_else(|| anyhow!("mouse-click: element has no layout box (display:none / detached / zero-size). Use click for DOM-level fallback."))?;
        if content.len() < 8 {
            return Err(anyhow!("mouse-click: element has no layout box (display:none / detached / zero-size). Use click for DOM-level fallback."));
        }
        let n = |idx: usize| content.get(idx).and_then(Value::as_f64).unwrap_or_default();
        (
            (n(0) + n(2) + n(4) + n(6)) / 4.0,
            (n(1) + n(3) + n(5) + n(7)) / 4.0,
        )
    };
    for params in [
        json!({ "type": "mouseMoved", "x": x, "y": y, "button": "none", "buttons": 0 }),
        json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1 }),
        json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1 }),
    ] {
        let result = cdp_call(state, tab_id, "Input.dispatchMouseEvent", params, timeout).await?;
        if !result.ok {
            return Err(anyhow!(result
                .error
                .unwrap_or_else(|| "mouse-click failed".to_string())));
        }
    }
    Ok(json!({ "success": true, "x": x.round(), "y": y.round() }))
}

async fn focus_object(
    state: &AppState,
    tab_id: &str,
    object_id: &str,
    timeout: Duration,
) -> Result<()> {
    let script = "function() { this.focus && this.focus(); return true; }";
    call_function_resolved(state, tab_id, object_id, script, timeout).await?;
    Ok(())
}

async fn focus_scroll(
    state: &AppState,
    tab_id: &str,
    object_id: &str,
    timeout: Duration,
) -> Result<()> {
    let script =
        "function() { this.scrollIntoView({ block: 'center', inline: 'center' }); return true; }";
    call_function_resolved(state, tab_id, object_id, script, timeout).await?;
    Ok(())
}

async fn call_function_value(
    state: &AppState,
    tab_id: &str,
    object_id: &str,
    function_declaration: &str,
    timeout: Duration,
) -> Result<Value> {
    let result = cdp_call(
        state,
        tab_id,
        "Runtime.callFunctionOn",
        json!({ "objectId": object_id, "functionDeclaration": function_declaration, "returnByValue": true }),
        timeout,
    )
    .await?;
    if !result.ok {
        return Err(anyhow!(result
            .error
            .unwrap_or_else(|| "Runtime.callFunctionOn failed".to_string())));
    }
    let data = result.data.unwrap_or(Value::Null);
    if let Some(details) = data.get("exceptionDetails") {
        return Err(anyhow!(details.to_string()));
    }
    Ok(data
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or(Value::Null))
}

async fn dispatch_keys(
    state: &AppState,
    tab_id: &str,
    keys: &str,
    timeout: Duration,
) -> Result<Value> {
    let platform = if cfg!(target_os = "macos") {
        "mac"
    } else {
        "other"
    };
    let segments: Vec<&str> = keys.split_whitespace().collect();
    if segments.is_empty() {
        return Err(anyhow!("send-keys: keys is required"));
    }
    // 后台标签页的 renderer 没有输入焦点，CDP 键盘事件会被静默丢弃。
    // 临时打开焦点模拟再发送，页面只是“以为”自己在前台，不会把用户的窗口切走。
    let focus_emulated = cdp_call(
        state,
        tab_id,
        "Emulation.setFocusEmulationEnabled",
        json!({ "enabled": true }),
        timeout,
    )
    .await
    .map(|result| result.ok)
    .unwrap_or(false);

    let dispatch = async {
        let mut dispatched = 0;
        for segment in segments {
            let key = parse_key_segment(segment, platform)?;
            dispatch_key_segment(state, tab_id, key, timeout).await?;
            dispatched += 1;
        }
        Ok::<usize, anyhow::Error>(dispatched)
    }
    .await;

    if focus_emulated {
        let _ = cdp_call(
            state,
            tab_id,
            "Emulation.setFocusEmulationEnabled",
            json!({ "enabled": false }),
            timeout,
        )
        .await;
    }

    dispatch.map(|dispatched| json!({ "success": true, "dispatched": dispatched }))
}

#[derive(Debug, Clone)]
struct KeySegment {
    modifiers: Vec<KeySpec>,
    modifier_bits: i64,
    key: KeySpec,
}

#[derive(Debug, Clone)]
struct KeySpec {
    bit: i64,
    key: String,
    code: String,
    vkc: i64,
    text: Option<String>,
}

fn parse_key_segment(segment: &str, platform: &str) -> Result<KeySegment> {
    let parts: Vec<&str> = segment
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(anyhow!("send-keys: empty segment"));
    }
    let mut modifier_bits = 0;
    let mut modifiers = Vec::new();
    for part in &parts[..parts.len().saturating_sub(1)] {
        let spec = modifier_spec(part, platform)
            .ok_or_else(|| anyhow!("send-keys: {part} is not a modifier"))?;
        modifier_bits |= spec.bit;
        modifiers.push(spec);
    }
    let mut key = key_spec(parts[parts.len() - 1])?;
    if modifier_bits & 8 != 0
        && key.key.len() == 1
        && key.key.chars().all(|c| c.is_ascii_lowercase())
    {
        key.key = key.key.to_uppercase();
        key.text = key.text.as_ref().map(|_| key.key.clone());
    }
    Ok(KeySegment {
        modifiers,
        modifier_bits,
        key,
    })
}

fn modifier_spec(input: &str, platform: &str) -> Option<KeySpec> {
    let name = input.to_ascii_lowercase();
    let (bit, key, code, vkc) = match name.as_str() {
        "alt" => (1, "Alt", "AltLeft", 18),
        "ctrl" | "control" => (2, "Control", "ControlLeft", 17),
        "cmd" | "meta" => (4, "Meta", "MetaLeft", 91),
        "shift" => (8, "Shift", "ShiftLeft", 16),
        "mod" if platform == "mac" => (4, "Meta", "MetaLeft", 91),
        "mod" => (2, "Control", "ControlLeft", 17),
        _ => return None,
    };
    Some(KeySpec {
        bit,
        key: key.to_string(),
        code: code.to_string(),
        vkc,
        text: None,
    })
}

fn key_spec(input: &str) -> Result<KeySpec> {
    let name = input.to_ascii_lowercase();
    let (key, code, vkc, text) = match name.as_str() {
        "enter" | "return" => (
            "Enter".to_string(),
            "Enter".to_string(),
            13,
            Some("\r".to_string()),
        ),
        "escape" | "esc" => ("Escape".to_string(), "Escape".to_string(), 27, None),
        "tab" => ("Tab".to_string(), "Tab".to_string(), 9, None),
        "backspace" => ("Backspace".to_string(), "Backspace".to_string(), 8, None),
        "delete" => ("Delete".to_string(), "Delete".to_string(), 46, None),
        "space" => (
            " ".to_string(),
            "Space".to_string(),
            32,
            Some(" ".to_string()),
        ),
        "arrowup" | "up" => ("ArrowUp".to_string(), "ArrowUp".to_string(), 38, None),
        "arrowdown" | "down" => ("ArrowDown".to_string(), "ArrowDown".to_string(), 40, None),
        "arrowleft" | "left" => ("ArrowLeft".to_string(), "ArrowLeft".to_string(), 37, None),
        "arrowright" | "right" => ("ArrowRight".to_string(), "ArrowRight".to_string(), 39, None),
        "home" => ("Home".to_string(), "Home".to_string(), 36, None),
        "end" => ("End".to_string(), "End".to_string(), 35, None),
        _ if input.len() == 1 && input.chars().all(|c| c.is_ascii_alphabetic()) => {
            let lower = input.to_ascii_lowercase();
            let upper = input.to_ascii_uppercase();
            (
                lower.clone(),
                format!("Key{upper}"),
                upper.as_bytes()[0] as i64,
                Some(lower),
            )
        }
        _ if input.len() == 1 && input.chars().all(|c| c.is_ascii_digit()) => (
            input.to_string(),
            format!("Digit{input}"),
            input.as_bytes()[0] as i64,
            Some(input.to_string()),
        ),
        _ => return Err(anyhow!("send-keys: unknown key {input}")),
    };
    Ok(KeySpec {
        bit: 0,
        key,
        code,
        vkc,
        text,
    })
}

async fn dispatch_key_segment(
    state: &AppState,
    tab_id: &str,
    segment: KeySegment,
    timeout: Duration,
) -> Result<()> {
    let mut active_bits = 0;
    for modifier in &segment.modifiers {
        active_bits |= modifier.bit;
        dispatch_key_event(
            state,
            tab_id,
            "keyDown",
            active_bits,
            modifier,
            None,
            timeout,
        )
        .await?;
    }
    let text = if segment.modifier_bits & !8 == 0 {
        segment.key.text.as_deref()
    } else {
        None
    };
    dispatch_key_event(
        state,
        tab_id,
        "keyDown",
        segment.modifier_bits,
        &segment.key,
        text,
        timeout,
    )
    .await?;
    dispatch_key_event(
        state,
        tab_id,
        "keyUp",
        segment.modifier_bits,
        &segment.key,
        None,
        timeout,
    )
    .await?;
    for modifier in segment.modifiers.iter().rev() {
        active_bits &= !modifier.bit;
        dispatch_key_event(state, tab_id, "keyUp", active_bits, modifier, None, timeout).await?;
    }
    Ok(())
}

async fn dispatch_key_event(
    state: &AppState,
    tab_id: &str,
    event_type: &str,
    modifiers: i64,
    spec: &KeySpec,
    text: Option<&str>,
    timeout: Duration,
) -> Result<()> {
    let mut params = json!({ "type": event_type, "modifiers": modifiers, "key": spec.key, "code": spec.code, "windowsVirtualKeyCode": spec.vkc });
    if let Some(text) = text {
        params["text"] = json!(text);
    }
    let result = cdp_call(state, tab_id, "Input.dispatchKeyEvent", params, timeout).await?;
    if !result.ok {
        return Err(anyhow!(result
            .error
            .unwrap_or_else(|| "send-keys failed".to_string())));
    }
    Ok(())
}

fn ax_string(value: &Option<AxValue>) -> Option<String> {
    value.as_ref().and_then(|v| {
        let value = v.value.as_ref()?;
        let is_string_like = matches!(
            v.value_type.as_deref(),
            Some("string")
                | Some("computedString")
                | Some("token")
                | Some("internalRole")
                | Some("role")
        );
        Some(if is_string_like {
            value.as_str().unwrap_or_default().to_string()
        } else if let Some(s) = value.as_str() {
            s.to_string()
        } else if let Some(n) = value.as_i64() {
            n.to_string()
        } else if let Some(n) = value.as_u64() {
            n.to_string()
        } else if let Some(n) = value.as_f64() {
            n.to_string()
        } else if let Some(b) = value.as_bool() {
            b.to_string()
        } else {
            value.to_string().trim_matches('"').to_string()
        })
    })
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

fn truncate_text(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        format!("{}...", value.chars().take(max).collect::<String>())
    }
}

fn is_operable_role(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "checkbox"
            | "radio"
            | "combobox"
            | "listbox"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "option"
            | "slider"
            | "spinbutton"
            | "switch"
            | "tab"
            | "treeitem"
    )
}

fn role_is_context(role: &str) -> bool {
    matches!(
        role,
        "form" | "dialog" | "alert" | "heading" | "main" | "navigation" | "region"
    )
}

async fn extension_control(
    state: &AppState,
    session_key: &str,
    command: &str,
    payload: Value,
) -> Result<Value> {
    let mut body = serde_json::Map::new();
    body.insert("cmd".to_string(), json!(command));
    let tab_id = session_tab_id(state, session_key).await?;
    body.insert("tabId".to_string(), json!(parse_tab_id(&tab_id)?));
    if let Value::Object(map) = payload {
        for (key, value) in map {
            body.insert(key, value);
        }
    }
    let response = execute_raw_js_on_tab(
        state,
        &Value::Object(body).to_string(),
        session_key,
        Duration::from_secs(30),
    )
    .await?;
    let value = response.data.or(response.result).unwrap_or(Value::Null);
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        return Err(anyhow!(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("extension command failed")
            .to_string()));
    }
    Ok(value)
}

async fn network_start(State(state): State<AppState>, Json(req): Json<TabRequest>) -> Json<Value> {
    touch(&state).await;
    let result = async {
        let tab_id = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        extension_control(&state, &tab_id, "networkStart", json!({})).await
    }
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn network_list(
    State(state): State<AppState>,
    Json(req): Json<NetworkListRequest>,
) -> Json<Value> {
    touch(&state).await;
    let result = async {
        let tab_id = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        extension_control(
            &state,
            &tab_id,
            "networkList",
            json!({ "filter": req.filter, "limit": req.limit }),
        )
        .await
    }
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn network_detail(
    State(state): State<AppState>,
    Json(req): Json<NetworkDetailRequest>,
) -> Json<Value> {
    touch(&state).await;
    let result = async {
        let tab_id = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        extension_control(
            &state,
            &tab_id,
            "networkDetail",
            json!({ "requestId": req.request_id }),
        )
        .await
    }
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn network_clear(State(state): State<AppState>, Json(req): Json<TabRequest>) -> Json<Value> {
    touch(&state).await;
    let result = async {
        let tab_id = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        extension_control(&state, &tab_id, "networkClear", json!({})).await
    }
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn network_stop(State(state): State<AppState>, Json(req): Json<TabRequest>) -> Json<Value> {
    touch(&state).await;
    let result = async {
        let tab_id = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        extension_control(&state, &tab_id, "networkStop", json!({})).await
    }
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn console_start(State(state): State<AppState>, Json(req): Json<TabRequest>) -> Json<Value> {
    touch(&state).await;
    let result = async {
        let tab_id = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        extension_control(&state, &tab_id, "consoleStart", json!({})).await
    }
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn console_list(
    State(state): State<AppState>,
    Json(req): Json<ConsoleListRequest>,
) -> Json<Value> {
    touch(&state).await;
    let result = async {
        let tab_id = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        extension_control(
            &state,
            &tab_id,
            "consoleList",
            json!({ "level": req.level, "limit": req.limit }),
        )
        .await
    }
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn console_clear(State(state): State<AppState>, Json(req): Json<TabRequest>) -> Json<Value> {
    touch(&state).await;
    let result = async {
        let tab_id = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        extension_control(&state, &tab_id, "consoleClear", json!({})).await
    }
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn console_stop(State(state): State<AppState>, Json(req): Json<TabRequest>) -> Json<Value> {
    touch(&state).await;
    let result = async {
        let tab_id = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        extension_control(&state, &tab_id, "consoleStop", json!({})).await
    }
    .await;
    Json(match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn screenshot(
    State(state): State<AppState>,
    Json(req): Json<ScreenshotRequest>,
) -> Json<Value> {
    touch(&state).await;
    Json(match screenshot_page(&state, req).await {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

async fn save_pdf(State(state): State<AppState>, Json(req): Json<SavePdfRequest>) -> Json<Value> {
    touch(&state).await;
    Json(match save_pdf_page(&state, req).await {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    })
}

#[path = "screenshot_png.rs"]
mod screenshot_png;

async fn screenshot_page(state: &AppState, req: ScreenshotRequest) -> Result<Value> {
    let tab_id = select_tab(
        state,
        SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
    )
    .await?;
    let timeout = Duration::from_secs_f64(req.timeout.max(0.1));
    let format = normalize_screenshot_format(&req.format)?;
    let target = match (req.target, req.selector) {
        (Some(_), Some(_)) => {
            return Err(anyhow!("screenshot: --target 不能和 --selector 同时使用"))
        }
        (Some(target), None) | (None, Some(target)) => Some(target),
        (None, None) => None,
    };
    let mut params = json!({ "format": format });
    if format == "jpeg" {
        let quality = req.quality.unwrap_or(80);
        if !(1..=100).contains(&quality) {
            return Err(anyhow!("screenshot: quality 必须在 1..=100"));
        }
        params["quality"] = json!(quality);
    }
    if let Some(target) = target.as_deref() {
        let rect = target_rect(state, &tab_id, target, timeout).await?;
        params["clip"] = json!({
            "x": rect.x,
            "y": rect.y,
            "width": rect.width,
            "height": rect.height,
            "scale": 1.0
        });
    } else if req.full_page {
        let metrics = cdp_call(state, &tab_id, "Page.getLayoutMetrics", json!({}), timeout).await?;
        if !metrics.ok {
            return Err(anyhow!(metrics.error.unwrap_or_else(|| {
                "screenshot: Page.getLayoutMetrics failed".to_string()
            })));
        }
        let content_size = metrics
            .data
            .and_then(|data| data.get("contentSize").cloned())
            .ok_or_else(|| anyhow!("screenshot: missing contentSize"))?;
        params["clip"] = json!({
            "x": content_size.get("x").and_then(Value::as_f64).unwrap_or(0.0),
            "y": content_size.get("y").and_then(Value::as_f64).unwrap_or(0.0),
            "width": content_size.get("width").and_then(Value::as_f64).unwrap_or(0.0),
            "height": content_size.get("height").and_then(Value::as_f64).unwrap_or(0.0),
            "scale": 1.0
        });
        params["captureBeyondViewport"] = json!(true);
    }
    let captured = cdp_call(state, &tab_id, "Page.captureScreenshot", params, timeout).await?;
    if !captured.ok {
        return Err(anyhow!(captured.error.unwrap_or_else(|| {
            "screenshot: Page.captureScreenshot failed".to_string()
        })));
    }
    let data = captured
        .data
        .and_then(|data| data.get("data").and_then(Value::as_str).map(str::to_string))
        .ok_or_else(|| anyhow!("screenshot: CDP response missing data"))?;
    let bytes = decode_base64(&data)?;
    let original_bytes = bytes.len();
    let bytes = if format == "png" {
        screenshot_png::optimize(bytes).await
    } else {
        bytes
    };
    let path = req.out.unwrap_or_else(|| default_screenshot_path(format));
    write_bytes(&path, &bytes)?;
    Ok(json!({
        "status": "success",
        "path": path,
        "format": format,
        "bytes": bytes.len(),
        "saved_bytes": original_bytes - bytes.len(),
        "target": target,
        "full_page": req.full_page
    }))
}

async fn save_pdf_page(state: &AppState, req: SavePdfRequest) -> Result<Value> {
    let tab_id = select_tab(
        state,
        SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
    )
    .await?;
    let timeout = Duration::from_secs_f64(req.timeout.max(0.1));
    let (paper_width, paper_height) = paper_size(&req.paper)?;
    if !(0.1..=2.0).contains(&req.scale) {
        return Err(anyhow!("save-pdf: scale 必须在 0.1..=2.0"));
    }
    let title = current_title(state, &tab_id, timeout)
        .await
        .unwrap_or_else(|_| "page".to_string());
    let result = cdp_call(
        state,
        &tab_id,
        "Page.printToPDF",
        json!({
            "printBackground": req.print_background,
            "landscape": req.landscape,
            "scale": req.scale,
            "paperWidth": paper_width,
            "paperHeight": paper_height,
            "preferCSSPageSize": true
        }),
        timeout,
    )
    .await?;
    if !result.ok {
        return Err(anyhow!(result
            .error
            .unwrap_or_else(|| "save-pdf: Page.printToPDF failed".to_string())));
    }
    let data = result
        .data
        .and_then(|data| data.get("data").and_then(Value::as_str).map(str::to_string))
        .ok_or_else(|| anyhow!("save-pdf: CDP response missing data"))?;
    let bytes = decode_base64(&data)?;
    const MAX_PDF_BYTES: usize = 50 * 1024 * 1024;
    if bytes.len() > MAX_PDF_BYTES {
        return Err(anyhow!("save-pdf: PDF exceeds max size 50MB"));
    }
    let path = req.out.unwrap_or_else(|| default_pdf_path(&title));
    write_bytes(&path, &bytes)?;
    Ok(json!({
        "status": "success",
        "path": path,
        "bytes": bytes.len(),
        "paper": req.paper.to_ascii_lowercase(),
        "landscape": req.landscape,
        "scale": req.scale,
        "print_background": req.print_background
    }))
}

async fn target_rect(
    state: &AppState,
    tab_id: &str,
    target: &str,
    timeout: Duration,
) -> Result<RectInfo> {
    target_rect_with_deep(state, tab_id, target, false, timeout).await
}

async fn target_rect_with_deep(
    state: &AppState,
    tab_id: &str,
    target: &str,
    deep: bool,
    timeout: Duration,
) -> Result<RectInfo> {
    let object_id = resolve_target_object_with_deep(state, tab_id, target, deep, timeout).await?;
    let script = "function() { this.scrollIntoView({ block: 'center', inline: 'center' }); const r = this.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; }";
    let value = call_function_resolved(state, tab_id, &object_id, script, timeout).await?;
    let rect: RectInfo = serde_json::from_value(value)?;
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return Err(anyhow!("screenshot: target has no layout box"));
    }
    Ok(rect)
}

async fn current_title(state: &AppState, tab_id: &str, timeout: Duration) -> Result<String> {
    let response = execute_raw_js_on_tab(state, "return document.title", tab_id, timeout).await?;
    Ok(response
        .data
        .unwrap_or(Value::Null)
        .as_str()
        .unwrap_or("page")
        .to_string())
}

fn normalize_screenshot_format(format: &str) -> Result<&'static str> {
    match format.to_ascii_lowercase().as_str() {
        "png" => Ok("png"),
        "jpg" | "jpeg" => Ok("jpeg"),
        other => Err(anyhow!(
            "screenshot: unsupported format {other}, expected png or jpeg"
        )),
    }
}

fn paper_size(paper: &str) -> Result<(f64, f64)> {
    match paper.to_ascii_lowercase().as_str() {
        "letter" => Ok((8.5, 11.0)),
        "legal" => Ok((8.5, 14.0)),
        "a4" => Ok((8.27, 11.69)),
        "a3" => Ok((11.69, 16.54)),
        "tabloid" => Ok((11.0, 17.0)),
        other => Err(anyhow!("save-pdf: unsupported paper {other}")),
    }
}

fn default_screenshot_path(format: &str) -> PathBuf {
    PathBuf::from("/tmp/agent-browser-cli-screenshots").join(format!(
        "screenshot-{}.{}",
        timestamp_compact(),
        if format == "jpeg" { "jpg" } else { format }
    ))
}

fn default_pdf_path(title: &str) -> PathBuf {
    PathBuf::from("/tmp/agent-browser-cli-pdfs").join(format!(
        "{}-{}.pdf",
        sanitize_filename(title),
        timestamp_compact()
    ))
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)?;
    Ok(())
}

fn timestamp_compact() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    secs.to_string()
}

fn sanitize_filename(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        let mapped = if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || ch.is_control()
            || ch.is_whitespace()
        {
            '-'
        } else {
            ch
        };
        if mapped == '-' && out.ends_with('-') {
            continue;
        }
        out.push(mapped);
        if out.chars().count() >= 80 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "page".to_string()
    } else {
        trimmed
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits = 0;
    for byte in input.bytes().filter(|b| !b.is_ascii_whitespace()) {
        if byte == b'=' {
            break;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(anyhow!("invalid base64 data")),
        } as u32;
        buf = (buf << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn evaluation_handles_malformed_reply() {
        for invalid in [json!("timeout"), json!(null), json!({})] {
            assert!(evaluation_value(invalid).is_err());
        }
        assert_eq!(
            evaluation_value(json!({"result":{"value":42}})).unwrap(),
            42
        );
    }
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn controls_preserve_backend_ids_and_pagination() {
        let meta = json!({"url":"https://example.org/","total":12,
            "rows":[{"role":"button","name":"查询","disabled":true}]});
        let batch = json!([{"result":{"deepSerializedValue":{"value":[
            {"value":meta.to_string()}, {"value":{"backendNodeId":73}}
        ]}}}]);
        for value in [&batch, &json!({"results":batch})] {
            let (page, refs) = decode_controls(value, 10).unwrap();
            assert_eq!(page.rows[0]["ref"], "@e11");
            assert_eq!(page.rows[0]["disabled"], true);
            assert_eq!(refs["@e11"].backend_dom_node_id, 73);
        }
        let mut missing = batch.clone();
        missing[0]["result"]["deepSerializedValue"]["value"][1] = Value::Null;
        assert!(decode_controls(&missing, 10).is_err());
        assert!(decode_controls(&batch, 12).is_err());
    }
    #[test]
    fn controls_keep_private_row_guard_without_changing_rows() {
        let meta = json!({"url":"https://example.org/","total":1,
            "rows":[{"role":"button","name":"详情","context":"订单 5 金额 10 元",
                "_guard":{"id":"data-order-id=5","context":"订单 5 金额 10 元","unknown":false}}]});
        let batch = json!([{"result":{"deepSerializedValue":{"value":[
            {"value":meta.to_string()}, {"value":{"backendNodeId":91}}
        ]}}}]);
        let (page, refs) = decode_controls(&batch, 0).unwrap();
        assert!(page.rows[0].get("_guard").is_none());
        let guard = refs["@e1"].dom.as_ref().unwrap().guard.as_ref().unwrap();
        assert_eq!(guard["id"], "data-order-id=5");
        assert_eq!(guard["context"], "订单 5 金额 10 元");
    }

    mod batch_tests {
        use super::*;
        include!("server/actions/tests.rs");
    }

    #[test]
    fn fast_evaluation_reports_exceptions_and_rejects_invalid_steps() {
        let error =
            check_evaluation(&json!({"exceptionDetails":{"exception":{"description":"boom"}}}))
                .unwrap_err();
        assert_eq!(error.to_string(), "boom");
        assert!(serde_json::from_value::<Vec<BatchStep>>(json!([
            {"action":"click","target":"#submit"}, {"action":"fill","target":"#name"}
        ]))
        .is_err());
    }
    pub(super) fn test_state() -> AppState {
        let (shutdown, _shutdown_rx) = mpsc::unbounded_channel();
        AppState {
            driver: Arc::new(Mutex::new(DriverState::default())),
            receipts: Default::default(),
            ax_cache: Default::default(),
            locators: Default::default(),
            started_at: SystemTime::now(),
            last_activity: Arc::new(Mutex::new(Instant::now())),
            shutdown,
            sessions_ready: Arc::new(Notify::new()),
            extension_port: config::DEFAULT_EXTENSION_PORT,
            api_token: "test-token".to_string(),
            ws_binding: Arc::new(Mutex::new(WsBinding::default())),
            conn_seq: Arc::new(AtomicU64::new(1)),
            cleanup_started: Arc::new(AtomicBool::new(false)),
        }
    }

    #[tokio::test]
    async fn empty_profiles_are_scoped_and_labelable() {
        let state = test_state();
        let mut other = register_empty(&state, "other", 1).await;
        let mut selected = register_empty(&state, "selected", 2).await;
        assert!(extension::select(&state, SessionSelector::default())
            .await
            .is_err());
        let req = serde_json::from_value(json!({"profile":"selected","label":"work"})).unwrap();
        let set = update_profile_label(&state, req);
        let reply = async {
            let msg: Value = serde_json::from_str(&selected.recv().await.unwrap()).unwrap();
            assert!(msg.get("tabId").is_none());
            assert_eq!(
                serde_json::from_str::<Value>(msg["code"].as_str().unwrap()).unwrap(),
                json!({"cmd":"setProfileLabel","label":"work"})
            );
            let (tx, _) = mpsc::unbounded_channel();
            handle_ws_message(
                WsIncoming::Result {
                    id: msg["id"].as_str().unwrap().into(),
                    result: json!({}),
                    new_tabs: None,
                },
                &state,
                tx,
                &mut vec![],
                2,
            )
            .await;
        };
        let (result, _) =
            tokio::time::timeout(Duration::from_secs(1), async { tokio::join!(set, reply) })
                .await
                .unwrap();
        assert_eq!(result.unwrap()["profile_id"], "selected");
        let lookup = lookup_profile(State(state.clone()), AxumPath("work".into()))
            .await
            .0;
        assert_eq!(lookup["result"]["tabs_count"], 0);
        assert_eq!(lookup["result"]["profile_id"], "selected");
        let duplicate = serde_json::from_value(json!({"profile":"other","label":"work"})).unwrap();
        assert!(update_profile_label(&state, duplicate).await.is_err());
        assert!(other.try_recv().is_err());
    }

    #[tokio::test]
    async fn last_tab_closed_keeps_connection_and_rejects_stale_updates() {
        let state = test_state();
        let (tx, _rx) = mpsc::unbounded_channel();
        for (id, tabs) in [
            (2, json!([{"id":1}])),
            (2, json!([])),
            (1, json!([{"id":2}])),
        ] {
            handle_ws_message(
                serde_json::from_value(json!({
                    "type":"tabs_update","browser_id":"b","profile_id":"p","tabs":tabs
                }))
                .unwrap(),
                &state,
                tx.clone(),
                &mut vec![],
                id,
            )
            .await;
        }
        let status = health(State(state.clone())).await.0;
        assert_eq!(status["connection"]["extension_connected"], true);
        assert_eq!(status["connection"]["active_tabs"], 0);
        assert_eq!(status["ready"], false);
        let lookup = lookup_browser(State(state), AxumPath("b".into())).await.0;
        assert_eq!(lookup["result"]["tabs"], json!([]));
    }
    async fn register_empty(
        state: &AppState,
        profile: &str,
        id: u64,
    ) -> mpsc::UnboundedReceiver<String> {
        let (tx, rx) = mpsc::unbounded_channel();
        handle_ws_message(
            serde_json::from_value(json!({
                "type":"ext_ready","browser_id":"b","profile_id":profile,
                "extension_version":"2.4","tabs":[]
            }))
            .unwrap(),
            state,
            tx,
            &mut vec![],
            id,
        )
        .await;
        rx
    }

    #[tokio::test]
    async fn empty_extension_is_connected_and_can_open() {
        let state = test_state();
        let mut rx = register_empty(&state, "p", 1).await;
        assert!(has_extension_connection(&state).await);
        assert!(active_tabs(&state, false).await.is_empty());
        let tree = tabtree(State(state.clone()), Query(TabtreeQuery::default()))
            .await
            .0;
        assert_eq!(tree["result"]["profiles_count"], 1);
        assert_eq!(tree["result"]["tabs_count"], 0);
        let req = serde_json::from_value(json!({"target":"https://example.org"})).unwrap();
        let open = open_tab(State(state.clone()), Json(req));
        let reply = async {
            let msg: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
            assert!(msg.get("tabId").is_none());
            assert_eq!(
                serde_json::from_str::<Value>(msg["code"].as_str().unwrap()).unwrap()["cmd"],
                "openTab"
            );
            let (tx, _) = mpsc::unbounded_channel();
            handle_ws_message(
                WsIncoming::Result {
                    id: msg["id"].as_str().unwrap().into(),
                    result: json!({"id":42}),
                    new_tabs: None,
                },
                &state,
                tx,
                &mut vec![],
                1,
            )
            .await;
        };
        let (Json(result), _) =
            tokio::time::timeout(Duration::from_secs(1), async { tokio::join!(open, reply) })
                .await
                .unwrap();
        assert_eq!(result["result"]["opened_session_key"], "b:p:42");
        assert!(result["result"]["metadata"]["executor"]["tab_id"].is_null());
    }
    fn insert_test_session(
        driver: &mut DriverState,
        browser_id: &str,
        profile_id: &str,
        tab_id: &str,
    ) -> mpsc::UnboundedReceiver<String> {
        let session_key = crate::protocol::make_session_key(browser_id, profile_id, tab_id);
        let (sender, receiver) = mpsc::unbounded_channel();
        driver.sessions.insert(
            session_key.clone(),
            Session {
                session_key: session_key.clone(),
                tab_id: tab_id.to_string(),
                browser_id: browser_id.to_string(),
                profile_id: profile_id.to_string(),
                profile_label: None,
                info: TabInfo {
                    id: tab_id.to_string(),
                    tab_id: tab_id.to_string(),
                    browser_id: browser_id.to_string(),
                    profile_id: profile_id.to_string(),
                    profile_label: None,
                    session_key,
                    url: "https://example.com".to_string(),
                    title: "test".to_string(),
                    tab_type: "ext_ws".to_string(),
                    connected_at: None,
                },
                sender,
                conn_id: 1,
                disconnected_at: None,
            },
        );
        receiver
    }

    #[test]
    fn api_access_requires_token_and_rejects_foreign_origins() {
        let mut headers = HeaderMap::new();
        headers.insert(
            config::API_TOKEN_HEADER,
            HeaderValue::from_static("test-token"),
        );
        assert!(validate_api_access(&headers, "test-token").is_ok());

        headers.insert(ORIGIN, HeaderValue::from_static("https://evil.example"));
        let error = validate_api_access(&headers, "test-token").unwrap_err();
        assert_eq!(error.0, StatusCode::FORBIDDEN);
        assert_eq!(error.1, "origin_not_allowed");

        headers.insert(ORIGIN, HeaderValue::from_static(LOOPBACK_API_ORIGIN));
        assert!(validate_api_access(&headers, "test-token").is_ok());
        headers.remove(config::API_TOKEN_HEADER);
        let error = validate_api_access(&headers, "test-token").unwrap_err();
        assert_eq!(error.0, StatusCode::UNAUTHORIZED);
        assert_eq!(error.1, "invalid_api_token");
    }

    #[test]
    fn websocket_origin_requires_a_valid_chrome_extension_id() {
        let mut headers = HeaderMap::new();
        assert!(!is_allowed_extension_origin(&headers));

        headers.insert(ORIGIN, HeaderValue::from_static("https://evil.example"));
        assert!(!is_allowed_extension_origin(&headers));

        headers.insert(
            ORIGIN,
            HeaderValue::from_static("chrome-extension://abcdefghijklmnopabcdefghijklmnop"),
        );
        assert!(is_allowed_extension_origin(&headers));

        headers.insert(
            ORIGIN,
            HeaderValue::from_static(
                "chrome-extension://abcdefghijklmnopabcdefghijklmnop.example.com",
            ),
        );
        assert!(!is_allowed_extension_origin(&headers));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn websocket_router_rejects_missing_and_non_extension_origins() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, build_ws_router(test_state()))
                .await
                .unwrap();
        });

        let status_lines = tokio::task::spawn_blocking(move || {
            use std::io::{BufRead, BufReader, Write};

            let handshake = |origin: Option<&str>| {
                let mut stream = std::net::TcpStream::connect(addr).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let origin_header = origin
                    .map(|value| format!("Origin: {value}\r\n"))
                    .unwrap_or_default();
                let request = format!(
                    "GET / HTTP/1.1\r\n\
                     Host: {addr}\r\n\
                     Upgrade: websocket\r\n\
                     Connection: Upgrade\r\n\
                     Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                     Sec-WebSocket-Version: 13\r\n\
                     {origin_header}\r\n"
                );
                stream.write_all(request.as_bytes()).unwrap();
                stream.flush().unwrap();
                let mut status_line = String::new();
                BufReader::new(stream).read_line(&mut status_line).unwrap();
                status_line
            };

            (
                handshake(None),
                handshake(Some("https://evil.example")),
                handshake(Some("chrome-extension://abcdefghijklmnopabcdefghijklmnop")),
            )
        })
        .await
        .unwrap();
        server.abort();
        let _ = server.await;

        assert!(status_lines.0.starts_with("HTTP/1.1 403 Forbidden"));
        assert!(status_lines.1.starts_with("HTTP/1.1 403 Forbidden"));
        assert!(status_lines
            .2
            .starts_with("HTTP/1.1 101 Switching Protocols"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn api_router_enforces_token_and_origin_checks() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, build_api_router(test_state()))
                .await
                .unwrap();
        });

        let responses = tokio::task::spawn_blocking(move || {
            let client = reqwest::blocking::Client::new();
            let url = format!("http://{addr}/health");
            let send = |token: Option<&str>, origin: Option<&str>| {
                let mut request = client.get(&url);
                if let Some(token) = token {
                    request = request.header(config::API_TOKEN_HEADER, token);
                }
                if let Some(origin) = origin {
                    request = request.header("origin", origin);
                }
                let response = request.send().unwrap();
                let status = response.status();
                let body = response.json::<Value>().unwrap();
                (status, body)
            };
            (
                send(None, None),
                send(Some("wrong-token"), None),
                send(Some("test-token"), Some("https://evil.example")),
                send(Some("test-token"), None),
            )
        })
        .await
        .unwrap();
        server.abort();
        let _ = server.await;

        assert_eq!(responses.0 .0, StatusCode::UNAUTHORIZED);
        assert_eq!(responses.0 .1["error_code"], "invalid_api_token");
        assert_eq!(responses.1 .0, StatusCode::UNAUTHORIZED);
        assert_eq!(responses.1 .1["error_code"], "invalid_api_token");
        assert_eq!(responses.2 .0, StatusCode::FORBIDDEN);
        assert_eq!(responses.2 .1["error_code"], "origin_not_allowed");
        assert_eq!(responses.3 .0, StatusCode::OK);
        assert_eq!(responses.3 .1["running"], true);
    }

    #[tokio::test]
    async fn open_result_uses_executor_scope_when_browser_tab_ids_overlap() {
        let state = test_state();
        {
            let mut driver = state.driver.lock().await;
            let _receiver_a = insert_test_session(&mut driver, "browser-a", "profile-a", "7");
            let _receiver_b = insert_test_session(&mut driver, "browser-b", "profile-b", "42");
        }

        let result = normalize_open_result(
            &state,
            json!({
                "js_return": { "id": 42 },
                "tab_id": "7",
                "session_key": "browser-a:profile-a:7"
            }),
        )
        .await;
        assert_eq!(
            result.get("opened_session_key").and_then(Value::as_str),
            Some("browser-a:profile-a:42")
        );
    }

    #[tokio::test]
    async fn open_result_refuses_ambiguous_tab_id_without_executor_scope() {
        let state = test_state();
        {
            let mut driver = state.driver.lock().await;
            let _receiver_a = insert_test_session(&mut driver, "browser-a", "profile-a", "42");
            let _receiver_b = insert_test_session(&mut driver, "browser-b", "profile-b", "42");
        }

        let result = normalize_open_result(&state, json!({ "js_return": { "id": 42 } })).await;
        assert!(result.get("opened_session_key").is_some_and(Value::is_null));
    }

    #[tokio::test]
    async fn page_execution_reports_the_session_that_received_the_command() {
        let state = test_state();
        let (mut receiver_a, _receiver_b) = {
            let mut driver = state.driver.lock().await;
            let receiver_a = insert_test_session(&mut driver, "browser-a", "profile-a", "7");
            let receiver_b = insert_test_session(&mut driver, "browser-b", "profile-b", "8");
            driver.default_session_key = Some("browser-a:profile-a:7".to_string());
            (receiver_a, receiver_b)
        };

        let exec_state = state.clone();
        let execution = tokio::spawn(async move {
            execute_page_js(
                &exec_state,
                "return 1",
                SessionSelector::new(Some("browser-a:profile-a:7".to_string()), None, None),
                true,
                Duration::from_secs(5),
                0,
            )
            .await
        });
        let payload = tokio::time::timeout(Duration::from_secs(1), receiver_a.recv())
            .await
            .expect("command should be dispatched")
            .expect("browser-a receiver should remain connected");
        let exec_id = serde_json::from_str::<Value>(&payload)
            .unwrap()
            .get("id")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();

        state.driver.lock().await.default_session_key = Some("browser-b:profile-b:8".to_string());
        let (sender, _receiver) = mpsc::unbounded_channel();
        handle_ws_message(
            WsIncoming::Result {
                id: exec_id,
                result: json!(1),
                new_tabs: None,
            },
            &state,
            sender,
            &mut Vec::new(),
            1,
        )
        .await;

        let result = execution.await.unwrap().unwrap();
        assert_eq!(
            result.get("session_key").and_then(Value::as_str),
            Some("browser-a:profile-a:7")
        );
        assert_eq!(result.get("tab_id").and_then(Value::as_str), Some("7"));
    }

    #[test]
    fn pending_default_session_does_not_match_another_browser_tab() {
        let mut driver = DriverState {
            preferred_default_session_key: Some("browser-a:profile-a:42".to_string()),
            ..DriverState::default()
        };
        assert!(!should_set_default_session(
            &driver,
            "browser-b:profile-b:42"
        ));
        assert!(should_set_default_session(
            &driver,
            "browser-a:profile-a:42"
        ));
        driver.default_session_key = Some("browser-a:profile-a:7".to_string());
        assert!(should_set_default_session(
            &driver,
            "browser-a:profile-a:42"
        ));
    }

    #[test]
    fn request_target_accepts_compatible_fields() {
        assert_eq!(
            resolve_request_target(Some("./demo.html"), None).unwrap(),
            "./demo.html"
        );
        assert_eq!(
            resolve_request_target(None, Some("https://example.com")).unwrap(),
            "https://example.com"
        );
        assert_eq!(
            resolve_request_target(Some("same"), Some("same")).unwrap(),
            "same"
        );
    }

    #[test]
    fn request_target_rejects_missing_and_conflicting_fields() {
        assert_eq!(
            resolve_request_target(None, None).unwrap_err().code,
            "missing_open_target"
        );
        assert_eq!(
            resolve_request_target(Some("a"), Some("b"))
                .unwrap_err()
                .code,
            "ambiguous_open_target"
        );
    }

    #[test]
    fn extension_versions_compare_numerically() {
        assert!(version_at_least("2.1", "2.1"));
        assert!(version_at_least("2.10", "2.1"));
        assert!(version_at_least("2.1.1", "2.1"));
        assert!(!version_at_least("2.0", "2.1"));
        assert!(!version_at_least("unknown", "2.1"));
    }

    #[tokio::test]
    async fn late_ack_without_pending_is_dropped() {
        let state = test_state();
        let (sender, _receiver) = mpsc::unbounded_channel();
        let mut registered = Vec::new();
        handle_ws_message(
            WsIncoming::Ack {
                id: "late-ack".to_string(),
            },
            &state,
            sender,
            &mut registered,
            1,
        )
        .await;

        let driver = state.driver.lock().await;
        assert!(!driver.acked.contains("late-ack"));
    }

    #[tokio::test]
    async fn ack_with_pending_is_tracked() {
        let state = test_state();
        {
            let mut driver = state.driver.lock().await;
            let (tx, _rx) = oneshot::channel();
            driver.pending.insert(
                "exec-1".to_string(),
                crate::protocol::PendingExec {
                    conn_id: 1,
                    delivered_at: None,
                    tx,
                },
            );
        }
        let (sender, _receiver) = mpsc::unbounded_channel();
        let mut registered = Vec::new();
        handle_ws_message(
            WsIncoming::Ack {
                id: "exec-1".to_string(),
            },
            &state,
            sender,
            &mut registered,
            1,
        )
        .await;

        let driver = state.driver.lock().await;
        assert!(driver.acked.contains("exec-1"));
        assert!(driver.pending["exec-1"].delivered_at.is_some());
    }
}
