//! 运行时状态：内容库缓存、传输会话（含实时速度 / 断点续传合并）、在线客户端、
//! 传输历史与日志文件持久化。
//!
//! 所有跨请求共享的数据都在 [`AppState`] 里；CPUI 原生界面与 axum 网页服务共用同一份状态。

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::library::{self, LibraryError};
use crate::model::*;
use crate::symlink;
use crate::util;

/// 历史记录最多保留的传输条数。
pub const MAX_TRANSFERS: usize = 500;
/// 每次快照返回的历史条目上限。
pub const HISTORY_LIMIT: usize = 200;
/// 内容库缓存的新鲜度（毫秒）。
const LIBRARY_TTL_MS: i64 = 1200;
/// 无会话的 Range 续传请求，最多向过去追溯多久匹配旧记录（毫秒）。
const BROWSER_RESUME_WINDOW_MS: i64 = 7 * 24 * 3600 * 1000;

fn default_server_name() -> String {
    "链传 LinkDrop".into()
}

fn default_port() -> u16 {
    8787
}

fn default_true() -> bool {
    true
}

/// 单个上传分块允许的最大字节数（HTTP 请求体上限；网页端使用 2 MiB 分块）。
pub const MAX_UPLOAD_CHUNK: u64 = 16 * 1024 * 1024;
/// 单次发送文件允许的最大字节数。
pub const MAX_UPLOAD_SIZE: u64 = 256 * 1024 * 1024 * 1024;
/// 上传停在分块边界且无在途分块时，状态查询超过该空闲时长即把「传输中」归为「已中断 · 可续传」。
pub const UPLOAD_IDLE_INTERRUPT_MS: i64 = 400;
/// 快照采样时，无在途分块的接收记录空闲超过该时长即自动归为「已中断 · 可续传」。
pub const UPLOAD_IDLE_SWEEP_MS: i64 = 2500;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigFile {
    #[serde(default = "default_server_name")]
    pub server_name: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// 是否允许局域网设备通过网页端向电脑发送文件（写入收件箱）。
    #[serde(default = "default_true")]
    pub accept_uploads: bool,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            server_name: default_server_name(),
            port: default_port(),
            accept_uploads: true,
        }
    }
}

/// 当前活动的 HTTP 分段（正在流式发送的响应）。
pub struct LiveSeg {
    pub generation: u64,
    pub base: u64,
    /// 本分段已交给 HTTP 响应的字节数（响应流每读一块就原子累加）。
    pub sent: Arc<AtomicU64>,
    pub total: u64,
    last_bytes: u64,
    last_sample: Instant,
    speed_ema: f64,
}

pub struct Runtime {
    /// 按 started_at 升序保存（新记录 push 到末尾）。
    pub transfers: Vec<Transfer>,
    pub live: HashMap<String, LiveSeg>,
    pub clients: HashMap<String, ClientInfo>,
    pub seq: u64,
    pub generation: u64,
}

struct Inner {
    data_dir: PathBuf,
    library_dir: PathBuf,
    logs_dir: PathBuf,
    port: AtomicU16,
    server_name: RwLock<String>,
    config: Mutex<ConfigFile>,
    started_at: i64,
    started_instant: Instant,
    symlink_ok: AtomicBool,
    symlink_note: RwLock<String>,
    library: RwLock<LibraryView>,
    rt: Mutex<Runtime>,
    /// 仅测试构建使用：在无法创建 OS 软链接的受限环境里注入下载条目以测试 HTTP 下载管线。
    #[cfg(test)]
    test_items: Mutex<HashMap<String, LibraryItem>>,
}

#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

