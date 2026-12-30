//! 局域网 HTTP 服务：内嵌网页静态资源、JSON API、WebSocket 实时快照，以及
//! 支持 HTTP Range 断点续传的文件下载流。
//!
//! 下载路由只接受「内容库条目 ID」：处理器每次都会重新扫描内容库目录，确认该条目
//! 此刻仍是软链接且目标为普通文件，才允许打开目标文件；不存在任何任意路径参数。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query, State as AxState};
use axum::http::header::{self, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, on, post, put, MethodFilter};
use axum::{Json, Router};
use bytes::Bytes;
use futures_util::stream::unfold;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::net::TcpListener;

use crate::model::Transfer;
use crate::state::{
    AppState, BeginError, BeginSegment, InitUpload, UploadChunkError, UploadInitError,
    MAX_UPLOAD_CHUNK,
};
use crate::util;

/// 流式响应的分块大小（128 KiB）。
const CHUNK_SIZE: usize = 128 * 1024;

// ---------------------------------------------------------------------------
// Range 解析
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    /// 起始偏移（含）。
    pub start: u64,
    /// 结束偏移（含）。
    pub end: u64,
}

/// 解析单段 `Range: bytes=start-end | start- | -suffix`。
///
/// - 没有 Range 头 → `Ok(None)`
/// - 语法不受支持（多段、单位不对、end < start、起点越界）→ `Err(())`（调用方返回 416）
pub fn parse_range(header: &str, total: u64) -> Result<Option<ByteRange>, ()> {
    let h = header.trim();
    if h.is_empty() {
        return Ok(None);
    }
    let Some(spec) = h.strip_prefix("bytes=").or_else(|| h.strip_prefix("BYTES=")) else {
        return Err(());
    };
    let spec = spec.trim();
    if spec.is_empty() || spec.contains(',') {
        return Err(());
    }
    let Some((start_s, end_s)) = spec.split_once('-') else {
        return Err(());
    };
    let start_s = start_s.trim();
    let end_s = end_s.trim();

    if start_s.is_empty() {
        // 后缀范围 bytes=-N：最后 N 个字节
        let n: u64 = end_s.parse().map_err(|_| ())?;
        if n == 0 || total == 0 {
            return Err(());
        }
        let start = total.saturating_sub(n);
        return Ok(Some(ByteRange { start, end: total - 1 }));
    }

    let start: u64 = start_s.parse().map_err(|_| ())?;
    if start >= total {
        return Err(());
    }
    let end = if end_s.is_empty() {
        total - 1
    } else {
        let e: u64 = end_s.parse().map_err(|_| ())?;
        if e < start {
            return Err(());
        }
        e.min(total - 1)
    };
    Ok(Some(ByteRange { start, end }))
}

// ---------------------------------------------------------------------------
// 路由
// ---------------------------------------------------------------------------

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/snapshot", get(api_snapshot))
        .route("/api/logs", get(api_logs))
        .route("/api/health", get(api_health))
        .route("/api/library", get(api_library))
        .route("/api/transfers/{id}/cancel", post(api_cancel))
        .route("/api/uploads/init", post(api_upload_init))
        .route("/api/uploads/{id}", get(api_upload_status))
        .route("/api/uploads/{id}/data", put(api_upload_chunk))
        .route("/api/uploads/{id}/cancel", post(api_upload_cancel))
        .route(
            "/d/{id}",
            on(MethodFilter::GET.or(MethodFilter::HEAD), download_handler),
        )
        .route(
            "/d/{id}/{*name}",
            on(MethodFilter::GET.or(MethodFilter::HEAD), download_handler),
        )
        .route("/ws", get(ws_handler))
        .fallback(static_handler)
        .with_state(state)
}

/// 绑定 `0.0.0.0:{port}`（被占用时自动顺延端口，最后退回系统分配），启动 HTTP 服务。
pub async fn serve(
    state: AppState,
    preferred_port: u16,
) -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = bind_listener(preferred_port).await?;
    let addr = listener.local_addr()?;
    state.set_port(addr.port());
    let app = router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    Ok((addr, handle))
}

async fn bind_listener(preferred: u16) -> std::io::Result<TcpListener> {
    let mut candidates: Vec<u16> = Vec::new();
    if preferred != 0 {
        candidates.push(preferred);
        for i in 1..=20u16 {
            if let Some(p) = preferred.checked_add(i) {
                if p != 0 && p < 65535 {
                    candidates.push(p);
                }
            }
        }
    }
    candidates.push(0);
    let mut last_err = None;
    for port in candidates {
        match TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await {
            Ok(listener) => return Ok(listener),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("无法绑定端口")))
}

// ---------------------------------------------------------------------------
// JSON API
// ---------------------------------------------------------------------------

fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    let body = json!({ "error": code, "message": message });
    (status, Json(body)).into_response()
}

async fn api_health(AxState(state): AxState<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "name": state.server_name(),
        "version": env!("CARGO_PKG_VERSION"),
        "port": state.port(),
    }))
}

async fn api_snapshot(AxState(state): AxState<AppState>) -> Json<Value> {
    Json(json!(state.snapshot()))
}

async fn api_library(AxState(state): AxState<AppState>) -> Json<Value> {
    Json(json!(state.refresh_library()))
}

#[derive(Debug, Deserialize)]
struct LogsQuery {
    limit: Option<usize>,
    offset: Option<usize>,
    state: Option<String>,
}

async fn api_logs(
    AxState(state): AxState<AppState>,
    Query(q): Query<LogsQuery>,
) -> Json<Value> {
    let all = state.transfers_all();
    let filter = q.state.as_deref().unwrap_or("").trim().to_ascii_lowercase();
    let filtered: Vec<Transfer> = all
        .into_iter()
        .filter(|t| match filter.as_str() {
            "" | "all" => true,
            "resumable" => t.state.is_resumable(),
            other => t.state.code() == other,
        })
        .collect();
    let total = filtered.len();
    let offset = q.offset.unwrap_or(0).min(total);
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let items: Vec<Transfer> = filtered.into_iter().skip(offset).take(limit).collect();
    Json(json!({
        "total": total,
        "offset": offset,
        "limit": limit,
        "items": items,
    }))
}

async fn api_cancel(
    AxState(state): AxState<AppState>,
    Path(id): Path<String>,
) -> Response {
    match state.mark_cancelled(&id) {
        Ok(t) => Json(json!({ "ok": true, "transfer": t })).into_response(),
        Err(msg) => json_error(StatusCode::NOT_FOUND, "not_found", &msg),
    }
}

