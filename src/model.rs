//! 数据模型：内容库条目、传输记录、在线设备、实时快照与日志事件。

use serde::{Deserialize, Serialize};

fn default_one() -> u32 {
    1
}

/// 传输方向缺省值：老记录（v1.0 及之前）都是「内容库 → 客户端」的发送方向。
pub fn default_direction() -> String {
    "send".into()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    Active,
    Completed,
    Interrupted,
    Failed,
    Cancelled,
}

impl TransferState {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Active => "传输中",
            Self::Completed => "已完成",
            Self::Interrupted => "已中断 · 可续传",
            Self::Failed => "失败",
            Self::Cancelled => "已取消",
        }
    }

    pub fn is_resumable(self) -> bool {
        matches!(self, Self::Interrupted | Self::Failed)
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// 内容库条目：`library/` 下指向真实文件的软链接。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LibraryItem {
    /// 条目名（软链接文件名）的 FNV-1a 64 位十六进制。
    pub id: String,
    /// 展示名 = 软链接文件名。
    pub name: String,
    pub size: u64,
    /// 目标文件修改时间（毫秒时间戳）。
    pub modified_at: i64,
    /// 软链接自身创建/修改时间。
    pub added_at: i64,
    /// 目标文件规范化路径（可读形式）。
    pub target_path: String,
    /// 版本令牌 `{size}-{mtime_ms}`：断点续传时校验文件未被替换。
    pub version: String,
    pub ext: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LibraryView {
    pub items: Vec<LibraryItem>,
    pub total_bytes: u64,
    /// 内容库目录里被忽略的非软链接条目数量（普通文件 / 文件夹等）。
    pub ignored: u32,
    /// 悬空或目标不是普通文件的软链接数量。
    pub broken: u32,
    pub refreshed_at: i64,
}

/// 收件箱里的一个已接收文件（`data/inbox/` 下的普通文件，独立于内容库）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct InboxItem {
    /// 文件名的 FNV-1a 64 位十六进制。
    pub id: String,
    pub name: String,
    pub size: u64,
    pub modified_at: i64,
    pub ext: String,
}

/// 电脑端收件箱视图：局域网设备通过网页端发送到本机的文件都落在这里。
#[derive(Clone, Debug, Serialize, Default)]
pub struct InboxView {
    pub dir: String,
    pub items: Vec<InboxItem>,
    pub total_bytes: u64,
    pub refreshed_at: i64,
}

/// 一条传输记录（一次会话 / 一次下载或一次网页上传接收），可跨多个分块续传。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transfer {
    pub id: String,
    pub item_id: String,
    pub file_name: String,
    pub total_size: u64,
    /// 已经传输的字节数（活动传输会实时刷新）。
    pub transferred: u64,
    pub state: TransferState,
    pub client_ip: String,
    pub device: String,
    pub user_agent: String,
    #[serde(default)]
    pub session: Option<String>,
    pub started_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
    /// 当前速度（字节/秒），空闲时为 0。
    #[serde(default)]
    pub speed_bps: f64,
    /// 平均速度（完成或中断时的 已传输 / 耗时）。
    #[serde(default)]
    pub avg_bps: f64,
    /// 合并进本记录的 HTTP Range 分段数量。
    #[serde(default = "default_one")]
    pub segments: u32,
    /// 最近一次续传的起始偏移。
    #[serde(default)]
    pub resumed_from: u64,
    /// 续传次数。
    #[serde(default)]
    pub resumed_count: u32,
    /// 首次请求的起始偏移（非 0 表示从历史残余处续传）。
    #[serde(default)]
    pub initial_offset: u64,
    #[serde(default)]
    pub last_error: Option<String>,
    /// `web`（页内断点续传会话）/ `browser`（浏览器或下载器直连）/ `api`。
    #[serde(default)]
    pub mode: String,
    /// 传输开始（或最近续传）时目标文件的版本令牌，用于校验续传一致性。
    #[serde(default)]
    pub version: String,
    /// 传输方向：`send`（内容库 → 客户端）/ `receive`（客户端网页上传 → 电脑收件箱）。
    #[serde(default = "default_direction")]
    pub direction: String,
}

impl Transfer {
    pub fn percent(&self) -> f64 {
        crate::util::format_percent(self.transferred, self.total_size)
    }

    pub fn is_active(&self) -> bool {
        self.state == TransferState::Active
    }

    /// 是否为「电脑端接收」方向的传输（网页上传到本机收件箱）。
    pub fn is_receive(&self) -> bool {
        self.direction == "receive"
    }

    /// 计算并填充平均速度。
    pub fn refresh_avg(&mut self) {
        let end = self.finished_at.unwrap_or(self.updated_at);
        let secs = ((end - self.started_at) as f64 / 1000.0).max(0.001);
        if self.transferred > 0 {
            self.avg_bps = self.transferred as f64 / secs;
        }
    }
}

/// 在线网页客户端（WebSocket 连接）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientInfo {
    pub id: String,
    pub ip: String,
    pub device: String,
    pub user_agent: String,
    pub connected_at: i64,
    pub last_seen: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub port: u16,
    pub lan_urls: Vec<String>,
    pub started_at: i64,
    pub uptime_secs: u64,
    pub symlink_ok: bool,
    pub symlink_note: String,
    pub library_dir: String,
    pub logs_dir: String,
    pub data_dir: String,
    /// 电脑端是否允许局域网设备通过网页端发送文件到收件箱。
    pub accept_uploads: bool,
    /// 收件箱目录（接收到的文件保存在这里，独立于内容库）。
    pub inbox_dir: String,
    pub os: String,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct Stats {
    pub active_count: usize,
    pub active_speed_bps: f64,
    /// 已完成传输总数（发送 + 接收）。
    pub completed_count: usize,
    pub interrupted_count: usize,
    /// 历史累计传输字节数（含进行中，发送 + 接收）。
    pub total_transferred: u64,
    pub online_clients: usize,
    pub library_count: usize,
    pub library_bytes: u64,
    /// 已完成的发送（内容库 → 客户端）次数。
    pub sent_count: usize,
    /// 已完成的接收（网页上传 → 电脑收件箱）次数。
    pub received_count: usize,
    pub inbox_count: usize,
    pub inbox_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub server: ServerInfo,
    pub library: LibraryView,
    pub inbox: InboxView,
    pub active: Vec<Transfer>,
    pub history: Vec<Transfer>,
    pub clients: Vec<ClientInfo>,
    pub stats: Stats,
    pub symlink_ok: bool,
    pub generated_at: i64,
}

/// 追加写入 `logs/transfers.jsonl` 的传输事件。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferEvent {
    pub ts: i64,
    /// start / resume / complete / interrupted / cancel / fail
    pub action: String,
    pub transfer_id: String,
    pub item_id: String,
    pub file_name: String,
    pub client_ip: String,
    pub device: String,
    pub bytes: u64,
    pub total: u64,
    pub percent: f64,
    pub segments: u32,
    pub resumed_from: u64,
    pub detail: String,
    #[serde(default = "default_direction")]
    pub direction: String,
}