/// `GET/HEAD /d/{id}` 中每次 Range 请求交给状态层的信息。
pub struct BeginSegment {
    pub item_id: String,
    pub file_name: String,
    pub total: u64,
    /// Range 起始偏移（无 Range 时为 0）。
    pub start: u64,
    pub session: Option<String>,
    /// 客户端带上来的 `X-LinkDrop-Version`（续传时用于校验文件未变化）。
    pub version_header: Option<String>,
    /// 本次打开目标文件得到的当前版本令牌。
    pub current_version: String,
    pub client_ip: String,
    pub user_agent: String,
    pub device: String,
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeginError {
    /// 文件在断点续传期间发生了变化。
    VersionMismatch,
}

#[derive(Debug, Clone)]
pub struct SegmentHandle {
    pub transfer_id: String,
    pub generation: u64,
    /// 响应流写入的“本分段已发送字节数”计数器，供实时进度 / 速度 / 中断收尾读取。
    pub sent: Arc<AtomicU64>,
    pub resumed: bool,
}

/// `POST /api/uploads/init` 交给状态层的初始化信息。
#[derive(Clone, Debug)]
pub struct InitUpload {
    pub name: String,
    pub size: u64,
    pub client_ip: String,
    pub user_agent: String,
    pub device: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadInitError {
    Disabled,
    InvalidName,
    TooLarge,
    Io(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadChunkError {
    NotFound,
    /// 客户端带来的偏移与服务器已提交进度不一致。
    OffsetMismatch { received: u64 },
    InvalidRange { size: u64 },
    /// 同一上传已经有分块在途。
    Busy,
    Finished(TransferState),
    Io(String),
}

#[derive(Debug, Clone)]
pub struct UploadChunkHandle {
    pub transfer_id: String,
    pub generation: u64,
    pub sent: Arc<AtomicU64>,
    pub base: u64,
    pub size: u64,
}

/// 上传会话对外展示的状态（init / status / 分块响应共用）。
#[derive(Clone, Debug, Serialize)]
pub struct UploadStatus {
    pub upload_id: String,
    pub transfer_id: String,
    pub name: String,
    pub size: u64,
    pub received: u64,
    pub state: TransferState,
    pub completed: bool,
}

/// 持久化在 `data/uploads/<id>.json` 的上传会话元数据。
/// `.part` 文件长度在校验时总是被截断回 `received`，保证分块原子提交。
#[derive(Clone, Debug, Serialize, Deserialize)]
struct UploadMeta {
    id: String,
    /// 清洗后的原始文件名（最终落盘时会再挑一个不冲突的名字）。
    name: String,
    size: u64,
    /// 已提交（完整收到）的字节数。
    received: u64,
    created_at: i64,
    updated_at: i64,
    #[serde(default)]
    client_ip: String,
    #[serde(default)]
    device: String,
    #[serde(default)]
    user_agent: String,
    #[serde(default)]
    transfer_id: String,
}

fn is_valid_upload_id(id: &str) -> bool {
    id.len() >= 6
        && id.len() <= 64
        && id.starts_with("up-")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn upload_status_from(t: &Transfer) -> UploadStatus {
    let completed = t.state == TransferState::Completed;
    UploadStatus {
        upload_id: t.item_id.clone(),
        transfer_id: t.id.clone(),
        name: t.file_name.clone(),
        size: t.total_size,
        received: if completed {
            t.total_size
        } else {
            t.transferred
        },
        state: t.state,
        completed,
    }
}

fn truncate_part(path: &Path, len: u64) -> std::io::Result<()> {
    let f = OpenOptions::new().write(true).open(path)?;
    f.set_len(len)?;
    Ok(())
}

impl AppState {
    pub fn new(data_dir: PathBuf, port: u16) -> AppState {
        let library_dir = data_dir.join("library");
        let logs_dir = data_dir.join("logs");
        let tmp_dir = data_dir.join("tmp");
        let inbox_dir = data_dir.join("inbox");
        let uploads_dir = data_dir.join("uploads");
        let _ = fs::create_dir_all(&data_dir);
        let _ = fs::create_dir_all(&library_dir);
        let _ = fs::create_dir_all(&logs_dir);
        let _ = fs::create_dir_all(&tmp_dir);
        let _ = fs::create_dir_all(&inbox_dir);
        let _ = fs::create_dir_all(&uploads_dir);

        let (symlink_ok, symlink_note) = symlink::probe(&tmp_dir);

        let config = load_config(&data_dir);
        let server_name = config.server_name.clone();
        let transfers = load_transfers(&data_dir);
        cleanup_orphan_uploads(&uploads_dir, &transfers);
        let library = library::scan(&library_dir);

        AppState {
            inner: Arc::new(Inner {
                rt: Mutex::new(Runtime {
                    transfers,
                    live: HashMap::new(),
                    clients: HashMap::new(),
                    seq: 1,
                    generation: 1,
                }),
                data_dir,
                library_dir,
                logs_dir,
                port: AtomicU16::new(port),
                server_name: RwLock::new(server_name),
                config: Mutex::new(config),
                started_at: util::now_ms(),
                started_instant: Instant::now(),
                symlink_ok: AtomicBool::new(symlink_ok),
                symlink_note: RwLock::new(symlink_note),
                library: RwLock::new(library),
                #[cfg(test)]
                test_items: Mutex::new(HashMap::new()),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn inject_test_item(&self, item: LibraryItem) {
        if let Ok(mut g) = self.inner.test_items.lock() {
            g.insert(item.id.clone(), item);
        }
    }

    // ------------------------------------------------------------------ 基础信息

    pub fn data_dir(&self) -> &Path {
        &self.inner.data_dir
    }

    pub fn library_dir(&self) -> &Path {
        &self.inner.library_dir
    }

    pub fn logs_dir(&self) -> &Path {
        &self.inner.logs_dir
    }

    pub fn events_path(&self) -> PathBuf {
        self.inner.logs_dir.join("transfers.jsonl")
    }

    pub fn human_log_path(&self) -> PathBuf {
        self.inner.logs_dir.join("transfers.log")
    }

    pub fn transfers_path(&self) -> PathBuf {
        self.inner.data_dir.join("transfers.json")
    }

    pub fn inbox_dir(&self) -> PathBuf {
        self.inner.data_dir.join("inbox")
    }

    pub fn uploads_dir(&self) -> PathBuf {
        self.inner.data_dir.join("uploads")
    }

    pub fn accept_uploads(&self) -> bool {
        self.inner
            .config
            .lock()
            .map(|c| c.accept_uploads)
            .unwrap_or(true)
    }

    pub fn set_accept_uploads(&self, on: bool) {
        if let Ok(mut cfg) = self.inner.config.lock() {
            cfg.accept_uploads = on;
            save_config(&self.inner.data_dir, &cfg);
        }
    }

    pub fn port(&self) -> u16 {
        self.inner.port.load(Ordering::SeqCst)
    }

    pub fn set_port(&self, port: u16) {
        self.inner.port.store(port, Ordering::SeqCst);
        if let Ok(mut cfg) = self.inner.config.lock() {
            cfg.port = port;
            save_config(&self.inner.data_dir, &cfg);
        }
    }

    pub fn server_name(&self) -> String {
        self.inner
            .server_name
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| default_server_name())
    }

    pub fn set_server_name(&self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        if let Ok(mut g) = self.inner.server_name.write() {
            *g = name.to_string();
        }
        if let Ok(mut cfg) = self.inner.config.lock() {
            cfg.server_name = name.to_string();
            save_config(&self.inner.data_dir, &cfg);
        }
    }

    pub fn symlink_ok(&self) -> bool {
        self.inner.symlink_ok.load(Ordering::SeqCst)
    }

    pub fn symlink_note(&self) -> String {
        self.inner
            .symlink_note
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn set_symlink_ok(&self, ok: bool, note: &str) {
        self.inner.symlink_ok.store(ok, Ordering::SeqCst);
        if let Ok(mut g) = self.inner.symlink_note.write() {
            *g = note.to_string();
        }
    }

    pub fn lan_urls(&self, include_loopback: bool) -> Vec<String> {
        let port = self.port();
        let mut urls = Vec::new();
        if let Some(ip) = util::lan_ipv4() {
            urls.push(format!("http://{ip}:{port}"));
        }
        if include_loopback || urls.is_empty() {
            urls.push(format!("http://127.0.0.1:{port}"));
        }
        urls
    }

    // ------------------------------------------------------------------ 内容库

    /// 立即重新扫描内容库目录并更新缓存。
    pub fn refresh_library(&self) -> LibraryView {
        let view = library::scan(&self.inner.library_dir);
        if let Ok(mut g) = self.inner.library.write() {
            *g = view.clone();
        }
        view
    }

    fn refresh_library_if_stale(&self) -> LibraryView {
        if let Ok(g) = self.inner.library.read() {
            let age = util::now_ms() - g.refreshed_at;
            if age >= 0 && age < LIBRARY_TTL_MS {
                return g.clone();
            }
        }
        self.refresh_library()
    }

    pub fn library_view(&self) -> LibraryView {
        self.inner
            .library
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// 把真实文件放入内容库（创建软链接）。
    pub fn add_file(&self, path: &Path) -> Result<LibraryItem, LibraryError> {
        let result = library::add_file(&self.inner.library_dir, path);
        match &result {
            Ok(_) => {
                self.set_symlink_ok(true, "当前环境可以创建软链接");
                self.refresh_library();
            }
            Err(LibraryError::Privilege(_)) => {
                let (ok, note) = symlink::probe(&self.inner.data_dir.join("tmp"));
                self.set_symlink_ok(ok, &note);
            }
            Err(_) => {}
        }
        result
    }

    /// 从内容库移除条目（只删除软链接）。
    pub fn remove_item(&self, id: &str) -> Result<LibraryItem, LibraryError> {
        let result = library::remove_item(&self.inner.library_dir, id);
        if result.is_ok() {
            self.refresh_library();
        }
        result
    }

    /// 总是重新扫描后按 ID 取条目（下载入口使用，确保此刻仍是软链接）。
    pub fn find_item_fresh(&self, id: &str) -> Option<LibraryItem> {
        #[cfg(test)]
        {
            if let Ok(g) = self.inner.test_items.lock() {
                if let Some(it) = g.get(id) {
                    return Some(it.clone());
                }
            }
        }
        let view = self.refresh_library();
        view.items.into_iter().find(|i| i.id == id)
    }

    // ------------------------------------------------------------------ 传输会话

    /// 刷新活动传输的实时字节数与速度（快照 / 界面刷新前调用）。
    pub fn tick_live(&self) {
        let Ok(mut rt_g) = self.inner.rt.lock() else {
            return;
        };
        let rt = &mut *rt_g;
        let now = Instant::now();
        let now_ms = util::now_ms();
        let Runtime { transfers, live, .. } = rt;
        for (tid, seg) in live.iter_mut() {
            let dt = now.saturating_duration_since(seg.last_sample).as_secs_f64();
            if dt < 0.12 {
                continue;
            }
            let eff = seg.base + seg.sent.load(Ordering::Relaxed);
            let delta = eff.saturating_sub(seg.last_bytes);
            let inst = delta as f64 / dt;
            seg.speed_ema = if seg.speed_ema <= 0.0 {
                inst
            } else {
                0.55 * seg.speed_ema + 0.45 * inst
            };
            seg.last_bytes = eff;
            seg.last_sample = now;
            if let Some(t) = transfers.iter_mut().find(|t| t.id == *tid) {
                t.transferred = eff.min(t.total_size);
                t.speed_bps = seg.speed_ema;
                t.updated_at = now_ms;
            }
        }
        // 接收方向：没有在途分块、却仍停在「传输中」的记录（分块边界暂停 / 关页 / 断网）
        // 空闲超过阈值后归为「已中断 · 可续传」，避免快照里永远显示正在传输。
        let mut stale: Vec<Transfer> = Vec::new();
        for t in transfers.iter_mut() {
            if t.is_receive()
                && t.state == TransferState::Active
                && !live.contains_key(&t.id)
                && now_ms.saturating_sub(t.updated_at) >= UPLOAD_IDLE_SWEEP_MS
            {
                t.state = TransferState::Interrupted;
                t.speed_bps = 0.0;
                t.updated_at = now_ms;
                t.last_error = None;
                stale.push(t.clone());
            }
        }
        if !stale.is_empty() {
            for t in &stale {
                append_event(&self.inner.logs_dir, t, "interrupted", "上传已暂停或连接已中断，等待续传");
            }
            persist_transfers(&self.inner.data_dir, transfers);
        }
    }

    /// 开始一个 HTTP Range 分段：创建或合并传输记录，并登记实时分段。
    pub fn begin_segment(&self, req: BeginSegment) -> Result<SegmentHandle, BeginError> {
        let Ok(mut rt_g) = self.inner.rt.lock() else {
            return Err(BeginError::VersionMismatch);
        };
        let rt = &mut *rt_g;
        let now = util::now_ms();

        // 1) 页内下载会话：同一 session 的记录跨多个 Range 分段合并为一条传输。
        let mut reuse_idx: Option<usize> = None;
        let mut action = "start";
        let mut detail = "开始传输".to_string();

        if let Some(sess) = req.session.as_deref() {
            let found = rt.transfers.iter().rposition(|t| {
                t.session.as_deref() == Some(sess)
                    && t.item_id == req.item_id
                    && t.state != TransferState::Cancelled
            });
            if let Some(idx) = found {
                let t = &rt.transfers[idx];
                // 文件被替换 / 修改：旧断点作废
                let version_ok = t.version.is_empty() || t.version == req.current_version;
                let header_ok = match req.version_header.as_deref() {
                    Some(v) if !v.is_empty() => v == req.current_version,
                    _ => true,
                };
                if !version_ok || !header_ok {
                    return Err(BeginError::VersionMismatch);
                }
                reuse_idx = Some(idx);
            }
        }

        // 2) 无会话的浏览器 / 下载器 Range 续传：按 客户端 + 文件 + 偏移 匹配最近的未完成记录。
        if reuse_idx.is_none() && req.session.is_none() && req.start > 0 {
            let found = rt.transfers.iter().rposition(|t| {
                t.session.is_none()
                    && t.item_id == req.item_id
                    && t.client_ip == req.client_ip
                    && t.state.is_resumable()
                    && t.transferred == req.start
                    && t.total_size == req.total
                    && t.version == req.current_version
                    && now.saturating_sub(t.updated_at) <= BROWSER_RESUME_WINDOW_MS
            });
            reuse_idx = found;
        }

        let is_reuse = reuse_idx.is_some();
        let _ = is_reuse;
        let transfer_id;
        if let Some(idx) = reuse_idx {
            let prev_transferred;
            let prev_state;
            {
                let t = &mut rt.transfers[idx];
                prev_transferred = t.transferred;
                prev_state = t.state;
                if req.start == t.transferred && req.start > 0 {
                    // 从断点继续
                    t.resumed_count = t.resumed_count.saturating_add(1);
                    t.resumed_from = req.start;
                    action = "resume";
                    detail = format!("从 {} 断点续传", util::format_size(req.start));
                } else if req.start > 0 {
                    // 跳到了其它偏移（例如向前重下）：以新的偏移为准
                    t.transferred = req.start;
                    t.initial_offset = req.start;
                    t.resumed_count = t.resumed_count.saturating_add(1);
                    t.resumed_from = req.start;
                    action = "resume";
                    detail = format!("从 {} 重新续传", util::format_size(req.start));
                } else {
                    // 同一会话从 0 重新开始
                    t.transferred = 0;
                    t.initial_offset = 0;
                    t.resumed_from = 0;
                    if prev_transferred == 0 && prev_state == TransferState::Active {
                        action = "start";
                        detail = "重新发起传输".into();
                    } else {
                        action = "start";
                        detail = "从头重新开始传输".into();
                    }
                }
                if action == "resume" && prev_transferred == req.start && prev_state == TransferState::Active {
                    // 同一偏移上重复请求（例如重试）：不算一次新的续传次数
                    t.resumed_count = t.resumed_count.saturating_sub(1);
                    detail = "重新连接当前分段".into();
                }
                t.state = TransferState::Active;
                t.segments = t.segments.saturating_add(1);
                t.finished_at = None;
                t.last_error = None;
                t.speed_bps = 0.0;
                t.updated_at = now;
                t.client_ip = req.client_ip.clone();
                t.device = req.device.clone();
                t.user_agent = req.user_agent.clone();
                t.mode = req.mode.clone();
                if !t.version.is_empty() {
                    t.version = req.current_version.clone();
                }
            }
            transfer_id = rt.transfers[idx].id.clone();
        } else {
            // 新记录
            rt.seq = rt.seq.wrapping_add(1);
            let id = format!("tr-{:x}-{:04x}", now, rt.seq & 0xffff);
            let resumed = req.start > 0;
            if resumed {
                action = "resume";
                detail = format!("从 {} 处接续下载", util::format_size(req.start));
            }
            let t = Transfer {
                id: id.clone(),
                item_id: req.item_id.clone(),
                file_name: req.file_name.clone(),
                total_size: req.total,
                transferred: req.start,
                state: TransferState::Active,
                client_ip: req.client_ip.clone(),
                device: req.device.clone(),
                user_agent: req.user_agent.clone(),
                session: req.session.clone(),
                started_at: now,
                updated_at: now,
                finished_at: None,
                speed_bps: 0.0,
                avg_bps: 0.0,
                segments: 1,
                resumed_from: if resumed { req.start } else { 0 },
                resumed_count: if resumed { 1 } else { 0 },
                initial_offset: req.start,
                last_error: None,
                mode: req.mode.clone(),
                version: req.current_version.clone(),
                direction: "send".into(),
            };
            rt.transfers.push(t);
            prune_transfers(&mut rt.transfers);
            transfer_id = id;
        }

        // 3) 登记实时分段
        rt.generation = rt.generation.wrapping_add(1);
        let generation = rt.generation;
        let sent = Arc::new(AtomicU64::new(0));
        rt.live.insert(
            transfer_id.clone(),
            LiveSeg {
                generation,
                base: req.start,
                sent: Arc::clone(&sent),
                total: req.total,
                last_bytes: req.start,
                last_sample: Instant::now(),
                speed_ema: 0.0,
            },
        );

        if let Some(t) = rt.transfers.iter().find(|t| t.id == transfer_id).cloned() {
            append_event(&self.inner.logs_dir, &t, action, &detail);
            persist_transfers(&self.inner.data_dir, &rt.transfers);
        }

        Ok(SegmentHandle {
            transfer_id,
            generation,
            sent,
            resumed: action == "resume",
        })
    }

    /// HTTP 响应流结束时调用（包括客户端暂停 / 断线导致的提前 Drop）。
    pub fn finish_segment(
        &self,
        transfer_id: &str,
        generation: u64,
        completed: bool,
        error: Option<String>,
    ) {
        let Ok(mut rt_g) = self.inner.rt.lock() else {
            return;
        };
        let rt = &mut *rt_g;
        let Some(seg) = rt.live.get(transfer_id) else {
            return;
        };
        if seg.generation != generation {
            return;
        }
        let eff = seg.base + seg.sent.load(Ordering::Relaxed);
        let total = seg.total;
        rt.live.remove(transfer_id);

        let Some(idx) = rt.transfers.iter().rposition(|t| t.id == transfer_id) else {
            return;
        };
        let now = util::now_ms();
        {
            let t = &mut rt.transfers[idx];
            if matches!(t.state, TransferState::Cancelled | TransferState::Completed) {
                return;
            }
            t.speed_bps = 0.0;
            t.updated_at = now;
            if completed {
                if eff >= total {
                    t.transferred = total;
                    t.state = TransferState::Completed;
                    t.finished_at = Some(now);
                    t.last_error = None;
                } else {
                    // 客户端只请求了部分 Range 分段（非常规整文件下载）
                    t.transferred = eff.min(total);
                    t.state = TransferState::Interrupted;
                    t.finished_at = None;
                    t.last_error = Some("分段完成，等待后续 Range 请求".into());
                }
            } else {
                t.transferred = eff.min(total);
                t.state = if error.is_some() {
                    TransferState::Failed
                } else {
                    TransferState::Interrupted
                };
                t.finished_at = None;
                t.last_error = Some(
                    error.unwrap_or_else(|| "传输连接中断（可续传）".into()),
                );
            }
            t.refresh_avg();
        }
        let done = rt.transfers[idx].clone();
        let (action, detail) = match done.state {
            TransferState::Completed => (
                "complete",
                format!(
                    "传输完成 · 平均 {}",
                    util::format_speed(done.avg_bps)
                ),
            ),
            TransferState::Failed => (
                "fail",
                done.last_error
                    .clone()
                    .unwrap_or_else(|| "传输失败".into()),
            ),
            _ => (
                "interrupted",
                done.last_error
                    .clone()
                    .unwrap_or_else(|| "传输中断（可续传）".into()),
            ),
        };
        append_event(&self.inner.logs_dir, &done, action, &detail);
        persist_transfers(&self.inner.data_dir, &rt.transfers);
    }

    /// 取消一条传输（网页「取消」按钮调用）。
    ///
    /// 发送方向只取消进行中的下载；接收方向还允许取消已中断/失败（可续传）的上传，
    /// 并清理 `uploads/` 下的分块文件与元数据。
    pub fn mark_cancelled(&self, id: &str) -> Result<Transfer, String> {
        let Ok(mut rt_g) = self.inner.rt.lock() else {
            return Err("状态锁不可用".into());
        };
        let rt = &mut *rt_g;
        let Some(idx) = rt.transfers.iter().rposition(|t| t.id == id) else {
            return Err("未找到该传输记录".into());
        };
        let is_receive = rt.transfers[idx].is_receive();
        let cancellable = rt.transfers[idx].state == TransferState::Active
            || (is_receive && rt.transfers[idx].state.is_resumable());
        if !cancellable {
            let upload_id = if is_receive {
                Some(rt.transfers[idx].item_id.clone())
            } else {
                None
            };
            let done = rt.transfers[idx].clone();
            if let Some(uid) = upload_id {
                self.remove_upload_files(&uid);
            }
            return Ok(done);
        }
        let now = util::now_ms();
        if let Some(seg) = rt.live.remove(id) {
            let eff = seg.base + seg.sent.load(Ordering::Relaxed);
            let t = &mut rt.transfers[idx];
            t.transferred = eff.min(t.total_size);
        }
        {
            let t = &mut rt.transfers[idx];
            t.state = TransferState::Cancelled;
            t.speed_bps = 0.0;
            t.finished_at = Some(now);
            t.updated_at = now;
            t.last_error = Some("用户已取消".into());
            t.refresh_avg();
        }
        let done = rt.transfers[idx].clone();
        if is_receive {
            // 清理未完成的上传分块与元数据（收件箱里已完成的文件不受影响）
            self.remove_upload_files(&done.item_id);
        }
        append_event(&self.inner.logs_dir, &done, "cancel", "用户取消传输");
        persist_transfers(&self.inner.data_dir, &rt.transfers);
        Ok(done)
    }

    pub fn transfers_all(&self) -> Vec<Transfer> {
        self.tick_live();
        let Ok(rt) = self.inner.rt.lock() else {
            return Vec::new();
        };
        let mut all = rt.transfers.clone();
        all.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        all
    }

    pub fn transfer_by_id(&self, id: &str) -> Option<Transfer> {
        let rt = self.inner.rt.lock().ok()?;
        rt.transfers.iter().find(|t| t.id == id).cloned()
    }

    // ------------------------------------------------------------------ 电脑端接收（网页上传 → 收件箱）

    fn upload_meta_path(&self, id: &str) -> PathBuf {
        self.uploads_dir().join(format!("{id}.json"))
    }

    pub fn upload_part_path(&self, id: &str) -> PathBuf {
        self.uploads_dir().join(format!("{id}.part"))
    }

    fn load_upload_meta(&self, id: &str) -> Option<UploadMeta> {
        fs::read(self.upload_meta_path(id))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
    }

    fn save_upload_meta(&self, meta: &UploadMeta) {
        let _ = fs::create_dir_all(self.uploads_dir());
        if let Ok(json) = serde_json::to_vec_pretty(meta) {
            let tmp = self.uploads_dir().join(format!("{}.json.tmp", meta.id));
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, self.upload_meta_path(&meta.id));
            }
        }
    }

    fn remove_upload_files(&self, upload_id: &str) {
        if !is_valid_upload_id(upload_id) {
            return;
        }
        let _ = fs::remove_file(self.upload_meta_path(upload_id));
        let _ = fs::remove_file(self.upload_part_path(upload_id));
        let _ = fs::remove_file(self.uploads_dir().join(format!("{upload_id}.json.tmp")));
    }

    /// 校正分块文件，使其长度与元数据里已提交的 `received` 一致：
    /// 未提交的半块（连接中断 / 进程崩溃留下的尾巴）会被截掉；文件缺失则进度归零。
    fn reconcile_upload_disk(&self, meta: &mut UploadMeta) -> Result<(), String> {
        let _ = fs::create_dir_all(self.uploads_dir());
        let part = self.upload_part_path(&meta.id);
        let mut changed = false;
        match fs::metadata(&part) {
            Ok(m) if m.is_file() => {
                let len = m.len();
                if len != meta.received {
                    let target = meta.received.min(meta.size);
                    let f = OpenOptions::new()
                        .write(true)
                        .open(&part)
                        .map_err(|e| format!("打开分块文件失败：{e}"))?;
                    f.set_len(target)
                        .map_err(|e| format!("校正分块文件失败：{e}"))?;
                    if meta.received != target {
                        meta.received = target;
                        changed = true;
                    }
                }
            }
            _ => {
                let f = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .open(&part)
                    .map_err(|e| format!("创建分块文件失败：{e}"))?;
                let _ = f.set_len(0);
                if meta.received != 0 {
                    meta.received = 0;
                    changed = true;
                }
            }
        }
        if changed {
            meta.updated_at = util::now_ms();
            self.save_upload_meta(meta);
        }
        Ok(())
    }

    /// 初始化一次网页上传：创建上传会话、传输记录（direction = receive）与占位分块文件。
    pub fn upload_init(&self, req: InitUpload) -> Result<UploadStatus, UploadInitError> {
        if !self.accept_uploads() {
            return Err(UploadInitError::Disabled);
        }
        if req.size > MAX_UPLOAD_SIZE {
            return Err(UploadInitError::TooLarge);
        }
        let raw = req.name.trim();
        if raw.is_empty() || raw.chars().count() > 1024 {
            return Err(UploadInitError::InvalidName);
        }
        let safe_name = util::sanitize_upload_name(raw);
        let inbox = self.inbox_dir();
        let uploads = self.uploads_dir();
        let _ = fs::create_dir_all(&inbox);
        let _ = fs::create_dir_all(&uploads);

        let Ok(mut rt_g) = self.inner.rt.lock() else {
            return Err(UploadInitError::Io("状态锁不可用".into()));
        };
        let rt = &mut *rt_g;
        let now = util::now_ms();

        let mut upload_id = String::new();
        for _ in 0..16 {
            rt.seq = rt.seq.wrapping_add(1);
            let candidate = format!("up-{:x}-{:04x}", now, rt.seq & 0xffff);
            if !self.upload_meta_path(&candidate).exists() {
                upload_id = candidate;
                break;
            }
        }
        if upload_id.is_empty() {
            return Err(UploadInitError::Io("无法生成上传会话 ID".into()));
        }
        rt.seq = rt.seq.wrapping_add(1);
        let transfer_id = format!("tr-{:x}-{:04x}", now, rt.seq & 0xffff);

        let meta = UploadMeta {
            id: upload_id.clone(),
            name: safe_name,
            size: req.size,
            received: 0,
            created_at: now,
            updated_at: now,
            client_ip: req.client_ip.clone(),
            device: req.device.clone(),
            user_agent: req.user_agent.clone(),
            transfer_id: transfer_id.clone(),
        };
        let part = self.upload_part_path(&upload_id);
        if let Err(e) = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part)
        {
            return Err(UploadInitError::Io(format!("创建分块文件失败：{e}")));
        }
        self.save_upload_meta(&meta);

        let candidate_name = util::unique_file_name(&inbox, &meta.name);
        rt.transfers.push(Transfer {
            id: transfer_id.clone(),
            item_id: upload_id.clone(),
            file_name: candidate_name.clone(),
            total_size: req.size,
            transferred: 0,
            state: TransferState::Active,
            client_ip: req.client_ip.clone(),
            device: req.device.clone(),
            user_agent: req.user_agent.clone(),
            session: Some(upload_id.clone()),
            started_at: now,
            updated_at: now,
            finished_at: None,
            speed_bps: 0.0,
            avg_bps: 0.0,
            segments: 0,
            resumed_from: 0,
            resumed_count: 0,
            initial_offset: 0,
            last_error: None,
            mode: "upload".into(),
            version: String::new(),
            direction: "receive".into(),
        });
        prune_transfers(&mut rt.transfers);

        // 空文件：没有分块可传，直接落盘到收件箱并标记完成。
        if req.size == 0 {
            let final_name = util::unique_file_name(&inbox, &meta.name);
            if let Err(e) = fs::rename(&part, inbox.join(&final_name)) {
                let _ = fs::remove_file(&part);
                let _ = fs::remove_file(self.upload_meta_path(&upload_id));
                if let Some(pos) = rt.transfers.iter().rposition(|t| t.id == transfer_id) {
                    rt.transfers.remove(pos);
                }
                return Err(UploadInitError::Io(format!("保存到收件箱失败：{e}")));
            }
            let _ = fs::remove_file(self.upload_meta_path(&upload_id));
            let done_now = util::now_ms();
            let (status, tc) = if let Some(idx) = rt.transfers.iter().rposition(|t| t.id == transfer_id) {
                let t = &mut rt.transfers[idx];
                t.file_name = final_name.clone();
                t.transferred = 0;
                t.state = TransferState::Completed;
                t.finished_at = Some(done_now);
                t.updated_at = done_now;
                t.last_error = None;
                t.refresh_avg();
                (upload_status_from(t), t.clone())
            } else {
                return Err(UploadInitError::Io("传输记录丢失".into()));
            };
            append_event(
                &self.inner.logs_dir,
                &tc,
                "complete",
                "已保存到电脑收件箱（空文件）",
            );
            persist_transfers(&self.inner.data_dir, &rt.transfers);
            return Ok(status);
        }

        if let Some(t) = rt
            .transfers
            .iter()
            .rev()
            .find(|t| t.id == transfer_id)
            .cloned()
        {
            append_event(
                &self.inner.logs_dir,
                &t,
                "start",
                "等待局域网设备发送文件到电脑收件箱",
            );
        }
        persist_transfers(&self.inner.data_dir, &rt.transfers);
        Ok(UploadStatus {
            upload_id,
            transfer_id,
            name: candidate_name,
            size: req.size,
            received: 0,
            state: TransferState::Active,
            completed: false,
        })
    }

    /// 查询上传会话状态（刷新页面 / 断线重连后用来对齐服务器进度）。
    pub fn upload_status(&self, upload_id: &str) -> Option<UploadStatus> {
        if !is_valid_upload_id(upload_id) {
            return None;
        }
        let Ok(mut rt_g) = self.inner.rt.lock() else {
            return None;
        };
        let rt = &mut *rt_g;
        let Some(idx) = rt
            .transfers
            .iter()
            .rposition(|t| t.item_id == upload_id && t.is_receive())
        else {
            return None;
        };
        let state = rt.transfers[idx].state;
        if matches!(state, TransferState::Completed | TransferState::Cancelled) {
            return Some(upload_status_from(&rt.transfers[idx]));
        }
        let tid = rt.transfers[idx].id.clone();
        let live = rt.live.contains_key(&tid);
        let mut meta = self.load_upload_meta(upload_id)?;
        if live {
            return Some(UploadStatus {
                upload_id: upload_id.to_string(),
                transfer_id: tid,
                name: meta.name,
                size: meta.size,
                received: meta.received,
                state,
                completed: false,
            });
        }
        // 无在途分块：把分块文件校正到已提交进度，并同步传输记录
        let _ = self.reconcile_upload_disk(&mut meta);
        let received = meta.received.min(meta.size);
        let now = util::now_ms();
        let mut demoted: Option<Transfer> = None;
        {
            let t = &mut rt.transfers[idx];
            let idle_ms = now.saturating_sub(t.updated_at);
            if t.transferred != received {
                t.transferred = received;
                t.updated_at = now;
            }
            // 停在分块边界的「传输中」：暂停 / 关页 / 断网后没有在途分块，
            // 空闲超过阈值就把记录归为可续传，下一次 PUT 才会按续传记账。
            if t.state == TransferState::Active && idle_ms >= UPLOAD_IDLE_INTERRUPT_MS {
                t.state = TransferState::Interrupted;
                t.speed_bps = 0.0;
                t.updated_at = now;
                t.last_error = None;
                demoted = Some(t.clone());
            }
        }
        if let Some(t) = &demoted {
            append_event(&self.inner.logs_dir, t, "interrupted", "上传已暂停或连接已中断，等待续传");
            persist_transfers(&self.inner.data_dir, &rt.transfers);
        } else if rt.transfers[idx].transferred != received {
            persist_transfers(&self.inner.data_dir, &rt.transfers);
        }
        let t = &rt.transfers[idx];
        Some(UploadStatus {
            upload_id: upload_id.to_string(),
            transfer_id: tid,
            name: meta.name,
            size: meta.size,
            received,
            state: t.state,
            completed: false,
        })
    }

    /// 开始写入一个上传分块：校验偏移、占用实时分段，并让传输记录进入「传输中」。
    pub fn upload_begin_chunk(
        &self,
        upload_id: &str,
        offset: u64,
        len: u64,
        client_ip: &str,
        device: &str,
        user_agent: &str,
    ) -> Result<UploadChunkHandle, UploadChunkError> {
        if !is_valid_upload_id(upload_id) {
            return Err(UploadChunkError::NotFound);
        }
        let Ok(mut rt_g) = self.inner.rt.lock() else {
            return Err(UploadChunkError::Io("状态锁不可用".into()));
        };
        let rt = &mut *rt_g;
        let Some(idx) = rt
            .transfers
            .iter()
            .rposition(|t| t.item_id == upload_id && t.is_receive())
        else {
            return Err(UploadChunkError::NotFound);
        };
        let tid = rt.transfers[idx].id.clone();
        match rt.transfers[idx].state {
            TransferState::Cancelled | TransferState::Completed => {
                return Err(UploadChunkError::Finished(rt.transfers[idx].state));
            }
            _ => {}
        }
        if rt.live.contains_key(&tid) {
            return Err(UploadChunkError::Busy);
        }
        let mut meta = self.load_upload_meta(upload_id).ok_or(UploadChunkError::NotFound)?;
        self.reconcile_upload_disk(&mut meta)
            .map_err(UploadChunkError::Io)?;
        if offset != meta.received {
            // 把校正后的进度同步回传输记录，方便界面展示真实断点
            if rt.transfers[idx].transferred != meta.received {
                rt.transfers[idx].transferred = meta.received;
                rt.transfers[idx].updated_at = util::now_ms();
                persist_transfers(&self.inner.data_dir, &rt.transfers);
            }
            return Err(UploadChunkError::OffsetMismatch {
                received: meta.received,
            });
        }
        if len == 0
            || offset >= meta.size
            || offset.checked_add(len).map_or(true, |end| end > meta.size)
        {
            return Err(UploadChunkError::InvalidRange { size: meta.size });
        }

        let now = util::now_ms();
        let mut action: Option<&str> = None;
        let mut detail = String::new();
        {
            let t = &mut rt.transfers[idx];
            let prev_state = t.state;
            if prev_state.is_resumable() {
                if offset > 0 {
                    t.resumed_count = t.resumed_count.saturating_add(1);
                    t.resumed_from = offset;
                    action = Some("resume");
                    detail = format!("从 {} 断点续传（接收）", util::format_size(offset));
                } else {
                    action = Some("start");
                    detail = "重新开始接收文件".into();
                }
            }
            t.transferred = offset;
            t.state = TransferState::Active;
            t.segments = t.segments.saturating_add(1);
            t.finished_at = None;
            t.last_error = None;
            t.speed_bps = 0.0;
            t.updated_at = now;
            t.client_ip = client_ip.to_string();
            t.device = device.to_string();
            t.user_agent = user_agent.to_string();
            t.mode = "upload".into();
        }

        rt.generation = rt.generation.wrapping_add(1);
        let generation = rt.generation;
        let sent = Arc::new(AtomicU64::new(0));
        rt.live.insert(
            tid.clone(),
            LiveSeg {
                generation,
                base: offset,
                sent: Arc::clone(&sent),
                total: meta.size,
                last_bytes: offset,
                last_sample: Instant::now(),
                speed_ema: 0.0,
            },
        );

        if let Some(act) = action {
            if let Some(t) = rt.transfers.iter().find(|t| t.id == tid).cloned() {
                append_event(&self.inner.logs_dir, &t, act, &detail);
            }
        }
        persist_transfers(&self.inner.data_dir, &rt.transfers);
        Ok(UploadChunkHandle {
            transfer_id: tid,
            generation,
            sent,
            base: offset,
            size: meta.size,
        })
    }

    fn fail_upload_locked(&self, rt: &mut Runtime, idx: usize, committed: u64, msg: &str) {
        let now = util::now_ms();
        let (tc, action, detail) = {
            let t = &mut rt.transfers[idx];
            t.transferred = committed.min(t.total_size);
            t.state = TransferState::Failed;
            t.finished_at = None;
            t.speed_bps = 0.0;
            t.updated_at = now;
            t.last_error = Some(msg.to_string());
            t.refresh_avg();
            (t.clone(), "fail", msg.to_string())
        };
        append_event(&self.inner.logs_dir, &tc, action, &detail);
        persist_transfers(&self.inner.data_dir, &rt.transfers);
    }

    /// 一个上传分块完整写入后调用：未收完则提交进度；收完则把分块文件移入收件箱并完成。
    pub fn upload_finish_chunk(
        &self,
        transfer_id: &str,
        generation: u64,
        upload_id: &str,
        end_offset: u64,
    ) -> Result<UploadStatus, String> {
        let mut rt_g = self
            .inner
            .rt
            .lock()
            .map_err(|_| "状态锁不可用".to_string())?;
        let rt = &mut *rt_g;
        let Some(seg) = rt.live.get(transfer_id) else {
            return Err("上传分段已失效（可能已取消）".into());
        };
        if seg.generation != generation {
            return Err("上传分段已失效（可能已取消）".into());
        }
        let base = seg.base;
        let total = seg.total;
        rt.live.remove(transfer_id);
        let Some(idx) = rt.transfers.iter().rposition(|t| t.id == transfer_id) else {
            return Err("未找到该传输记录".into());
        };
        if rt.transfers[idx].state == TransferState::Cancelled {
            return Err("传输已被取消".into());
        }
        let Some(mut meta) = self.load_upload_meta(upload_id) else {
            let _ = truncate_part(&self.upload_part_path(upload_id), base);
            self.fail_upload_locked(rt, idx, base, "上传会话元数据丢失");
            return Err("上传会话不存在".into());
        };
        if base != meta.received || end_offset < base || end_offset > total {
            let committed = meta.received.min(base).min(total);
            let _ = truncate_part(&self.upload_part_path(upload_id), committed);
            self.fail_upload_locked(rt, idx, committed, "上传进度与服务器不一致，请重试");
            return Err("上传进度与服务器不一致".into());
        }

        if end_offset >= total {
            let inbox = self.inbox_dir();
            let _ = fs::create_dir_all(&inbox);
            let final_name = util::unique_file_name(&inbox, &meta.name);
            let part = self.upload_part_path(upload_id);
            if let Err(e) = fs::rename(&part, inbox.join(&final_name)) {
                let _ = truncate_part(&part, base);
                self.fail_upload_locked(rt, idx, base, &format!("保存到收件箱失败：{e}"));
                return Err(format!("保存到收件箱失败：{e}"));
            }
            let _ = fs::remove_file(self.upload_meta_path(upload_id));
            let now = util::now_ms();
            let (status, tc) = {
                let t = &mut rt.transfers[idx];
                t.file_name = final_name.clone();
                t.transferred = total;
                t.state = TransferState::Completed;
                t.finished_at = Some(now);
                t.updated_at = now;
                t.speed_bps = 0.0;
                t.last_error = None;
                t.refresh_avg();
                (
                    UploadStatus {
                        upload_id: upload_id.to_string(),
                        transfer_id: transfer_id.to_string(),
                        name: final_name,
                        size: total,
                        received: total,
                        state: TransferState::Completed,
                        completed: true,
                    },
                    t.clone(),
                )
            };
            append_event(&self.inner.logs_dir, &tc, "complete", "已保存到电脑收件箱");
            persist_transfers(&self.inner.data_dir, &rt.transfers);
            return Ok(status);
        }

        // 未收完：提交本分块
        meta.received = end_offset;
        meta.updated_at = util::now_ms();
        self.save_upload_meta(&meta);
        let now = util::now_ms();
        let (display_name, state) = {
            let t = &mut rt.transfers[idx];
            t.transferred = end_offset;
            t.speed_bps = 0.0;
            t.updated_at = now;
            t.state = TransferState::Active;
            t.finished_at = None;
            t.last_error = None;
            (t.file_name.clone(), t.state)
        };
        persist_transfers(&self.inner.data_dir, &rt.transfers);
        Ok(UploadStatus {
            upload_id: upload_id.to_string(),
            transfer_id: transfer_id.to_string(),
            name: display_name,
            size: total,
            received: end_offset,
            state,
            completed: false,
        })
    }

    /// 上传分块被中止 / 连接断开 / 写入出错时调用：回滚未提交的半块，保留断点。
    pub fn upload_abort_chunk(
        &self,
        transfer_id: &str,
        generation: u64,
        upload_id: &str,
        base: u64,
        error: Option<String>,
    ) {
        let Ok(mut rt_g) = self.inner.rt.lock() else {
            return;
        };
        let rt = &mut *rt_g;
        let Some(seg) = rt.live.get(transfer_id) else {
            return;
        };
        if seg.generation != generation {
            return;
        }
        let seg_base = seg.base;
        rt.live.remove(transfer_id);
        let Some(idx) = rt.transfers.iter().rposition(|t| t.id == transfer_id) else {
            return;
        };
        if matches!(
            rt.transfers[idx].state,
            TransferState::Cancelled | TransferState::Completed
        ) {
            return;
        }
        let base = base.min(seg_base);

        // 回滚未提交的半块；元数据进度若与分块起点不一致，以较小值为准
        let mut committed = base;
        let mut error = error;
        if let Some(mut meta) = self.load_upload_meta(upload_id) {
            if meta.received != base {
                committed = meta.received.min(base);
                meta.received = committed;
                meta.updated_at = util::now_ms();
                self.save_upload_meta(&meta);
            }
        }
        if let Err(e) = truncate_part(&self.upload_part_path(upload_id), committed) {
            if error.is_none() {
                error = Some(format!("回滚分块文件失败：{e}"));
            }
        }

        let now = util::now_ms();
        let (tc, action, detail) = {
            let t = &mut rt.transfers[idx];
            t.transferred = committed.min(t.total_size);
            t.speed_bps = 0.0;
            t.updated_at = now;
            t.finished_at = None;
            let (st, action, detail) = match error {
                Some(msg) => (TransferState::Failed, "fail", msg),
                None => (
                    TransferState::Interrupted,
                    "interrupted",
                    "上传连接中断（可续传）".to_string(),
                ),
            };
            t.state = st;
            t.last_error = Some(detail.clone());
            t.refresh_avg();
            (t.clone(), action, detail)
        };
        append_event(&self.inner.logs_dir, &tc, action, &detail);
        persist_transfers(&self.inner.data_dir, &rt.transfers);
    }

    /// 取消一次网页上传（按上传会话 ID）：清理分块文件并把传输记录标记为已取消。
    pub fn upload_cancel(&self, upload_id: &str) -> Result<Option<Transfer>, String> {
        if !is_valid_upload_id(upload_id) {
            return Err("上传会话不存在".into());
        }
        let tid = {
            let rt = self
                .inner
                .rt
                .lock()
                .map_err(|_| "状态锁不可用".to_string())?;
            rt.transfers
                .iter()
                .rev()
                .find(|t| t.item_id == upload_id && t.is_receive())
                .map(|t| t.id.clone())
        };
        match tid {
            Some(tid) => {
                let res = self.mark_cancelled(&tid);
                self.remove_upload_files(upload_id);
                match res {
                    Ok(t) => Ok(Some(t)),
                    Err(_) => Ok(None),
                }
            }
            None => {
                self.remove_upload_files(upload_id);
                Ok(None)
            }
        }
    }

    // ------------------------------------------------------------------ 收件箱

    pub fn inbox_view(&self) -> InboxView {
        scan_inbox(&self.inbox_dir())
    }

    /// 从收件箱删除一个已接收文件（只删 `data/inbox/` 下的普通文件）。
    pub fn remove_inbox_item(&self, id: &str) -> Result<String, String> {
        let view = scan_inbox(&self.inbox_dir());
        let Some(item) = view.items.into_iter().find(|i| i.id == id) else {
            return Err("收件箱中没有这个文件（可能已被移动或删除）".into());
        };
        fs::remove_file(self.inbox_dir().join(&item.name))
            .map_err(|e| format!("删除失败：{e}"))?;
        Ok(item.name)
    }

    // ------------------------------------------------------------------ 在线客户端

    pub fn add_client(&self, ip: String, user_agent: String, device: String) -> String {
        let mut rt = self.inner.rt.lock().unwrap();
        rt.seq = rt.seq.wrapping_add(1);
        let id = format!("c-{:x}-{:02x}", util::now_ms(), rt.seq & 0xff);
        let now = util::now_ms();
        rt.clients.insert(
            id.clone(),
            ClientInfo {
                id: id.clone(),
                ip,
                device,
                user_agent,
                connected_at: now,
                last_seen: now,
            },
        );
        id
    }

    pub fn touch_client(&self, id: &str) {
        if let Ok(mut rt) = self.inner.rt.lock() {
            if let Some(c) = rt.clients.get_mut(id) {
                c.last_seen = util::now_ms();
            }
        }
    }

    pub fn remove_client(&self, id: &str) {
        if let Ok(mut rt) = self.inner.rt.lock() {
            rt.clients.remove(id);
        }
    }

    // ------------------------------------------------------------------ 快照

    pub fn snapshot(&self) -> Snapshot {
        self.tick_live();
        let library = self.refresh_library_if_stale();
        let inbox = scan_inbox(&self.inbox_dir());

        let (active, history, clients, stats_rt) = {
            let mut rt = match self.inner.rt.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let mut active: Vec<Transfer> = rt
                .transfers
                .iter()
                .filter(|t| t.state == TransferState::Active)
                .cloned()
                .collect();
            active.sort_by(|a, b| b.started_at.cmp(&a.started_at));
            let mut history: Vec<Transfer> = rt
                .transfers
                .iter()
                .filter(|t| t.state != TransferState::Active)
                .cloned()
                .collect();
            history.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            history.truncate(HISTORY_LIMIT);
            let mut clients: Vec<ClientInfo> = rt.clients.values().cloned().collect();
            clients.sort_by(|a, b| b.connected_at.cmp(&a.connected_at));
            let sent_count = rt
                .transfers
                .iter()
                .filter(|t| t.state == TransferState::Completed && !t.is_receive())
                .count();
            let received_count = rt
                .transfers
                .iter()
                .filter(|t| t.state == TransferState::Completed && t.is_receive())
                .count();
            let stats_rt = Stats {
                active_count: active.len(),
                active_speed_bps: active.iter().map(|t| t.speed_bps).sum(),
                completed_count: sent_count + received_count,
                interrupted_count: rt
                    .transfers
                    .iter()
                    .filter(|t| t.state.is_resumable())
                    .count(),
                total_transferred: rt.transfers.iter().map(|t| t.transferred).sum(),
                online_clients: clients.len(),
                library_count: library.items.len(),
                library_bytes: library.total_bytes,
                sent_count,
                received_count,
                inbox_count: inbox.items.len(),
                inbox_bytes: inbox.total_bytes,
            };
            rt.clients.retain(|_, c| util::now_ms() - c.last_seen < 60_000);
            (active, history, clients, stats_rt)
        };

        let port = self.port();
        let server = ServerInfo {
            name: self.server_name(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            port,
            lan_urls: self.lan_urls(false),
            started_at: self.inner.started_at,
            uptime_secs: self.inner.started_instant.elapsed().as_secs(),
            symlink_ok: self.symlink_ok(),
            symlink_note: self.symlink_note(),
            library_dir: util::display_path(&self.inner.library_dir),
            logs_dir: util::display_path(&self.inner.logs_dir),
            data_dir: util::display_path(&self.inner.data_dir),
            accept_uploads: self.accept_uploads(),
            inbox_dir: util::display_path(&self.inner.data_dir.join("inbox")),
            os: std::env::consts::OS.to_string(),
        };

        Snapshot {
            server,
            library,
            inbox,
            active,
            history,
            clients,
            stats: stats_rt,
            symlink_ok: self.symlink_ok(),
            generated_at: util::now_ms(),
        }
    }
}

/// 扫描收件箱目录：只列出普通文件（子目录忽略），按修改时间倒序。
pub fn scan_inbox(dir: &Path) -> InboxView {
    let mut view = InboxView {
        dir: util::display_path(dir),
        refreshed_at: util::now_ms(),
        ..Default::default()
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return view;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.is_empty() {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified_at = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        view.items.push(InboxItem {
            id: util::item_id(&name),
            ext: util::ext_of(&name),
            size: meta.len(),
            modified_at,
            name,
        });
    }
    view.items.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| a.name.cmp(&b.name))
    });
    view.total_bytes = view.items.iter().map(|i| i.size).sum();
    view
}

/// 启动时清理没有对应可续传传输记录的上传分块 / 元数据（例如历史记录被裁剪掉的残留）。
fn cleanup_orphan_uploads(uploads_dir: &Path, transfers: &[Transfer]) {
    let Ok(entries) = fs::read_dir(uploads_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let stem = name
            .strip_suffix(".json.tmp")
            .or_else(|| name.strip_suffix(".json"))
            .or_else(|| name.strip_suffix(".part"));
        let Some(stem) = stem else {
            continue;
        };
        if !is_valid_upload_id(stem) {
            continue;
        }
        let alive = transfers.iter().any(|t| {
            t.is_receive()
                && t.item_id == stem
                && (t.state == TransferState::Active || t.state.is_resumable())
        });
        if !alive {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn prune_transfers(transfers: &mut Vec<Transfer>) {
    while transfers.len() > MAX_TRANSFERS {
        if let Some(pos) = transfers.iter().position(|t| t.state != TransferState::Active) {
            transfers.remove(pos);
        } else {
            break;
        }
    }
}

/// 读取数据目录 `state.json` 中保存的端口（没有配置时返回默认端口 8787）。
pub fn configured_port(data_dir: &Path) -> u16 {
    load_config(data_dir).port
}

fn load_config(data_dir: &Path) -> ConfigFile {
    let path = data_dir.join("state.json");
    let mut cfg: ConfigFile = fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if cfg.server_name.trim().is_empty() {
        cfg.server_name = default_server_name();
    }
    if cfg.port == 0 {
        cfg.port = default_port();
    }
    cfg
}

fn save_config(data_dir: &Path, cfg: &ConfigFile) {
    let _ = fs::create_dir_all(data_dir);
    if let Ok(json) = serde_json::to_vec_pretty(cfg) {
        let tmp = data_dir.join("state.json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, data_dir.join("state.json"));
        }
    }
}

fn load_transfers(data_dir: &Path) -> Vec<Transfer> {
    let path = data_dir.join("transfers.json");
    let mut list: Vec<Transfer> = fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let now = util::now_ms();
    for t in &mut list {
        t.speed_bps = 0.0;
        if t.state == TransferState::Active {
            // 上次进程退出时还处于活动状态的记录：标记为已中断（可续传）
            t.state = TransferState::Interrupted;
            t.finished_at = None;
            t.last_error = Some("服务曾退出，连接已中断（支持断点续传）".into());
            t.updated_at = now.min(t.updated_at.max(now - 1));
            t.refresh_avg();
        }
    }
    list.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    if list.len() > MAX_TRANSFERS {
        let drop_n = list.len() - MAX_TRANSFERS;
        list.drain(0..drop_n);
    }
    list
}

fn persist_transfers(data_dir: &Path, transfers: &[Transfer]) {
    if let Ok(json) = serde_json::to_vec_pretty(transfers) {
        let tmp = data_dir.join("transfers.json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, data_dir.join("transfers.json"));
        }
    }
}

fn action_label_zh(action: &str) -> &'static str {
    match action {
        "start" => "开始",
        "resume" => "续传",
        "complete" => "完成",
        "interrupted" => "中断",
        "cancel" => "取消",
        "fail" => "失败",
        _ => "事件",
    }
}

/// 追加写入结构化事件日志 `logs/transfers.jsonl` 与人类可读日志 `logs/transfers.log`。
fn append_event(logs_dir: &Path, t: &Transfer, action: &str, detail: &str) {
    let _ = fs::create_dir_all(logs_dir);
    let ev = TransferEvent {
        ts: util::now_ms(),
        action: action.to_string(),
        transfer_id: t.id.clone(),
        item_id: t.item_id.clone(),
        file_name: t.file_name.clone(),
        client_ip: t.client_ip.clone(),
        device: t.device.clone(),
        bytes: t.transferred,
        total: t.total_size,
        percent: t.percent(),
        segments: t.segments,
        resumed_from: t.resumed_from,
        detail: detail.to_string(),
        direction: t.direction.clone(),
    };
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join("transfers.jsonl"))
    {
        if let Ok(line) = serde_json::to_string(&ev) {
            let _ = writeln!(f, "{line}");
        }
    }
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join("transfers.log"))
    {
        let dir_tag = if t.is_receive() { "[接收]" } else { "" };
        let _ = writeln!(
            f,
            "[{}] [{}]{} {} · {} / {} ({:.1}%) · {} ({}) · 分段 {} · 续传自 {} · {} (#{})",
            util::format_datetime(ev.ts),
            action_label_zh(action),
            dir_tag,
            t.file_name,
            util::format_size(t.transferred),
            util::format_size(t.total_size),
            t.percent(),
            t.device,
            t.client_ip,
            t.segments,
            util::format_size(t.resumed_from),
            detail,
            t.id
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    static COUNTER: AtomicU32 = AtomicU32::new(1);

    fn fresh_state(tag: &str) -> (AppState, PathBuf) {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".runtime")
            .join("test-tmp")
            .join(format!("state-{tag}-{}-{n}", util::now_ms()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let state = AppState::new(base.join("data"), 0);
        (state, base)
    }

    fn begin(state: &AppState, item: &str, start: u64, total: u64, session: Option<&str>) -> Result<SegmentHandle, BeginError> {
        state.begin_segment(BeginSegment {
            item_id: "00000000000000aa".into(),
            file_name: format!("{item}.bin"),
            total,
            start,
            session: session.map(|s| s.to_string()),
            version_header: Some("100-1".into()),
            current_version: "100-1".into(),
            client_ip: "192.168.1.8".into(),
            user_agent: "Mozilla/5.0 Chrome/131".into(),
            device: "Chrome · Windows".into(),
            mode: if session.is_some() { "web".into() } else { "browser".into() },
        })
    }

    #[test]
    fn session_segments_merge_into_one_transfer_and_resume() {
        let (state, base) = fresh_state("merge");
        let h1 = begin(&state, "big", 0, 100, Some("sess-1")).unwrap();
        // 第一段发出 40 字节后被“暂停”（流被丢弃）
        h1.sent.store(40, Ordering::Relaxed);
        state.finish_segment(&h1.transfer_id, h1.generation, false, None);
        let t = state.transfer_by_id(&h1.transfer_id).unwrap();
        assert_eq!(t.state, TransferState::Interrupted);
        assert_eq!(t.transferred, 40);
        assert_eq!(t.segments, 1);

        // 同一 session 从 40 续传
        let h2 = begin(&state, "big", 40, 100, Some("sess-1")).unwrap();
        assert_eq!(h2.transfer_id, h1.transfer_id, "同一会话应合并为同一条传输记录");
        assert!(h2.resumed);
        let t = state.transfer_by_id(&h1.transfer_id).unwrap();
        assert_eq!(t.state, TransferState::Active);
        assert_eq!(t.segments, 2);
        assert_eq!(t.resumed_count, 1);
        assert_eq!(t.resumed_from, 40);
        assert_eq!(state.transfers_all().len(), 1);

        // 第二段发完
        h2.sent.store(60, Ordering::Relaxed);
        state.finish_segment(&h2.transfer_id, h2.generation, true, None);
        let t = state.transfer_by_id(&h1.transfer_id).unwrap();
        assert_eq!(t.state, TransferState::Completed);
        assert_eq!(t.transferred, 100);
        assert_eq!(t.segments, 2);
        assert_eq!(t.resumed_count, 1);
        assert!(t.finished_at.is_some());

        // 日志与快照持久化已写入
        assert!(state.events_path().exists());
        assert!(state.human_log_path().exists());
        let log = fs::read_to_string(state.human_log_path()).unwrap();
        assert!(log.contains("[开始]"));
        assert!(log.contains("[续传]"));
        assert!(log.contains("[完成]"));
        let persisted: Vec<Transfer> =
            serde_json::from_slice(&fs::read(state.transfers_path()).unwrap()).unwrap();
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].state, TransferState::Completed);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn browser_range_resume_matches_interrupted_transfer() {
        let (state, base) = fresh_state("browser");
        let h1 = begin(&state, "movie", 0, 1000, None).unwrap();
        h1.sent.store(300, Ordering::Relaxed);
        state.finish_segment(&h1.transfer_id, h1.generation, false, None);
        // 浏览器 / 下载器带 Range: bytes=300- 回来续传，无会话头
        let h2 = begin(&state, "movie", 300, 1000, None).unwrap();
        assert_eq!(h2.transfer_id, h1.transfer_id);
        let t = state.transfer_by_id(&h1.transfer_id).unwrap();
        assert_eq!(t.segments, 2);
        assert_eq!(t.resumed_count, 1);
        assert_eq!(t.resumed_from, 300);
        h2.sent.store(700, Ordering::Relaxed);
        state.finish_segment(&h2.transfer_id, h2.generation, true, None);
        assert_eq!(state.transfer_by_id(&h1.transfer_id).unwrap().state, TransferState::Completed);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn resumed_download_after_app_restart_reuses_history() {
        let (state, base) = fresh_state("restart");
        let h = begin(&state, "iso", 0, 500, Some("sess-r")).unwrap();
        h.sent.store(200, Ordering::Relaxed);
        state.finish_segment(&h.transfer_id, h.generation, false, None);
        let id = h.transfer_id.clone();
        // 模拟进程退出后重开：Active 记录会被标记为 Interrupted
        drop(state);
        let state2 = AppState::new(base.join("data"), 0);
        let t = state2.transfer_by_id(&id).unwrap();
        assert_eq!(t.state, TransferState::Interrupted);
        assert_eq!(t.transferred, 200);
        let h2 = begin(&state2, "iso", 200, 500, Some("sess-r")).unwrap();
        assert_eq!(h2.transfer_id, id);
        h2.sent.store(300, Ordering::Relaxed);
        state2.finish_segment(&h2.transfer_id, h2.generation, true, None);
        assert_eq!(state2.transfer_by_id(&id).unwrap().state, TransferState::Completed);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn version_mismatch_rejects_stale_resume() {
        let (state, base) = fresh_state("version");
        let h = begin(&state, "doc", 0, 100, Some("sess-v")).unwrap();
        h.sent.store(50, Ordering::Relaxed);
        state.finish_segment(&h.transfer_id, h.generation, false, None);
        let err = state
            .begin_segment(BeginSegment {
                item_id: "00000000000000aa".into(),
                file_name: "doc.bin".into(),
                total: 120,
                start: 50,
                session: Some("sess-v".into()),
                version_header: Some("120-2".into()),
                current_version: "120-2".into(),
                client_ip: "192.168.1.8".into(),
                user_agent: "Mozilla/5.0 Chrome/131".into(),
                device: "Chrome · Windows".into(),
                mode: "web".into(),
            })
            .unwrap_err();
        assert_eq!(err, BeginError::VersionMismatch);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cancel_marks_transfer_and_stream_cannot_overwrite_it() {
        let (state, base) = fresh_state("cancel");
        let h = begin(&state, "file", 0, 100, Some("sess-c")).unwrap();
        let t = state.mark_cancelled(&h.transfer_id).unwrap();
        assert_eq!(t.state, TransferState::Cancelled);
        // 之后流被丢弃：状态仍是 Cancelled
        state.finish_segment(&h.transfer_id, h.generation, false, None);
        assert_eq!(state.transfer_by_id(&h.transfer_id).unwrap().state, TransferState::Cancelled);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn snapshot_counts_and_clients() {
        let (state, base) = fresh_state("snap");
        let c1 = state.add_client("192.168.1.9".into(), "UA".into(), "Chrome · Windows".into());
        assert_eq!(state.snapshot().clients.len(), 1);
        state.remove_client(&c1);
        assert_eq!(state.snapshot().clients.len(), 0);
        let _ = fs::remove_dir_all(&base);
    }
}