fn client_meta(peer: &SocketAddr, headers: &HeaderMap) -> (String, String, String) {
    let user_agent = header_str(headers, "user-agent")
        .unwrap_or("")
        .chars()
        .take(300)
        .collect::<String>();
    let device = util::device_label(&user_agent);
    let client_ip = util::normalize_ip(&peer.ip().to_string());
    (client_ip, user_agent, device)
}

// ---------------------------------------------------------------------------
// 电脑端接收文件：网页上传 → 收件箱（分块、断点续传、实时进度）
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct UploadInitBody {
    name: String,
    size: u64,
}

async fn api_upload_init(
    AxState(state): AxState<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<UploadInitBody>,
) -> Response {
    let (client_ip, user_agent, device) = client_meta(&peer, &headers);
    let req = InitUpload {
        name: body.name,
        size: body.size,
        client_ip,
        user_agent,
        device,
    };
    match state.upload_init(req) {
        Ok(st) => Json(json!(st)).into_response(),
        Err(UploadInitError::Disabled) => json_error(
            StatusCode::FORBIDDEN,
            "uploads_disabled",
            "电脑端已关闭接收文件（收件箱）功能",
        ),
        Err(UploadInitError::InvalidName) => {
            json_error(StatusCode::BAD_REQUEST, "invalid_name", "文件名无效")
        }
        Err(UploadInitError::TooLarge) => json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "文件超过允许的最大大小",
        ),
        Err(UploadInitError::Io(msg)) => {
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "io_error", &msg)
        }
    }
}

async fn api_upload_status(
    AxState(state): AxState<AppState>,
    Path(id): Path<String>,
) -> Response {
    match state.upload_status(&id) {
        Some(st) => Json(json!(st)).into_response(),
        None => json_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "上传会话不存在（可能已完成、已取消或已过期）",
        ),
    }
}

async fn api_upload_cancel(
    AxState(state): AxState<AppState>,
    Path(id): Path<String>,
) -> Response {
    match state.upload_cancel(&id) {
        Ok(t) => Json(json!({ "ok": true, "transfer": t })).into_response(),
        Err(msg) => json_error(StatusCode::NOT_FOUND, "not_found", &msg),
    }
}

#[derive(Debug, Deserialize)]
struct UploadChunkQuery {
    offset: Option<u64>,
}

/// 上传分块的收尾守卫：处理函数没有正常完成分块（连接中断、写入出错）时，
/// 回滚未提交的半块并把传输记为「已中断 · 可续传」/「失败」。
struct UploadGuard {
    state: AppState,
    transfer_id: String,
    generation: u64,
    upload_id: String,
    base: u64,
    sent: Arc<AtomicU64>,
    /// 已交给 `upload_finish_chunk` 接管收尾。
    finished: bool,
    error: Option<String>,
}

impl Drop for UploadGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.state.upload_abort_chunk(
            &self.transfer_id,
            self.generation,
            &self.upload_id,
            self.base,
            self.error.take(),
        );
    }
}

async fn api_upload_chunk(
    AxState(state): AxState<AppState>,
    Path(id): Path<String>,
    Query(q): Query<UploadChunkQuery>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if !state.accept_uploads() {
        return json_error(
            StatusCode::FORBIDDEN,
            "uploads_disabled",
            "电脑端已关闭接收文件（收件箱）功能",
        );
    }
    let Some(offset) = q.offset else {
        return json_error(StatusCode::BAD_REQUEST, "missing_offset", "缺少 offset 参数");
    };
    let Some(len) = header_str(&headers, "content-length").and_then(|s| s.parse::<u64>().ok())
    else {
        return json_error(
            StatusCode::LENGTH_REQUIRED,
            "length_required",
            "上传分块必须提供 Content-Length",
        );
    };
    if len == 0 {
        return json_error(StatusCode::BAD_REQUEST, "empty_chunk", "上传分块不能为空");
    }
    if len > MAX_UPLOAD_CHUNK {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "chunk_too_large",
            "单个上传分块超过大小上限",
        );
    }
    let (client_ip, user_agent, device) = client_meta(&peer, &headers);
    let handle = match state.upload_begin_chunk(&id, offset, len, &client_ip, &device, &user_agent) {
        Ok(h) => h,
        Err(UploadChunkError::NotFound) => {
            return json_error(
                StatusCode::NOT_FOUND,
                "not_found",
                "上传会话不存在（可能已完成、已取消或已过期）",
            );
        }
        Err(UploadChunkError::OffsetMismatch { received }) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "offset_mismatch",
                    "received": received,
                    "message": format!("续传偏移不一致，服务器已接收 {received} 字节"),
                })),
            )
                .into_response();
        }
        Err(UploadChunkError::InvalidRange { size }) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_range",
                &format!("分块范围超出文件大小（共 {size} 字节）"),
            );
        }
        Err(UploadChunkError::Busy) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "busy",
                    "message": "同一上传已有分块在传输中，请稍后重试",
                })),
            )
                .into_response();
        }
        Err(UploadChunkError::Finished(st)) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "finished",
                    "state": st.code(),
                    "message": "该上传已经结束",
                })),
            )
                .into_response();
        }
        Err(UploadChunkError::Io(msg)) => {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "io_error", &msg);
        }
    };

    let mut guard = UploadGuard {
        state: state.clone(),
        transfer_id: handle.transfer_id.clone(),
        generation: handle.generation,
        upload_id: id.clone(),
        base: handle.base,
        sent: Arc::clone(&handle.sent),
        finished: false,
        error: None,
    };
    let part_path = state.upload_part_path(&id);
    let mut file = match tokio::fs::OpenOptions::new().write(true).open(&part_path).await {
        Ok(f) => f,
        Err(e) => {
            guard.error = Some(format!("打开分块文件失败：{e}"));
            drop(guard);
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "io_error", "打开分块文件失败");
        }
    };
    if handle.base > 0 {
        if let Err(e) = file.seek(SeekFrom::Start(handle.base)).await {
            guard.error = Some(format!("定位分块文件失败：{e}"));
            drop(file);
            drop(guard);
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "io_error", "定位分块文件失败");
        }
    }

    let mut stream = body.into_data_stream();
    let mut written: u64 = 0;
    let mut aborted = false;
    let mut io_error: Option<String> = None;
    while let Some(item) = stream.next().await {
        match item {
            Ok(data) => {
                if data.is_empty() {
                    continue;
                }
                if written + data.len() as u64 > len {
                    io_error = Some("上传数据超过 Content-Length".into());
                    break;
                }
                if let Err(e) = file.write_all(&data).await {
                    io_error = Some(format!("写入分块文件失败：{e}"));
                    break;
                }
                written += data.len() as u64;
                guard.sent.fetch_add(data.len() as u64, Ordering::Relaxed);
            }
            Err(_) => {
                // 客户端暂停 / 断线：连接层报错，分块作废但保留断点
                aborted = true;
                break;
            }
        }
    }
    if written < len && io_error.is_none() {
        aborted = true;
    }
    if io_error.is_none() {
        if let Err(e) = file.flush().await {
            io_error = Some(format!("刷新分块文件失败：{e}"));
        }
    }
    drop(file);

    if let Some(msg) = io_error {
        guard.error = Some(msg.clone());
        drop(guard);
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "io_error", &msg);
    }
    if aborted {
        drop(guard);
        return json_error(
            StatusCode::BAD_REQUEST,
            "upload_aborted",
            "上传连接中断，已保留断点",
        );
    }

    guard.finished = true;
    let end_offset = handle.base + len;
    match state.upload_finish_chunk(&handle.transfer_id, handle.generation, &id, end_offset) {
        Ok(st) => Json(json!(st)).into_response(),
        Err(msg) => json_error(StatusCode::CONFLICT, "upload_conflict", &msg),
    }
}

// ---------------------------------------------------------------------------
// 下载（HTTP Range + 断点续传 + 实时进度）
// ---------------------------------------------------------------------------

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn content_disposition(name: &str) -> String {
    let fallback = util::ascii_fallback_name(name);
    let encoded = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC)
        .to_string();
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

fn range_not_satisfiable(total: u64) -> Response {
    let mut resp = json_error(
        StatusCode::RANGE_NOT_SATISFIABLE,
        "range_not_satisfiable",
        "请求的 Range 超出文件范围",
    );
    if let Ok(v) = HeaderValue::from_str(&format!("bytes */{total}")) {
        resp.headers_mut().insert(header::CONTENT_RANGE, v);
    }
    resp
}

struct SegmentGuard {
    state: AppState,
    transfer_id: String,
    generation: u64,
    sent: Arc<AtomicU64>,
    /// 流被完整读完（下一次 poll 时 remaining == 0）。
    completed: bool,
    /// 读取源文件出错时的原因；None 表示客户端断开 / 暂停 / 取消。
    error: Option<String>,
}

impl SegmentGuard {
    fn mark_completed(&mut self) {
        self.completed = true;
    }

    fn fail(&mut self, msg: String) {
        self.error = Some(msg);
    }
}

impl Drop for SegmentGuard {
    fn drop(&mut self) {
        self.state
            .finish_segment(&self.transfer_id, self.generation, self.completed, self.error.take());
    }
}

struct StreamState {
    file: tokio::fs::File,
    remaining: u64,
    guard: SegmentGuard,
}

async fn download_handler(
    AxState(state): AxState<AppState>,
    Path(params): Path<HashMap<String, String>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let id = params.get("id").cloned().unwrap_or_default();
    if !util::is_valid_id(&id) {
        return json_error(StatusCode::NOT_FOUND, "not_found", "文件不存在");
    }
    // 每次都重新扫描内容库：只有目录里此刻仍为软链接的条目才能被传输。
    let Some(item) = state.find_item_fresh(&id) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "文件不存在，或已被移出内容库",
        );
    };
    let mut file = match tokio::fs::File::open(&item.target_path).await {
        Ok(f) => f,
        Err(_) => {
            return json_error(
                StatusCode::NOT_FOUND,
                "not_found",
                "目标文件无法打开（可能已被移动或删除）",
            );
        }
    };
    let meta = match file.metadata().await {
        Ok(m) => m,
        Err(_) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "io_error",
                "无法读取目标文件信息",
            );
        }
    };
    if !meta.is_file() {
        return json_error(StatusCode::NOT_FOUND, "not_found", "目标不是普通文件");
    }
    let total = meta.len();
    let modified_at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let version = format!("{total}-{modified_at}");
    let etag = format!("\"{version}\"");

    // If-Range：与当前 ETag 不一致时忽略 Range，返回完整文件（RFC 9110）。
    let if_range = header_str(&headers, "if-range");
    let range_allowed = match if_range {
        Some(v) => v.trim_matches('"') == version,
        None => true,
    };
    let range = if range_allowed {
        match header_str(&headers, "range") {
            None => None,
            Some(h) => match parse_range(h, total) {
                Ok(r) => r,
                Err(()) => return range_not_satisfiable(total),
            },
        }
    } else {
        None
    };

    let (status, start, end) = match range {
        Some(r) => (StatusCode::PARTIAL_CONTENT, r.start, r.end),
        None => (StatusCode::OK, 0, total.saturating_sub(1)),
    };
    let len = if total == 0 { 0 } else { end - start + 1 };
    let is_head = method == Method::HEAD;

    let session = header_str(&headers, "x-linkdrop-session")
        .map(|s| s.chars().take(128).collect::<String>());
    let version_header = header_str(&headers, "x-linkdrop-version")
        .map(|s| s.chars().take(64).collect::<String>());
    let user_agent = header_str(&headers, "user-agent")
        .unwrap_or("")
        .chars()
        .take(300)
        .collect::<String>();
    let device = util::device_label(&user_agent);
    let client_ip = util::normalize_ip(&peer.ip().to_string());
    let mode = if session.is_some() {
        "web"
    } else if user_agent.starts_with("Mozilla") {
        "browser"
    } else {
        "api"
    };

    let mut handle = None;
    if !is_head {
        let req = BeginSegment {
            item_id: item.id.clone(),
            file_name: item.name.clone(),
            total,
            start,
            session,
            version_header,
            current_version: version.clone(),
            client_ip,
            user_agent,
            device,
            mode: mode.to_string(),
        };
        match state.begin_segment(req) {
            Ok(h) => handle = Some(h),
            Err(BeginError::VersionMismatch) => {
                return json_error(
                    StatusCode::CONFLICT,
                    "version_mismatch",
                    "文件在断点续传期间发生了变化，请重新开始下载",
                );
            }
        }
    }

    // 组装响应头
    let mut builder = Response::builder().status(status);
    {
        let hdr = builder.headers_mut().expect("response builder has headers");
        hdr.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(util::mime_for_ext(&item.ext))
                .unwrap_or(HeaderValue::from_static("application/octet-stream")),
        );
        hdr.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&len.to_string()).unwrap_or(HeaderValue::from_static("0")),
        );
        hdr.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        hdr.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&content_disposition(&item.name))
                .unwrap_or(HeaderValue::from_static("attachment")),
        );
        hdr.insert(
            header::ETAG,
            HeaderValue::from_str(&etag).unwrap_or(HeaderValue::from_static("\"0\"")),
        );
        hdr.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        hdr.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        hdr.insert(
            "x-linkdrop-version",
            HeaderValue::from_str(&version).unwrap_or(HeaderValue::from_static("0")),
        );
        if let Some(r) = range {
            hdr.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {}-{}/{}", r.start, r.end, total))
                    .unwrap_or(HeaderValue::from_static("bytes 0-0/0")),
            );
        }
        if let Some(h) = &handle {
            hdr.insert(
                "x-transfer-id",
                HeaderValue::from_str(&h.transfer_id).unwrap_or(HeaderValue::from_static("")),
            );
        }
    }

    if is_head {
        return builder.body(Body::empty()).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let handle = handle.expect("GET request always began a segment");
    if start > 0 {
        if let Err(e) = file.seek(SeekFrom::Start(start)).await {
            // 让守卫在 Drop 时把这次分段标记为失败（读取源文件失败）。
            let guard = SegmentGuard {
                state: state.clone(),
                transfer_id: handle.transfer_id,
                generation: handle.generation,
                sent: handle.sent,
                completed: false,
                error: Some(format!("定位源文件失败：{e}")),
            };
            drop(guard);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "io_error",
                "定位源文件失败",
            );
        }
    }

    let mut guard = SegmentGuard {
        state: state.clone(),
        transfer_id: handle.transfer_id,
        generation: handle.generation,
        sent: Arc::clone(&handle.sent),
        completed: false,
        error: None,
    };
    if len == 0 {
        // 空文件（或 0 字节分段）：没有字节可产出，Stream 的 unfold 永远不会被 poll，
        // 这里直接标记完成，保证 Drop 时记为 Completed 而不是 Interrupted。
        guard.mark_completed();
    }
    let stream_state = StreamState {
        file,
        remaining: len,
        guard,
    };
    let stream = unfold(stream_state, |mut st| async move {
        if st.remaining == 0 {
            return None;
        }
        let want = CHUNK_SIZE.min(st.remaining as usize);
        let mut buf = vec![0u8; want];
        match st.file.read(&mut buf).await {
            Ok(0) => {
                st.guard.fail("源文件提前结束（可能已被修改或截断）".into());
                None
            }
            Ok(n) => {
                buf.truncate(n);
                st.guard.sent.fetch_add(n as u64, Ordering::Relaxed);
                st.remaining -= n as u64;
                if st.remaining == 0 {
                    // 已产出 Content-Length 承诺的全部字节：HTTP 栈读到等长后会直接结束响应，
                    // 不会再向流要下一块，因此在这里就标记完成，守卫 Drop 时记为 Completed。
                    // （客户端中途断开导致 remaining > 0 时仍会被记为 Interrupted，可续传）
                    st.guard.mark_completed();
                }
                Some((Ok::<Bytes, std::io::Error>(Bytes::from(buf)), st))
            }
            Err(e) => {
                st.guard.fail(format!("读取源文件失败：{e}"));
                None
            }
        }
    });

    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

// ---------------------------------------------------------------------------
// WebSocket 实时快照
// ---------------------------------------------------------------------------

async fn ws_handler(
    ws: WebSocketUpgrade,
    AxState(state): AxState<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let user_agent = header_str(&headers, "user-agent")
        .unwrap_or("")
        .chars()
        .take(300)
        .collect::<String>();
    let ip = util::normalize_ip(&peer.ip().to_string());
    let device = util::device_label(&user_agent);
    ws.on_upgrade(move |socket| ws_client(socket, state, ip, user_agent, device))
}

async fn ws_client(
    mut socket: WebSocket,
    state: AppState,
    ip: String,
    user_agent: String,
    device: String,
) {
    let conn_id = state.add_client(ip, user_agent, device);
    let mut ticker = tokio::time::interval(Duration::from_millis(500));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            msg = socket.recv() => {
                match msg {
                    None => break,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) => break,
                    Some(Ok(Message::Text(text))) => {
                        if text.as_str() == "ping" {
                            if socket.send(Message::Text("pong".into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            _ = ticker.tick() => {
                state.touch_client(&conn_id);
                let snapshot = state.snapshot();
                match serde_json::to_string(&snapshot) {
                    Ok(text) => {
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => {}
                }
            }
        }
    }
    state.remove_client(&conn_id);
}

// ---------------------------------------------------------------------------
// 静态资源（Vite 构建产物内嵌）
// ---------------------------------------------------------------------------

async fn static_handler(method: Method, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path == "ws" || path.starts_with("api/") || path == "d" || path.starts_with("d/") {
        return json_error(StatusCode::NOT_FOUND, "not_found", "接口不存在");
    }
    if method != Method::GET && method != Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed").into_response();
    }
    let lookup_path = if path.is_empty() { "index.html" } else { path };
    if let Some(asset) = crate::web::lookup(lookup_path) {
        return embedded_response(asset, method == Method::HEAD);
    }
    // 没有扩展名的路径回退到单页应用入口
    if !path.contains('.') {
        if let Some(asset) = crate::web::lookup("index.html") {
            return embedded_response(asset, method == Method::HEAD);
        }
    }
    // 网页资源尚未构建时的占位页
    let html = "<!doctype html><meta charset=\"utf-8\"><title>LinkDrop</title><body style=\"font-family:system-ui;background:#0b1220;color:#e7eefc;padding:40px\"><h1>链传 LinkDrop</h1><p>网页资源尚未构建：请先在 web/ 目录执行 <code>npm run build</code> 后重新编译。</p></body>";
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
}

fn embedded_response(asset: &'static crate::web::EmbeddedAsset, head_only: bool) -> Response {
    let mut builder = Response::builder().status(StatusCode::OK);
    {
        let hdr = builder.headers_mut().expect("response builder has headers");
        hdr.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(asset.content_type)
                .unwrap_or(HeaderValue::from_static("application/octet-stream")),
        );
        hdr.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&asset.bytes.len().to_string())
                .unwrap_or(HeaderValue::from_static("0")),
        );
        let cache = if asset.path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        hdr.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    let body = if head_only {
        Body::empty()
    } else {
        Body::from(asset.bytes)
    };
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TransferState;
    use crate::state::UPLOAD_IDLE_SWEEP_MS;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU32;

    static COUNTER: AtomicU32 = AtomicU32::new(1);

    #[test]
    fn range_parsing() {
        assert_eq!(parse_range("", 100).unwrap(), None);
        assert_eq!(parse_range("bytes=0-", 100).unwrap(), Some(ByteRange { start: 0, end: 99 }));
        assert_eq!(parse_range("bytes=10-19", 100).unwrap(), Some(ByteRange { start: 10, end: 19 }));
        assert_eq!(parse_range("bytes=50-500", 100).unwrap(), Some(ByteRange { start: 50, end: 99 }));
        assert_eq!(parse_range("bytes=-10", 100).unwrap(), Some(ByteRange { start: 90, end: 99 }));
        assert_eq!(parse_range("bytes=-500", 100).unwrap(), Some(ByteRange { start: 0, end: 99 }));
        assert!(parse_range("bytes=100-", 100).is_err(), "起点越界 → 416");
        assert!(parse_range("bytes=20-10", 100).is_err(), "end < start → 416");
        assert!(parse_range("bytes=0-1,5-9", 100).is_err(), "多段不支持");
        assert!(parse_range("items=0-5", 100).is_err());
        assert!(parse_range("bytes=-0", 100).is_err());
        assert!(parse_range("bytes=0-", 0).is_err(), "空文件上的 Range 不可满足");
    }

    fn temp_base(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".runtime")
            .join("test-tmp")
            .join(format!("srv-{tag}-{}-{n}", util::now_ms()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    struct RawResponse {
        status: u16,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    fn http_request(
        port: u16,
        method: &str,
        path: &str,
        extra: &[(&str, &str)],
    ) -> RawResponse {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
        for (k, v) in extra {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).unwrap();
        let split = buf.windows(4).position(|w| w == b"\r\n\r\n").expect("response has headers");
        let head = String::from_utf8_lossy(&buf[..split]).to_string();
        let body = buf[split + 4..].to_vec();
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        RawResponse { status, headers, body }
    }

    fn http_request_body(
        port: u16,
        method: &str,
        path: &str,
        extra: &[(&str, &str)],
        body: &[u8],
    ) -> RawResponse {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (k, v) in extra {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).unwrap();
        let split = buf.windows(4).position(|w| w == b"\r\n\r\n").expect("response has headers");
        let head = String::from_utf8_lossy(&buf[..split]).to_string();
        let body = buf[split + 4..].to_vec();
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        RawResponse { status, headers, body }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn http_download_supports_range_resume_cancel_and_logs() {
        let base = temp_base("download");
        let data_dir = base.join("data");
        let lib_dir = data_dir.join("library");
        std::fs::create_dir_all(&lib_dir).unwrap();
        // 真实文件放在内容库之外
        let src_dir = base.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let src = src_dir.join("数据.bin");
        let content: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &content).unwrap();

        // 1) 内容库目录里的普通文件绝对不能被当作可传输条目
        let link_path = lib_dir.join("数据.bin");
        std::fs::copy(&src, &link_path).unwrap();
        let state = AppState::new(data_dir.clone(), 0);
        let (_addr, handle) = serve(state.clone(), 0).await.unwrap();
        let port = state.port();
        let plain = state.refresh_library();
        assert!(plain.items.is_empty(), "普通文件不能进入内容库");
        assert_eq!(plain.ignored, 1);

        // 2) 尝试创建真正的软链接；受限环境（无管理员/开发者模式）下注入测试条目，
        //    以便同样完整地验证 Range / 断点续传 / 日志管线。
        std::fs::remove_file(&link_path).unwrap();
        let can_link = crate::symlink::create_file_symlink(&link_path, &src).is_ok();
        let item = if can_link {
            let view = state.refresh_library();
            assert_eq!(view.items.len(), 1);
            assert_eq!(view.ignored, 0);
            view.items[0].clone()
        } else {
            eprintln!("提示：当前会话无法创建软链接，改用注入条目测试 HTTP 下载管线");
            let meta = std::fs::metadata(&src).unwrap();
            let size = meta.len();
            let modified_at = meta
                .modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64;
            let item = crate::model::LibraryItem {
                id: util::item_id("数据.bin"),
                name: "数据.bin".into(),
                size,
                modified_at,
                added_at: util::now_ms(),
                target_path: util::display_path(&std::fs::canonicalize(&src).unwrap()),
                version: format!("{size}-{modified_at}"),
                ext: "bin".into(),
            };
            state.inject_test_item(item.clone());
            item
        };
        let path = format!("/d/{}", item.id);

        // 1) HEAD：只返回头，不产生传输记录
        let head = http_request(port, "HEAD", &path, &[]);
        assert_eq!(head.status, 200);
        assert_eq!(head.headers.get("accept-ranges").map(String::as_str), Some("bytes"));
        assert_eq!(head.headers.get("content-length").map(String::as_str), Some("100000"));
        assert!(head.headers.get("content-disposition").unwrap().contains("filename*=UTF-8''"));
        assert!(state.transfers_all().is_empty());

        // 2) 完整 GET：200 + 内容一致
        let full = http_request(port, "GET", &path, &[]);
        assert_eq!(full.status, 200);
        assert_eq!(full.body, content);
        let tid_full = full.headers.get("x-transfer-id").unwrap().clone();
        let t = state.transfer_by_id(&tid_full).unwrap();
        assert_eq!(t.state, TransferState::Completed);
        assert_eq!(t.transferred, 100_000);

        // 3) 页内断点续传：同一 session 分两段拉取 → 合并为一条 Completed 记录
        let hdr1 = [("x-linkdrop-session", "sess-test"), ("user-agent", "Mozilla/5.0 Chrome/131")];
        let part1 = http_request(port, "GET", &path, &hdr1);
        assert_eq!(part1.status, 200);
        let _tid = part1.headers.get("x-transfer-id").unwrap().clone();
        assert_ne!(_tid, tid_full, "不同会话应是独立的传输记录");
        // 模拟中途断开：完整响应结束后，用另一会话从 0 拉到 40000 再续传剩余部分。
        let hdr_a = [("x-linkdrop-session", "sess-two"), ("range", "bytes=0-39999")];
        let a = http_request(port, "GET", &path, &hdr_a);
        assert_eq!(a.status, 206);
        assert_eq!(a.body.len(), 40_000);
        assert_eq!(a.headers.get("content-range").map(String::as_str), Some("bytes 0-39999/100000"));
        let tid2 = a.headers.get("x-transfer-id").unwrap().clone();
        let t2 = state.transfer_by_id(&tid2).unwrap();
        assert_eq!(t2.state, TransferState::Interrupted, "只请求部分 Range 后等待后续分段");
        assert_eq!(t2.transferred, 40_000);

        let hdr_b = [
            ("x-linkdrop-session", "sess-two"),
            ("range", "bytes=40000-"),
            ("x-linkdrop-version", item.version.as_str()),
            ("user-agent", "Mozilla/5.0 Chrome/131"),
        ];
        let b = http_request(port, "GET", &path, &hdr_b);
        assert_eq!(b.status, 206);
        assert_eq!(b.headers.get("x-transfer-id").map(String::as_str), Some(tid2.as_str()));
        assert_eq!(b.body, content[40_000..]);
        let t2 = state.transfer_by_id(&tid2).unwrap();
        assert_eq!(t2.state, TransferState::Completed);
        assert_eq!(t2.transferred, 100_000);
        assert_eq!(t2.segments, 2);
        assert_eq!(t2.resumed_count, 1);
        assert_eq!(t2.resumed_from, 40_000);

        // 4) 越界 Range → 416
        let bad = http_request(port, "GET", &path, &[("range", "bytes=999999-")]);
        assert_eq!(bad.status, 416);
        assert_eq!(bad.headers.get("content-range").map(String::as_str), Some("bytes */100000"));

        // 5) 版本不一致的续传 → 409
        let stale = http_request(
            port,
            "GET",
            &path,
            &[("x-linkdrop-session", "sess-two"), ("range", "bytes=0-"), ("x-linkdrop-version", "1-1")],
        );
        assert_eq!(stale.status, 409);

        // 6) 取消接口 + 日志接口
        let logs = http_request(port, "GET", "/api/logs?limit=50", &[]);
        assert_eq!(logs.status, 200);
        let logs_json: Value = serde_json::from_slice(&logs.body).unwrap();
        assert!(logs_json["total"].as_u64().unwrap() >= 3);
        let cancel = http_request(port, "POST", &format!("/api/transfers/{tid2}/cancel"), &[("content-length", "0")]);
        assert_eq!(cancel.status, 200);

        // 7) 未知 ID / 路径穿越 → 404
        assert_eq!(http_request(port, "GET", "/d/0123456789abcdef", &[]).status, 404);
        assert_eq!(http_request(port, "GET", "/d/../../secret", &[]).status, 404);
        assert_eq!(http_request(port, "GET", "/d/..%2F..%2Fsecret", &[]).status, 404);

        // 8) 快照包含在线状态字段
        let snap = http_request(port, "GET", "/api/snapshot", &[]);
        let snap_json: Value = serde_json::from_slice(&snap.body).unwrap();
        assert_eq!(
            snap_json["library"]["items"].as_array().unwrap().len(),
            if can_link { 1 } else { 0 }
        );
        assert_eq!(
            snap_json["server"]["symlink_ok"].as_bool(),
            Some(state.symlink_ok())
        );
        assert!(snap_json["stats"]["completed_count"].as_u64().unwrap() >= 2);

        handle.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    fn parse_json(body: &[u8]) -> Value {
        serde_json::from_slice(body).unwrap_or(Value::Null)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn http_upload_receives_resumable_chunks_into_inbox() {
        let base = temp_base("upload");
        let data_dir = base.join("data");
        let state = AppState::new(data_dir.clone(), 0);
        let (_addr, handle) = serve(state.clone(), 0).await.unwrap();
        let port = state.port();
        let content: Vec<u8> = (0..100_000u32).map(|i| (i % 239) as u8).collect();
        let json_hdr = [("content-type", "application/json"), ("user-agent", "Mozilla/5.0 Chrome/131")];

        // 1) 初始化上传：路径部分被剥掉，只留安全文件名
        let init_body = json!({"name": "../../测试 数据.bin", "size": content.len()}).to_string();
        let init = http_request_body(port, "POST", "/api/uploads/init", &json_hdr, init_body.as_bytes());
        assert_eq!(init.status, 200, "init: {}", String::from_utf8_lossy(&init.body));
        let init_json = parse_json(&init.body);
        let upload_id = init_json["upload_id"].as_str().unwrap().to_string();
        let transfer_id = init_json["transfer_id"].as_str().unwrap().to_string();
        assert_eq!(init_json["name"].as_str(), Some("测试 数据.bin"));
        assert_eq!(init_json["state"].as_str(), Some("active"));
        assert_eq!(init_json["completed"].as_bool(), Some(false));
        let t = state.transfer_by_id(&transfer_id).unwrap();
        assert_eq!(t.direction, "receive");
        assert!(t.is_receive());
        assert_eq!(t.mode, "upload");
        assert_eq!(t.total_size, 100_000);

        // 2) 第 1 块：0..40000
        let put_path = format!("/api/uploads/{upload_id}/data");
        let path1 = format!("{put_path}?offset=0");
        let r1 = http_request_body(port, "PUT", &path1, &json_hdr, &content[..40_000]);
        assert_eq!(r1.status, 200, "chunk1: {}", String::from_utf8_lossy(&r1.body));
        let j1 = parse_json(&r1.body);
        assert_eq!(j1["received"].as_u64(), Some(40_000));
        assert_eq!(j1["state"].as_str(), Some("active"));
        let t = state.transfer_by_id(&transfer_id).unwrap();
        assert_eq!(t.state, TransferState::Active);
        assert_eq!(t.transferred, 40_000);
        assert_eq!(t.segments, 1);

        // 3) 第 2 块只写了一半就断开：半块作废，断点保留在 40000
        {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let head = format!(
                "PUT {put_path}?offset=40000 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\
                 Content-Type: application/octet-stream\r\nContent-Length: 30000\r\n\r\n"
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&content[40_000..50_000]).unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            let mut buf = Vec::new();
            let _ = stream.read_to_end(&mut buf);
        }
        let mut t = state.transfer_by_id(&transfer_id).unwrap();
        for _ in 0..50 {
            t = state.transfer_by_id(&transfer_id).unwrap();
            if t.state != TransferState::Active {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert_eq!(t.state, TransferState::Interrupted, "半块中断后应记为可续传");
        assert_eq!(t.transferred, 40_000);
        let part_len = std::fs::metadata(state.upload_part_path(&upload_id)).unwrap().len();
        assert_eq!(part_len, 40_000, "未提交的半块应被截掉");

        // 4) 偏移不一致 → 409 offset_mismatch，并告知服务器真实进度
        let wrong = http_request_body(port, "PUT", &path1, &json_hdr, &content[..100]);
        assert_eq!(wrong.status, 409);
        let wj = parse_json(&wrong.body);
        assert_eq!(wj["error"].as_str(), Some("offset_mismatch"));
        assert_eq!(wj["received"].as_u64(), Some(40_000));

        // 5) 状态查询
        let st = http_request(port, "GET", &format!("/api/uploads/{upload_id}"), &[]);
        assert_eq!(st.status, 200);
        let sj = parse_json(&st.body);
        assert_eq!(sj["received"].as_u64(), Some(40_000));
        assert_eq!(sj["state"].as_str(), Some("interrupted"));
        assert_eq!(sj["name"].as_str(), Some("测试 数据.bin"));

        // 6) 从 40000 续传剩余部分 → 完成并保存到收件箱
        let resume_path = format!("{put_path}?offset=40000");
        let r2 = http_request_body(port, "PUT", &resume_path, &json_hdr, &content[40_000..]);
        assert_eq!(r2.status, 200, "chunk2: {}", String::from_utf8_lossy(&r2.body));
        let j2 = parse_json(&r2.body);
        assert_eq!(j2["completed"].as_bool(), Some(true));
        assert_eq!(j2["state"].as_str(), Some("completed"));
        assert_eq!(j2["name"].as_str(), Some("测试 数据.bin"));
        assert_eq!(j2["received"].as_u64(), Some(100_000));
        let t = state.transfer_by_id(&transfer_id).unwrap();
        assert_eq!(t.state, TransferState::Completed);
        assert_eq!(t.transferred, 100_000);
        assert_eq!(t.resumed_count, 1);
        assert_eq!(t.resumed_from, 40_000);
        assert_eq!(t.segments, 3);
        let saved = data_dir.join("inbox").join("测试 数据.bin");
        assert_eq!(std::fs::read(&saved).unwrap(), content, "收件箱文件内容应与上传一致");
        assert!(!state.upload_part_path(&upload_id).exists(), "完成后应清理分块文件");

        // 7) 同名文件再次上传 → 自动改名，不覆盖已有文件
        let init2 = http_request_body(
            port,
            "POST",
            "/api/uploads/init",
            &json_hdr,
            json!({"name": "测试 数据.bin", "size": 3}).to_string().as_bytes(),
        );
        let ij2 = parse_json(&init2.body);
        let up2 = ij2["upload_id"].as_str().unwrap().to_string();
        let r3 = http_request_body(
            port,
            "PUT",
            &format!("/api/uploads/{up2}/data?offset=0"),
            &json_hdr,
            b"abc",
        );
        let j3 = parse_json(&r3.body);
        assert_eq!(j3["completed"].as_bool(), Some(true));
        assert_eq!(j3["name"].as_str(), Some("测试 数据 (2).bin"));
        assert_eq!(std::fs::read(data_dir.join("inbox").join("测试 数据 (2).bin")).unwrap(), b"abc");

        // 8) 空文件：init 即完成
        let init_empty = http_request_body(
            port,
            "POST",
            "/api/uploads/init",
            &json_hdr,
            json!({"name": "empty.txt", "size": 0}).to_string().as_bytes(),
        );
        let ej = parse_json(&init_empty.body);
        assert_eq!(ej["completed"].as_bool(), Some(true));
        assert_eq!(std::fs::metadata(data_dir.join("inbox").join("empty.txt")).unwrap().len(), 0);

        // 9) 取消：清理分块文件，状态记为已取消，后续分块被拒绝
        let init3 = http_request_body(
            port,
            "POST",
            "/api/uploads/init",
            &json_hdr,
            json!({"name": "cancel-me.bin", "size": 5000}).to_string().as_bytes(),
        );
        let cj = parse_json(&init3.body);
        let up3 = cj["upload_id"].as_str().unwrap().to_string();
        let tid3 = cj["transfer_id"].as_str().unwrap().to_string();
        let c1 = http_request_body(
            port,
            "PUT",
            &format!("/api/uploads/{up3}/data?offset=0"),
            &json_hdr,
            &[7u8; 1000],
        );
        assert_eq!(c1.status, 200);
        let cancel = http_request(
            port,
            "POST",
            &format!("/api/uploads/{up3}/cancel"),
            &[("content-length", "0")],
        );
        assert_eq!(cancel.status, 200);
        assert_eq!(state.transfer_by_id(&tid3).unwrap().state, TransferState::Cancelled);
        assert!(!state.upload_part_path(&up3).exists());
        assert!(!data_dir.join("uploads").join(format!("{up3}.json")).exists());
        let after_cancel = http_request_body(
            port,
            "PUT",
            &format!("/api/uploads/{up3}/data?offset=1000"),
            &json_hdr,
            &[7u8; 100],
        );
        assert_eq!(after_cancel.status, 409);
        let st3 = http_request(port, "GET", &format!("/api/uploads/{up3}"), &[]);
        assert_eq!(parse_json(&st3.body)["state"].as_str(), Some("cancelled"));

        // 10) 关闭接收开关后拒绝新上传
        state.set_accept_uploads(false);
        let denied = http_request_body(
            port,
            "POST",
            "/api/uploads/init",
            &json_hdr,
            json!({"name": "x.bin", "size": 10}).to_string().as_bytes(),
        );
        assert_eq!(denied.status, 403);
        assert_eq!(parse_json(&denied.body)["error"].as_str(), Some("uploads_disabled"));
        state.set_accept_uploads(true);

        // 11) 快照 / 日志 / 收件箱
        let snap = http_request(port, "GET", "/api/snapshot", &[]);
        let snap_json = parse_json(&snap.body);
        assert_eq!(snap_json["server"]["accept_uploads"].as_bool(), Some(true));
        assert_eq!(snap_json["stats"]["received_count"].as_u64(), Some(3), "两次同名上传 + 空文件");
        assert_eq!(snap_json["stats"]["inbox_count"].as_u64(), Some(3));
        assert_eq!(snap_json["stats"]["inbox_bytes"].as_u64(), Some(100_000 + 3));
        assert_eq!(snap_json["inbox"]["items"].as_array().unwrap().len(), 3);
        let logs = parse_json(&http_request(port, "GET", "/api/logs?limit=50", &[]).body);
        let items = logs["items"].as_array().unwrap();
        assert!(items.iter().any(|t| t["direction"] == "receive" && t["state"] == "completed"));
        let jsonl = std::fs::read_to_string(state.events_path()).unwrap();
        assert!(jsonl.lines().any(|l| {
            let v: Value = serde_json::from_str(l).unwrap_or(Value::Null);
            v["direction"] == "receive" && v["action"] == "resume" && v["file_name"] == "测试 数据.bin"
        }));
        let human = std::fs::read_to_string(state.human_log_path()).unwrap();
        assert!(human.contains("[接收]"), "人类可读日志应标注接收方向");

        // 12) 从收件箱删除（只删普通文件，且不能越权）
        let inbox_item = snap_json["inbox"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "empty.txt")
            .unwrap();
        let removed = state.remove_inbox_item(inbox_item["id"].as_str().unwrap()).unwrap();
        assert_eq!(removed, "empty.txt");
        assert!(!data_dir.join("inbox").join("empty.txt").exists());
        assert!(state.remove_inbox_item("../../secret").is_err());

        handle.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upload_pause_at_chunk_boundary_becomes_resumable() {
        let base = temp_base("upload-pause");
        let data_dir = base.join("data");
        let state = AppState::new(data_dir.clone(), 0);
        let (_addr, handle) = serve(state.clone(), 0).await.unwrap();
        let port = state.port();
        let content: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        let json_hdr = [("content-type", "application/json")];
        let init = http_request_body(
            port,
            "POST",
            "/api/uploads/init",
            &json_hdr,
            json!({"name": "暂停边界.bin", "size": content.len()}).to_string().as_bytes(),
        );
        let ij = parse_json(&init.body);
        let upload_id = ij["upload_id"].as_str().unwrap().to_string();
        let transfer_id = ij["transfer_id"].as_str().unwrap().to_string();

        // 第 1 块完整提交后暂停（模拟用户在分块边界点暂停 / 关闭页面 / 断网）
        let r1 = http_request_body(
            port,
            "PUT",
            &format!("/api/uploads/{upload_id}/data?offset=0"),
            &json_hdr,
            &content[..30_000],
        );
        assert_eq!(r1.status, 200, "chunk1: {}", String::from_utf8_lossy(&r1.body));
        assert_eq!(state.transfer_by_id(&transfer_id).unwrap().state, TransferState::Active);

        // 空闲超过阈值后查询状态：从「传输中」归为「已中断 · 可续传」，.part 仍停在已提交进度
        std::thread::sleep(Duration::from_millis(500));
        let st = http_request(port, "GET", &format!("/api/uploads/{upload_id}"), &[]);
        let sj = parse_json(&st.body);
        assert_eq!(sj["state"].as_str(), Some("interrupted"), "分块边界暂停后应归为可续传: {sj}");
        assert_eq!(sj["received"].as_u64(), Some(30_000));
        let t = state.transfer_by_id(&transfer_id).unwrap();
        assert_eq!(t.state, TransferState::Interrupted);
        assert_eq!(std::fs::metadata(state.upload_part_path(&upload_id)).unwrap().len(), 30_000);

        // 续传剩余部分：resumed_count 自增、resumed_from 正确，完成后落盘收件箱
        let r2 = http_request_body(
            port,
            "PUT",
            &format!("/api/uploads/{upload_id}/data?offset=30000"),
            &json_hdr,
            &content[30_000..],
        );
        assert_eq!(r2.status, 200, "chunk2: {}", String::from_utf8_lossy(&r2.body));
        assert_eq!(parse_json(&r2.body)["completed"].as_bool(), Some(true));
        let t = state.transfer_by_id(&transfer_id).unwrap();
        assert_eq!(t.state, TransferState::Completed);
        assert_eq!(t.resumed_count, 1);
        assert_eq!(t.resumed_from, 30_000);
        assert_eq!(std::fs::read(data_dir.join("inbox").join("暂停边界.bin")).unwrap(), content);
        let jsonl = std::fs::read_to_string(state.events_path()).unwrap();
        assert!(jsonl.lines().any(|l| {
            let v: Value = serde_json::from_str(l).unwrap_or(Value::Null);
            v["action"] == "interrupted" && v["file_name"] == "暂停边界.bin" && v["direction"] == "receive"
        }));

        handle.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upload_idle_sweep_marks_interrupted_in_snapshot() {
        let base = temp_base("upload-sweep");
        let data_dir = base.join("data");
        let state = AppState::new(data_dir.clone(), 0);
        let init = state
            .upload_init(InitUpload {
                name: "孤儿边界.bin".into(),
                size: 1000,
                client_ip: "127.0.0.1".into(),
                device: "test".into(),
                user_agent: "test".into(),
            })
            .unwrap();
        // 模拟「分块已提交、客户端随即消失（关页 / 断网）」：记录停在 active 且没有在途分块
        let h = state
            .upload_begin_chunk(&init.upload_id, 0, 400, "127.0.0.1", "test", "test")
            .unwrap();
        let st = state
            .upload_finish_chunk(&h.transfer_id, h.generation, &init.upload_id, 400)
            .unwrap();
        assert_eq!(st.state, TransferState::Active);
        assert_eq!(state.transfer_by_id(&init.transfer_id).unwrap().state, TransferState::Active);

        tokio::time::sleep(Duration::from_millis((UPLOAD_IDLE_SWEEP_MS as u64) + 250)).await;
        let snap = state.snapshot();
        let t = state.transfer_by_id(&init.transfer_id).unwrap();
        assert_eq!(t.state, TransferState::Interrupted, "空闲超时后快照采样应归为可续传");
        assert_eq!(snap.stats.active_count, 0);
        assert_eq!(snap.stats.interrupted_count, 1);
        let _ = std::fs::remove_dir_all(&base);
    }
}