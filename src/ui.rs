//! CPUI 原生界面：概览 / 内容库 / 收件箱 / 传输 / 传输日志 / 设置，共六个页面。

use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpui::{
    App, Color, ColorStop, FileDialog, GradientShape, IconName, Painter, Rect, Scrollbar, Sizing,
    Theme, Ui, Waker,
};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

use crate::model::{
    ClientInfo, LibraryItem, Snapshot, Transfer, TransferEvent, TransferState,
};
use crate::state::AppState;
use crate::util;

pub const BG: u32 = 0x0A111F;
pub const SIDEBAR: u32 = 0x0D1626;
pub const SURFACE: u32 = 0x111C2F;
pub const SURFACE_2: u32 = 0x17243A;
pub const LINE: u32 = 0x22314C;
pub const LINE_STRONG: u32 = 0x34496B;
pub const TEXT: u32 = 0xEAF2FF;
pub const TEXT_SOFT: u32 = 0xC4D2EA;
pub const MUTED: u32 = 0x8CA0BE;
pub const ACCENT: u32 = 0x3DDC97;
pub const ACCENT_HOVER: u32 = 0x63E6AC;
pub const ACCENT_ACTIVE: u32 = 0x2BBE7E;
pub const BLUE: u32 = 0x6FAEFF;
pub const AMBER: u32 = 0xF5B955;
pub const RED: u32 = 0xFF6B7A;
pub const VIOLET: u32 = 0xA78BFA;
pub const INK: u32 = 0x06131C;

const SIDEBAR_W: i32 = 232;
const TOPBAR_H: i32 = 70;

pub fn c(hex: u32) -> Color {
    Color::hex(hex)
}

pub fn linkdrop_theme() -> Theme {
    let mut t = Theme::dark();
    t.background = c(BG);
    t.foreground = c(TEXT);
    t.surface = c(SURFACE);
    t.muted = c(SURFACE_2);
    t.muted_foreground = c(MUTED);
    t.border = c(LINE);
    t.border_strong = c(LINE_STRONG);
    t.accent = c(ACCENT);
    t.accent_hover = c(ACCENT_HOVER);
    t.accent_active = c(ACCENT_ACTIVE);
    t.accent_foreground = c(INK);
    t.secondary = c(0x1B2A44);
    t.secondary_foreground = c(0xDDE8FA);
    t.ring = c(ACCENT);
    t.selection = c(0x163A36);
    t.danger = c(RED);
    t.success = c(ACCENT);
    t.warning = c(AMBER);
    t.font_size = 14.0;
    t.font_size_sm = 12.0;
    t.font_size_heading = 20.0;
    t.font_size_title = 24.0;
    t.radius_sm = 8.0;
    t.radius = 10.0;
    t.radius_lg = 14.0;
    t.spacing = 10.0;
    t
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Library,
    Inbox,
    Transfers,
    Logs,
    Settings,
}

#[derive(Clone, Copy)]
enum ToastKind {
    Info,
    Success,
    Error,
}

pub struct LinkApp {
    state: AppState,
    _rt: tokio::runtime::Handle,
    _tx: Sender<()>,
    _rx: Receiver<()>,
    waker_slot: Arc<Mutex<Option<Waker>>>,

    tab: Tab,
    nav_sel: Tab,
    snap: Option<Snapshot>,

    // 内容库
    search: String,
    confirm_remove: Option<String>,
    ask_add_dialog: bool,

    // 收件箱
    confirm_inbox_delete: Option<String>,

    // 传输
    transfer_filter: String,

    // 日志
    log_events: Vec<TransferEvent>,
    log_filter: String,
    log_loaded_at: i64,

    // 设置
    name_input: String,
    name_dirty: bool,
}

impl LinkApp {
    pub fn new(
        state: AppState,
        rt: tokio::runtime::Handle,
        tx: Sender<()>,
        rx: Receiver<()>,
        waker_slot: Arc<Mutex<Option<Waker>>>,
    ) -> Self {
        state.refresh_library();
        let name_input = state.server_name();
        let log_events = read_events(&state.events_path(), 600);
        Self {
            state,
            _rt: rt,
            _tx: tx,
            _rx: rx,
            waker_slot,
            tab: Tab::Overview,
            nav_sel: Tab::Overview,
            snap: None,
            search: String::new(),
            confirm_remove: None,
            ask_add_dialog: false,
            confirm_inbox_delete: None,
            transfer_filter: "all".into(),
            log_events,
            log_filter: "all".into(),
            log_loaded_at: util::now_ms(),
            name_input,
            name_dirty: false,
        }
    }

    fn primary_base_url(&self) -> String {
        let host = util::lan_ipv4().unwrap_or_else(|| "127.0.0.1".to_string());
        format!("http://{host}:{}", self.state.port())
    }

    fn download_url(&self, item: &LibraryItem) -> String {
        let enc: String = utf8_percent_encode(&item.name, NON_ALPHANUMERIC).to_string();
        format!("{}/d/{}/{}", self.primary_base_url(), item.id, enc)
    }

    fn toast(ui: &mut Ui<'_>, text: impl Into<String>, kind: ToastKind) {
        let toast = ui.toast(text.into());
        match kind {
            ToastKind::Info => {
                toast.primary();
            }
            ToastKind::Success => {
                toast.success();
            }
            ToastKind::Error => {
                toast.danger();
            }
        }
    }

    fn render(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().h_fill().bg(c(BG)).gap(0).children(|ui| {
            self.render_sidebar(ui);
            ui.column().w_fill().h_fill().gap(0).children(|ui| {
                self.render_topbar(ui);
                ui.column().w_fill().h_fill().p(22).gap(0).children(|ui| {
                    let Some(snap) = self.snap.clone() else {
                        return;
                    };
                    ui.scroll()
                        .w_fill()
                        .h_fill()
                        .scrollbar(Scrollbar::Auto)
                        .children(|ui| {
                            ui.column().w_fill().gap(14).pr(6).pb(10).children(|ui| match self.tab {
                                Tab::Overview => self.render_overview(ui, &snap),
                                Tab::Library => self.render_library(ui, &snap),
                                Tab::Inbox => self.render_inbox(ui, &snap),
                                Tab::Transfers => self.render_transfers(ui, &snap),
                                Tab::Logs => self.render_logs(ui),
                                Tab::Settings => self.render_settings(ui, &snap),
                            });
                        });
                });
            });
        });
    }

    // ------------------------------------------------------------------
    // 侧栏
    // ------------------------------------------------------------------

    fn render_sidebar(&mut self, ui: &mut Ui<'_>) {
        let Some(snap) = self.snap.clone() else {
            return;
        };
        let port = snap.server.port;
        let symlink_ok = snap.symlink_ok;
        let lan_url = snap
            .server
            .lan_urls
            .first()
            .cloned()
            .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
        let item_count = snap.stats.library_count;
        let inbox_count = snap.stats.inbox_count;
        let active_count = snap.stats.active_count;

        self.nav_sel = self.tab;
        ui.column()
            .w(SIDEBAR_W)
            .h_fill()
            .bg(c(SIDEBAR))
            .gap(0)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .h(78)
                    .px(16)
                    .items_center()
                    .gap(11)
                    .children(|ui| {
                        ui.canvas(40.0, 40.0).paint(|p| paint_logo(p, 40.0));
                        ui.column().gap(1).children(|ui| {
                            ui.text("LinkDrop").text_size(17.5).font_bold();
                            ui.text("链传 · 局域网文件传输").text_size(10.5).muted();
                        });
                    });
                ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                ui.scroll()
                    .w_fill()
                    .h_fill()
                    .scrollbar(Scrollbar::Auto)
                    .px(10)
                    .py(12)
                    .children(|ui| {
                        ui.column().w_fill().gap(2).children(|ui| {
                            ui.sidebar_label("工作台");
                            ui.sidebar_item(&mut self.nav_sel, Tab::Overview, "概览")
                                .icon(IconName::Layers);
                            ui.sidebar_item(&mut self.nav_sel, Tab::Library, "内容库")
                                .icon(IconName::FolderOpen)
                                .badge(item_count);
                            ui.sidebar_item(&mut self.nav_sel, Tab::Inbox, "收件箱")
                                .icon(IconName::Inbox)
                                .badge(inbox_count);
                            ui.sidebar_item(&mut self.nav_sel, Tab::Transfers, "传输")
                                .icon(IconName::DownloadLine)
                                .badge(active_count);
                            ui.sidebar_item(&mut self.nav_sel, Tab::Logs, "传输日志")
                                .icon(IconName::History);
                            ui.sidebar_label("系统");
                            ui.sidebar_item(&mut self.nav_sel, Tab::Settings, "设置")
                                .icon(IconName::Settings);
                        });
                    });
                ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                ui.column().w_fill().p(12).children(|ui| {
                    ui.column()
                        .w_fill()
                        .p(12)
                        .rounded(12)
                        .bg(c(SURFACE))
                        .gap(8)
                        .children(|ui| {
                            ui.row().w_fill().items_center().gap(8).children(|ui| {
                                dot(ui, c(ACCENT), 8.0);
                                ui.column().w_fill().gap(1).children(|ui| {
                                    ui.text("局域网服务运行中").text_size(12.0).font_semibold();
                                    ui.text(format!("监听 0.0.0.0:{port}")).text_size(10.5).muted();
                                });
                            });
                            ui.row().w_fill().items_center().gap(6).children(|ui| {
                                ui.column().w_fill().children(|ui| {
                                    ui.text(lan_url.clone())
                                        .text_size(11.0)
                                        .text_color(c(BLUE))
                                        .truncate();
                                });
                                if ui.button("复制").small().ghost().clicked() {
                                    ui.copy_text(lan_url.clone());
                                    ui.toast("已复制访问地址").success();
                                }
                            });
                            if symlink_ok {
                                pill(ui, "软链接权限 · 正常", c(ACCENT));
                            } else {
                                pill(ui, "软链接权限受限", c(AMBER));
                            }
                        });
                });
            });

        if self.nav_sel != self.tab {
            self.tab = self.nav_sel;
            self.confirm_remove = None;
            self.confirm_inbox_delete = None;
            if self.tab == Tab::Logs {
                self.log_loaded_at = 0;
            }
            if self.tab == Tab::Settings {
                self.name_dirty = false;
            }
        }
    }

    // ------------------------------------------------------------------
    // 顶栏
    // ------------------------------------------------------------------

    fn render_topbar(&mut self, ui: &mut Ui<'_>) {
        let Some(snap) = self.snap.clone() else {
            return;
        };
        let (title, subtitle) = page_meta(self.tab);
        ui.row()
            .w_fill()
            .h(TOPBAR_H)
            .px(24)
            .gap(10)
            .items_center()
            .bg(c(SIDEBAR))
            .children(|ui| {
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.text(title).text_size(19.0).font_bold().truncate();
                    ui.text(subtitle).text_size(11.5).muted().truncate();
                });
                ui.row()
                    .h(30)
                    .px(10)
                    .gap(6)
                    .items_center()
                    .rounded(15)
                    .bg(c(SURFACE))
                    .children(|ui| {
                        dot(ui, c(ACCENT), 7.0);
                        ui.text("服务运行中").text_size(11.5).muted();
                    });
                pill(ui, &format!("端口 {}", snap.server.port), c(BLUE));
                pill(
                    ui,
                    &format!("在线 {} 台设备", snap.stats.online_clients),
                    c(VIOLET),
                );
                if ui
                    .button("刷新")
                    .icon(IconName::Refresh)
                    .small()
                    .outline()
                    .clicked()
                {
                    self.state.refresh_library();
                    self.log_events = read_events(&self.state.events_path(), 600);
                    self.log_loaded_at = util::now_ms();
                    ui.toast("已刷新内容库与运行状态").primary();
                }
                if ui
                    .button("打开网页端")
                    .icon(IconName::ExternalLink)
                    .small()
                    .primary()
                    .clicked()
                {
                    open_url(&format!("http://127.0.0.1:{}", snap.server.port));
                }
            });
    }

    // ------------------------------------------------------------------
    // 概览
    // ------------------------------------------------------------------

    fn render_overview(&mut self, ui: &mut Ui<'_>, snap: &Snapshot) {
        let server = &snap.server;
        let stats = &snap.stats;
        let local_url = format!("http://127.0.0.1:{}", server.port);
        let lan_urls: Vec<String> = if server.lan_urls.is_empty() {
            vec![local_url.clone()]
        } else {
            server.lan_urls.clone()
        };

        // 欢迎 / 主视觉
        ui.row()
            .w_fill()
            .p(22)
            .rounded(18)
            .bg(c(0x0F2234))
            .gap(18)
            .children(|ui| {
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.row().gap(8).items_center().children(|ui| {
                        pill(ui, "软链接白名单", c(ACCENT));
                        pill(ui, "HTTP Range 断点续传", c(BLUE));
                        pill(ui, "实时进度 · 传输日志", c(VIOLET));
                        pill(ui, "电脑接收 · 收件箱", c(AMBER));
                    });
                    ui.text("局域网传文件，只传你放进内容库的那几项。")
                        .text_size(22.0)
                        .font_bold();
                    ui.text(
                        "内容库里的每个条目都是指向真实文件的软链接：源文件留在原地，不复制、不上传。\
                         只有仍能通过软链接校验的文件才会被提供下载；网页端支持暂停/继续，下载器直连同样可断点续传。\
                         同一局域网设备也能在网页端把文件发送到这台电脑，自动保存到独立收件箱，支持分块续传与日志。",
                    )
                    .text_size(12.5)
                    .text_color(c(TEXT_SOFT));
                    for (i, url) in lan_urls.iter().enumerate() {
                        let label = if i == 0 { "局域网访问" } else { "备用地址" };
                        ui.row().w_fill().items_center().gap(8).children(|ui| {
                            ui.text(label).text_size(11.0).muted().w(64.0);
                            ui.column().w_fill().children(|ui| {
                                ui.text(url.clone())
                                    .text_size(13.5)
                                    .font_semibold()
                                    .text_color(c(BLUE))
                                    .truncate();
                            });
                            if ui.button("复制").small().outline().icon(IconName::Copy).clicked() {
                                ui.copy_text(url.clone());
                                ui.toast("已复制局域网访问地址").success();
                            }
                            if ui.button("打开").small().primary().icon(IconName::ExternalLink).clicked() {
                                open_url(url);
                            }
                        });
                    }
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.text("本机访问").text_size(11.0).muted().w(64.0);
                        ui.text(local_url.clone()).text_size(12.0).text_color(c(TEXT_SOFT));
                        if ui.button("复制").small().ghost().icon(IconName::Copy).clicked() {
                            ui.copy_text(local_url.clone());
                            ui.toast("已复制本机地址").success();
                        }
                    });
                    ui.row().gap(8).children(|ui| {
                        if ui.button("添加文件到内容库").primary().icon(IconName::Plus).clicked() {
                            self.ask_add_dialog = true;
                        }
                        if ui.button("打开内容库目录").outline().icon(IconName::FolderOpen).clicked() {
                            open_folder(&server.library_dir);
                        }
                        if ui.button("打开收件箱").outline().icon(IconName::Inbox).clicked() {
                            self.tab = Tab::Inbox;
                            self.nav_sel = Tab::Inbox;
                        }
                        if ui.button("查看传输日志").ghost().icon(IconName::History).clicked() {
                            self.tab = Tab::Logs;
                            self.nav_sel = Tab::Logs;
                            self.log_loaded_at = 0;
                        }
                    });
                });
                ui.canvas(248.0, 168.0).paint(|p| paint_hero_art(p));
            });

        // 统计卡
        ui.row().w_fill().gap(12).children(|ui| {
            stat_card(
                ui,
                IconName::FolderOpen,
                c(ACCENT),
                "内容库文件",
                format!("{} 项", stats.library_count),
                format!("合计 {}", util::format_size(stats.library_bytes)),
            );
            stat_card(
                ui,
                IconName::Zap,
                c(BLUE),
                "正在传输",
                format!("{} 项", stats.active_count),
                if stats.active_count > 0 {
                    format!("当前速度 {}", util::format_speed(stats.active_speed_bps))
                } else {
                    "当前空闲".to_string()
                },
            );
            stat_card(
                ui,
                IconName::Success,
                c(VIOLET),
                "累计完成",
                format!("{} 次", stats.completed_count),
                format!(
                    "发送 {} · 接收 {} · 收件箱 {} 项",
                    stats.sent_count, stats.received_count, stats.inbox_count
                ),
            );
            stat_card(
                ui,
                IconName::Monitor,
                c(AMBER),
                "在线设备",
                format!("{} 台", stats.online_clients),
                format!("可续传记录 {} 条", stats.interrupted_count),
            );
        });

        // 进行中的传输 + 在线设备
        ui.row().w_fill().gap(14).children(|ui| {
            ui.column()
                .w_fill()
                .p(16)
                .rounded(16)
                .bg(c(SURFACE))
                .gap(10)
                .children(|ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.text("进行中的传输").text_size(15.5).font_bold();
                        if stats.active_count > 0 {
                            pill(
                                ui,
                                &format!("{} 项 · {}", stats.active_count, util::format_speed(stats.active_speed_bps)),
                                c(ACCENT),
                            );
                        }
                        ui.spacer();
                        if ui.button("查看全部").small().ghost().clicked() {
                            self.tab = Tab::Transfers;
                            self.nav_sel = Tab::Transfers;
                        }
                    });
                    if snap.active.is_empty() {
                        hint_box(
                            ui,
                            IconName::DownloadLine,
                            "当前没有进行中的传输",
                            "把内容库里的下载链接发给同一局域网的朋友，或让对方在网页端「发送到电脑」上传文件；传输一开始就会实时显示在这里。",
                        );
                    } else {
                        for t in &snap.active {
                            if active_card(ui, t) {
                                match self.state.mark_cancelled(&t.id) {
                                    Ok(_) => Self::toast(ui, format!("已取消：{}", t.file_name), ToastKind::Info),
                                    Err(e) => Self::toast(ui, e, ToastKind::Error),
                                }
                            }
                        }
                    }
                });
            ui.column()
                .w(340)
                .p(16)
                .rounded(16)
                .bg(c(SURFACE))
                .gap(10)
                .children(|ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.text("在线设备").text_size(15.5).font_bold();
                        pill(ui, &format!("{} 台在线", snap.clients.len()), c(BLUE));
                    });
                    if snap.clients.is_empty() {
                        hint_box(
                            ui,
                            IconName::Wifi,
                            "还没有设备打开网页端",
                            "同一局域网设备访问左侧地址即可出现在这里；连接状态由 WebSocket 实时维持。",
                        );
                    } else {
                        for cl in &snap.clients {
                            client_row(ui, cl);
                        }
                    }
                    ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                    ui.row().w_fill().items_center().gap(6).children(|ui| {
                        dot(ui, c(ACCENT), 6.0);
                        ui.text(format!("服务已运行 {}", util::format_elapsed(server.uptime_secs as f64)))
                            .text_size(11.0)
                            .muted();
                    });
                });
        });

        // 最近传输
        ui.column()
            .w_fill()
            .p(16)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(10)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text("最近传输").text_size(15.5).font_bold();
                    ui.spacer();
                    if ui.button("传输记录").small().ghost().icon(IconName::ArrowRight).clicked() {
                        self.tab = Tab::Transfers;
                        self.nav_sel = Tab::Transfers;
                    }
                });
                if snap.history.is_empty() {
                    hint_box(
                        ui,
                        IconName::History,
                        "还没有传输记录",
                        "内容库里的文件被下载，或网页端把文件发送到电脑收件箱后，都会在这里留下当前状态与进度，并同时写入 logs/ 下的传输日志。",
                    );
                } else {
                    for t in snap.history.iter().take(5) {
                        history_row(ui, t);
                    }
                }
            });
    }

    // ------------------------------------------------------------------
    // 内容库
    // ------------------------------------------------------------------

    fn render_library(&mut self, ui: &mut Ui<'_>, snap: &Snapshot) {
        let symlink_ok = snap.symlink_ok;
        let note = snap.server.symlink_note.clone();
        let library_dir = snap.server.library_dir.clone();
        let ignored = snap.library.ignored;
        let broken = snap.library.broken;

        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text("内容库白名单").text_size(17.0).font_bold();
                ui.text("只有本目录中的软链接指向的普通文件才可被下载；普通文件、文件夹和失效软链接一律忽略。")
                    .text_size(11.5)
                    .muted();
            });
            if ui.button("刷新").small().outline().icon(IconName::Refresh).clicked() {
                self.state.refresh_library();
                ui.toast("已重新扫描内容库").primary();
            }
            if ui.button("添加文件").small().primary().icon(IconName::Plus).clicked() {
                self.ask_add_dialog = true;
            }
        });

        if !symlink_ok {
            ui.column()
                .w_fill()
                .p(16)
                .rounded(14)
                .bg(c(0x2A2110))
                .gap(8)
                .children(|ui| {
                    ui.row().items_center().gap(8).children(|ui| {
                        ui.icon(IconName::Warning).size(16.0).text_color(c(AMBER));
                        ui.text("当前会话无法创建新的软链接").text_size(14.0).font_semibold().text_color(c(AMBER));
                    });
                    ui.text(format!(
                        "原因：{note}。你仍然可以传输已手工创建好的软链接；要让「添加文件」直接生效，请二选一：\
                         ① 关闭程序后右键以「管理员身份运行」；② 在 Windows 设置 → 系统 → 开发者选项里开启「开发人员模式」后重启本程序。"
                    ))
                    .text_size(12.0)
                    .text_color(c(TEXT_SOFT));
                    ui.row().gap(8).children(|ui| {
                        if ui.button("打开内容库目录").small().outline().icon(IconName::FolderOpen).clicked() {
                            open_folder(&library_dir);
                        }
                        if ui.button("复制内容库路径").small().outline().icon(IconName::Copy).clicked() {
                            ui.copy_text(library_dir.clone());
                            ui.toast("已复制内容库路径").success();
                        }
                    });
                });
        }

        if ignored > 0 || broken > 0 {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.icon(IconName::Info).size(14.0).text_color(c(AMBER));
                let mut parts = Vec::new();
                if ignored > 0 {
                    parts.push(format!("已忽略 {ignored} 个非软链接条目（普通文件 / 文件夹不会被传输）"));
                }
                if broken > 0 {
                    parts.push(format!("{broken} 个软链接已失效（目标被移动、删除或不是普通文件）"));
                }
                ui.text(parts.join(" · ")).text_size(11.5).text_color(c(AMBER));
            });
        }

        if let Some(id) = self.confirm_remove.clone() {
            let name = snap
                .library
                .items
                .iter()
                .find(|i| i.id == id)
                .map(|i| i.name.clone())
                .unwrap_or_else(|| "该条目".into());
            let mut do_remove = false;
            let mut cancel = false;
            ui.row()
                .w_fill()
                .p(14)
                .rounded(14)
                .bg(c(0x2A141B))
                .gap(10)
                .items_center()
                .children(|ui| {
                    ui.icon(IconName::Warning).size(18.0).text_color(c(RED));
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.text(format!("将「{name}」移出内容库？"))
                            .text_size(13.5)
                            .font_semibold();
                        ui.text("只会删除内容库目录里的软链接，磁盘上的源文件不会被删除；正在进行的下载会在下一次分块后中断。")
                            .text_size(11.5)
                            .muted();
                    });
                    if ui.button("确认移除").small().danger().icon(IconName::Trash).clicked() {
                        do_remove = true;
                    }
                    if ui.button("取消").small().outline().clicked() {
                        cancel = true;
                    }
                });
            if do_remove {
                match self.state.remove_item(&id) {
                    Ok(it) => {
                        Self::toast(ui, format!("已移出内容库：{}（源文件保留在原处）", it.name), ToastKind::Success);
                    }
                    Err(e) => {
                        Self::toast(ui, e.message(), ToastKind::Error);
                    }
                }
                self.confirm_remove = None;
            } else if cancel {
                self.confirm_remove = None;
            }
        }

        // 搜索框
        ui.row().w_fill().items_center().gap(10).children(|ui| {
            ui.text_input(&mut self.search)
                .placeholder("搜索文件名或源路径…")
                .icon(IconName::Search)
                .clearable()
                .w(340.0);
            let count = snap.library.items.len();
            ui.text(format!(
                "共 {count} 项 · 合计 {} · 刷新于 {}",
                util::format_size(snap.library.total_bytes),
                util::format_time_compact(snap.library.refreshed_at)
            ))
            .text_size(11.5)
            .muted();
        });

        let q = self.search.trim().to_lowercase();
        let items: Vec<LibraryItem> = snap
            .library
            .items
            .iter()
            .filter(|it| {
                q.is_empty()
                    || it.name.to_lowercase().contains(&q)
                    || it.target_path.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();

        if snap.library.items.is_empty() {
            ui.column()
                .w_fill()
                .p(24)
                .rounded(16)
                .bg(c(SURFACE))
                .children(|ui| {
                    let clicked = ui
                        .empty("内容库还是空的")
                        .icon(IconName::FolderOpen)
                        .description(
                            "点击「添加文件」选择要共享的文件，程序会在内容库目录里创建指向源文件的软链接；\
                             源文件不会被移动、复制或修改。也可以在资源管理器里用 mklink 手工放入软链接后点击刷新。",
                        )
                        .children(|ui| {
                            ui.button("添加文件").primary().icon(IconName::Plus).clicked()
                        });
                    if clicked {
                        self.ask_add_dialog = true;
                    }
                });
            return;
        }

        if items.is_empty() {
            ui.column()
                .w_fill()
                .p(24)
                .rounded(16)
                .bg(c(SURFACE))
                .children(|ui| {
                    ui.empty("没有匹配的文件")
                        .icon(IconName::Search)
                        .description("换一个关键词试试，或清空搜索框查看内容库中的全部条目。");
                });
            return;
        }

        for item in &items {
            let url = self.download_url(item);
            let (icon, color) = file_icon(&item.ext);
            ui.row()
                .w_fill()
                .p(14)
                .rounded(14)
                .bg(c(SURFACE))
                .gap(12)
                .items_center()
                .children(|ui| {
                    ui.row()
                        .w(42)
                        .h(42)
                        .items_center()
                        .justify_center()
                        .rounded(11)
                        .bg(color.alpha(0.14))
                        .children(|ui| {
                            ui.icon(icon).size(21.0).text_color(color);
                        });
                    ui.column().w_fill().gap(3).children(|ui| {
                        ui.row().items_center().gap(8).children(|ui| {
                            ui.text(&item.name).text_size(14.0).font_semibold().truncate();
                            pill(ui, &format!(".{}", if item.ext.is_empty() { "文件".into() } else { item.ext.clone() }), color);
                            if item.size == 0 {
                                pill(ui, "空文件", c(AMBER));
                            }
                        });
                        ui.text(format!("源文件：{}", item.target_path))
                            .text_size(11.0)
                            .muted()
                            .truncate();
                        ui.row().items_center().gap(12).children(|ui| {
                            ui.text(format!("大小 {}", util::format_size(item.size)))
                                .text_size(11.0)
                                .text_color(c(TEXT_SOFT));
                            ui.text(format!("修改于 {}", util::format_time_compact(item.modified_at)))
                                .text_size(11.0)
                                .text_color(c(TEXT_SOFT));
                            ui.text(format!("加入于 {}", util::format_time_compact(item.added_at)))
                                .text_size(11.0)
                                .muted();
                            ui.text(format!("ID {}", item.id)).text_size(10.5).muted();
                        });
                    });
                    ui.row().gap(6).items_center().children(|ui| {
                        if ui.button("复制链接").small().outline().icon(IconName::Copy).clicked() {
                            ui.copy_text(url.clone());
                            ui.toast(format!("已复制下载链接：{}", item.name)).success();
                        }
                        if ui.button("打开下载").small().ghost().icon(IconName::DownloadLine).clicked() {
                            open_url(&url);
                        }
                        if ui.button("移除").small().ghost().icon(IconName::Trash).clicked() {
                            self.confirm_remove = Some(item.id.clone());
                        }
                    });
                });
        }

        ui.text("提示：点击「打开下载」会在默认浏览器里直接下载（由浏览器或下载器自行管理断点续传）；如需页内暂停/继续，请让对方打开网页端。")
            .text_size(11.0)
            .muted();
    }

    // ------------------------------------------------------------------
    // 收件箱（电脑端接收网页上传的文件）
    // ------------------------------------------------------------------

    fn render_inbox(&mut self, ui: &mut Ui<'_>, snap: &Snapshot) {
        let inbox = &snap.inbox;
        let inbox_dir = snap.server.inbox_dir.clone();
        let accept = snap.server.accept_uploads;

        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text("电脑收件箱").text_size(17.0).font_bold();
                ui.text("同一局域网设备在网页端「发送到电脑」上传的文件会保存到这里；收件箱独立于内容库，不会自动进入内容库，也不会改动内容库里的源文件。")
                    .text_size(11.5)
                    .muted();
            });
            if ui.button("打开网页端").small().outline().icon(IconName::ExternalLink).clicked() {
                open_url(&format!("http://127.0.0.1:{}", snap.server.port));
            }
            if ui.button("打开收件目录").small().primary().icon(IconName::FolderOpen).clicked() {
                open_folder(&inbox_dir);
            }
        });

        ui.row().w_fill().items_center().gap(8).children(|ui| {
            if accept {
                pill(ui, "接收已开启 · 网页端可发送文件到这台电脑", c(ACCENT));
            } else {
                pill(ui, "接收已关闭 · 可在「设置」里重新开启", c(AMBER));
            }
            pill(
                ui,
                &format!(
                    "共 {} 个文件 · 合计 {}",
                    inbox.items.len(),
                    util::format_size(inbox.total_bytes)
                ),
                c(BLUE),
            );
            ui.spacer();
            if ui.button("复制目录路径").small().ghost().icon(IconName::Copy).clicked() {
                ui.copy_text(inbox_dir.clone());
                ui.toast("已复制收件箱路径").success();
            }
        });
        ui.text(format!("收件目录：{} · 接收记录同时写入传输日志，可在「传输」与「传输日志」页查看。", inbox.dir))
            .text_size(11.0)
            .muted()
            .truncate();

        if let Some(id) = self.confirm_inbox_delete.clone() {
            let name = inbox
                .items
                .iter()
                .find(|i| i.id == id)
                .map(|i| i.name.clone())
                .unwrap_or_else(|| "该文件".into());
            let mut do_delete = false;
            let mut cancel = false;
            ui.row()
                .w_fill()
                .p(14)
                .rounded(14)
                .bg(c(0x2A141B))
                .gap(10)
                .items_center()
                .children(|ui| {
                    ui.icon(IconName::Warning).size(18.0).text_color(c(RED));
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.text(format!("从收件箱删除「{name}」？"))
                            .text_size(13.5)
                            .font_semibold();
                        ui.text("只会删除收件箱目录里的这个已接收文件，不会影响内容库或源文件；此操作不可恢复。")
                            .text_size(11.5)
                            .muted();
                    });
                    if ui.button("确认删除").small().danger().icon(IconName::Trash).clicked() {
                        do_delete = true;
                    }
                    if ui.button("取消").small().outline().clicked() {
                        cancel = true;
                    }
                });
            if do_delete {
                match self.state.remove_inbox_item(&id) {
                    Ok(name) => Self::toast(ui, format!("已从收件箱删除：{name}"), ToastKind::Success),
                    Err(e) => Self::toast(ui, e, ToastKind::Error),
                }
                self.confirm_inbox_delete = None;
            } else if cancel {
                self.confirm_inbox_delete = None;
            }
        }

        if inbox.items.is_empty() {
            ui.column()
                .w_fill()
                .p(24)
                .rounded(16)
                .bg(c(SURFACE))
                .children(|ui| {
                    let clicked = ui
                        .empty("收件箱还是空的")
                        .icon(IconName::Inbox)
                        .description(
                            "让对方在同一局域网打开网页端，在「发送到电脑」里选择或拖入文件即可传到这里的收件箱；\
                             本机浏览器打开网页端同样可以测试。收件箱里的文件独立于内容库，不会自动加入内容库。",
                        )
                        .children(|ui| ui.button("用本机浏览器打开网页端").primary().icon(IconName::ExternalLink).clicked());
                    if clicked {
                        open_url(&format!("http://127.0.0.1:{}", snap.server.port));
                    }
                });
            return;
        }

        for it in &inbox.items {
            let (icon, color) = file_icon(&it.ext);
            let full_path = util::display_path(&self.state.inbox_dir().join(&it.name));
            let ext_text = if it.ext.is_empty() {
                "文件".to_string()
            } else {
                format!(".{}", it.ext)
            };
            ui.row()
                .w_fill()
                .p(14)
                .rounded(14)
                .bg(c(SURFACE))
                .gap(12)
                .items_center()
                .children(|ui| {
                    ui.row()
                        .w(42)
                        .h(42)
                        .items_center()
                        .justify_center()
                        .rounded(11)
                        .bg(color.alpha(0.14))
                        .children(|ui| {
                            ui.icon(icon).size(21.0).text_color(color);
                        });
                    ui.column().w_fill().gap(3).children(|ui| {
                        ui.row().items_center().gap(8).children(|ui| {
                            ui.text(&it.name).text_size(14.0).font_semibold().truncate();
                            pill(ui, &ext_text, color);
                            pill(ui, "已接收", c(ACCENT));
                            if it.size == 0 {
                                pill(ui, "空文件", c(AMBER));
                            }
                        });
                        ui.text(format!("保存在：{full_path}"))
                            .text_size(11.0)
                            .muted()
                            .truncate();
                        ui.text(format!(
                            "大小 {} · 接收于 {}（{}）",
                            util::format_size(it.size),
                            util::format_time_compact(it.modified_at),
                            util::format_relative(it.modified_at)
                        ))
                        .text_size(11.0)
                        .text_color(c(TEXT_SOFT));
                    });
                    ui.row().gap(6).items_center().children(|ui| {
                        if ui.button("打开").small().outline().icon(IconName::ExternalLink).clicked() {
                            open_url(&full_path);
                        }
                        if ui.button("复制路径").small().ghost().icon(IconName::Copy).clicked() {
                            ui.copy_text(full_path.clone());
                            ui.toast("已复制收件箱文件路径").success();
                        }
                        if ui.button("删除").small().ghost().icon(IconName::Trash).clicked() {
                            self.confirm_inbox_delete = Some(it.id.clone());
                        }
                    });
                });
        }

        ui.text("提示：收件箱里的文件不会被网页端修改或删除；如需分享给其他设备，请自行决定是否通过「添加文件」加入内容库（会创建指向它的软链接，且当前收件箱文件不会移动）。")
            .text_size(11.0)
            .muted();
    }

    // ------------------------------------------------------------------
    // 传输
    // ------------------------------------------------------------------

    fn render_transfers(&mut self, ui: &mut Ui<'_>, snap: &Snapshot) {
        let stats = &snap.stats;
        ui.row().w_fill().gap(12).children(|ui| {
            mini_stat(ui, IconName::Zap, c(BLUE), "进行中", format!("{} 项", stats.active_count), util::format_speed(stats.active_speed_bps));
            mini_stat(ui, IconName::Success, c(ACCENT), "已完成", format!("{} 次", stats.completed_count), format!("发送 {} · 接收 {} · 累计 {}", stats.sent_count, stats.received_count, util::format_size(stats.total_transferred)));
            mini_stat(ui, IconName::Pause, c(AMBER), "可续传", format!("{} 条", stats.interrupted_count), "中断 / 失败后保留断点".into());
            mini_stat(ui, IconName::History, c(VIOLET), "历史记录", format!("{} 条", snap.history.len()), format!("收件箱 {} 项", stats.inbox_count));
        });

        // 进行中
        ui.column()
            .w_fill()
            .p(16)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(10)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text("正在进行").text_size(15.5).font_bold();
                    if !snap.active.is_empty() {
                        pill(ui, &format!("{} 项 · {}", snap.active.len(), util::format_speed(stats.active_speed_bps)), c(ACCENT));
                    }
                });
                if snap.active.is_empty() {
                    hint_box(ui, IconName::DownloadLine, "当前没有进行中的传输", "开始下载，或让局域网设备在网页端「发送到电脑」上传文件后，这里会实时显示每个传输的进度、速度与剩余时间，可随时取消。");
                } else {
                    for t in &snap.active {
                        let cancel = active_card_inner(ui, t, c(SURFACE_2));
                        if cancel {
                            match self.state.mark_cancelled(&t.id) {
                                Ok(_) => Self::toast(ui, format!("已取消：{}", t.file_name), ToastKind::Info),
                                Err(e) => Self::toast(ui, e, ToastKind::Error),
                            }
                        }
                    }
                }
            });

        // 历史列表
        let filter = self.transfer_filter.clone();
        let mut filter_next = filter.clone();
        let changed = ui.segmented(&mut filter_next).children(|g| {
            g.item("all".to_string(), "全部");
            g.item("completed".to_string(), "已完成");
            g.item("resumable".to_string(), "已中断 · 可续传");
            g.item("cancelled".to_string(), "已取消");
            g.item("failed".to_string(), "失败");
        });
        if changed {
            self.transfer_filter = filter_next.clone();
        }
        let active_filter = self.transfer_filter.as_str();
        let filtered: Vec<&Transfer> = snap
            .history
            .iter()
            .filter(|t| match active_filter {
                "all" => true,
                "resumable" => t.state.is_resumable(),
                other => t.state.code() == other,
            })
            .collect();

        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.text("历史传输").text_size(15.5).font_bold();
            ui.text(format!("{} 条", filtered.len())).text_size(11.5).muted();
            ui.spacer();
            if ui.button("打开日志目录").small().ghost().icon(IconName::FolderOpen).clicked() {
                open_folder(&snap.server.logs_dir);
            }
        });

        if filtered.is_empty() {
            ui.column()
                .w_fill()
                .p(20)
                .rounded(16)
                .bg(c(SURFACE))
                .children(|ui| {
                    ui.empty("没有符合条件的传输记录")
                        .icon(IconName::History)
                        .description("切换上方筛选查看其它状态的传输记录。");
                });
            return;
        }

        ui.row().w_fill().items_center().gap(10).px(14).children(|ui| {
            ui.text("文件 / 方式").text_size(10.5).font_semibold().muted().w_fill();
            col_head(ui, "客户端", 132);
            col_head(ui, "进度", 160);
            col_head(ui, "状态", 120);
            col_head(ui, "最近活动", 120);
        });
        for t in filtered {
            history_row(ui, t);
        }
    }

    // ------------------------------------------------------------------
    // 传输日志
    // ------------------------------------------------------------------

    fn render_logs(&mut self, ui: &mut Ui<'_>) {
        if util::now_ms() - self.log_loaded_at > 1200 {
            self.log_events = read_events(&self.state.events_path(), 600);
            self.log_loaded_at = util::now_ms();
        }
        let events_path = util::display_path(&self.state.events_path());
        let human_path = util::display_path(&self.state.human_log_path());
        let logs_dir = util::display_path(&self.state.logs_dir());
        let day_ago = util::now_ms() - 86_400_000;
        let today_count = self.log_events.iter().filter(|e| e.ts >= day_ago).count();

        ui.column()
            .w_fill()
            .p(16)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(8)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text("结构化传输日志").text_size(15.0).font_bold();
                    pill(ui, &format!("内存缓存 {} 条 · 近 24 小时 {}", self.log_events.len(), today_count), c(BLUE));
                    ui.spacer();
                    if ui.button("刷新").small().outline().icon(IconName::Refresh).clicked() {
                        self.log_events = read_events(&self.state.events_path(), 600);
                        self.log_loaded_at = util::now_ms();
                    }
                    if ui.button("打开日志目录").small().outline().icon(IconName::FolderOpen).clicked() {
                        open_folder(&logs_dir);
                    }
                });
                ui.text("每次开始、续传、完成、中断、失败、取消（包括网页端发送到电脑的接收上传）都会追加写入日志：可读文本与 NDJSON 各一份，重启后仍可追溯；每条事件带「发送 / 接收」方向标记。")
                    .text_size(11.5)
                    .muted();
                for (label, path) in [("JSONL", events_path), ("文本", human_path)] {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        pill(ui, label, c(VIOLET));
                        ui.column().w_fill().children(|ui| {
                            ui.text(path.clone()).text_size(11.0).text_color(c(TEXT_SOFT)).truncate();
                        });
                        if ui.button("复制路径").small().ghost().icon(IconName::Copy).clicked() {
                            ui.copy_text(path.clone());
                            ui.toast("已复制日志路径").success();
                        }
                    });
                }
            });

        let mut filter_next = self.log_filter.clone();
        let changed = ui.segmented(&mut filter_next).children(|g| {
            g.item("all".to_string(), "全部事件");
            g.item("open".to_string(), "开始 / 续传");
            g.item("complete".to_string(), "完成");
            g.item("problem".to_string(), "中断 / 失败");
            g.item("cancel".to_string(), "取消");
        });
        if changed {
            self.log_filter = filter_next.clone();
        }

        let events: Vec<&TransferEvent> = self
            .log_events
            .iter()
            .filter(|e| match self.log_filter.as_str() {
                "all" => true,
                "open" => e.action == "start" || e.action == "resume",
                "complete" => e.action == "complete",
                "problem" => e.action == "interrupted" || e.action == "fail",
                "cancel" => e.action == "cancel",
                _ => true,
            })
            .collect();

        if events.is_empty() {
            ui.column()
                .w_fill()
                .p(20)
                .rounded(16)
                .bg(c(SURFACE))
                .children(|ui| {
                    ui.empty("暂无日志事件")
                        .icon(IconName::History)
                        .description("当内容库文件被下载，或网页端把文件发送到电脑收件箱时，传输事件会实时出现在这里。");
                });
            return;
        }

        ui.row().w_fill().items_center().gap(10).px(14).children(|ui| {
            col_head(ui, "时间", 142);
            col_head(ui, "动作", 66);
            ui.column().w_fill().children(|ui| {
                ui.text("文件 / 详情").text_size(10.5).font_semibold().muted();
            });
            col_head(ui, "设备", 140);
            col_head(ui, "进度", 120);
        });
        for ev in events {
            let (label, color) = action_style(&ev.action);
            ui.row()
                .w_fill()
                .items_center()
                .gap(10)
                .px(14)
                .py(9)
                .rounded(12)
                .bg(c(SURFACE))
                .children(|ui| {
                    ui.column().w(142).children(|ui| {
                        ui.text(util::format_time_compact(ev.ts))
                            .text_size(11.5)
                            .text_color(c(TEXT_SOFT));
                    });
                    ui.row().w(66).children(|ui| {
                        pill(ui, label, color);
                    });
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            let (dir_label, dir_color) = if ev.direction == "receive" {
                                ("接收", c(ACCENT))
                            } else {
                                ("发送", c(BLUE))
                            };
                            pill(ui, dir_label, dir_color);
                            ui.text(&ev.file_name).text_size(12.5).font_semibold().truncate();
                        });
                        let detail = if ev.detail.is_empty() {
                            format!("传输 {} · 第 {} 段", &ev.transfer_id[..ev.transfer_id.len().min(8)], ev.segments.max(1))
                        } else {
                            ev.detail.clone()
                        };
                        ui.text(detail).text_size(10.5).muted().truncate();
                    });
                    ui.column().w(140).gap(2).children(|ui| {
                        ui.text(&ev.device).text_size(11.5).text_color(c(TEXT_SOFT)).truncate();
                        ui.text(&ev.client_ip).text_size(10.5).muted().truncate();
                    });
                    ui.column().w(120).gap(2).children(|ui| {
                        ui.text(format!("{:.1}%", ev.percent)).text_size(11.5).font_semibold().text_color(color);
                        ui.text(format!(
                            "{} / {}",
                            util::format_size(ev.bytes),
                            util::format_size(ev.total)
                        ))
                        .text_size(10.5)
                        .muted()
                        .truncate();
                    });
                });
        }
    }

    // ------------------------------------------------------------------
    // 设置
    // ------------------------------------------------------------------

    fn render_settings(&mut self, ui: &mut Ui<'_>, snap: &Snapshot) {
        let server = &snap.server;
        let port = server.port;
        let lan_url = server
            .lan_urls
            .first()
            .cloned()
            .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
        let local_url = format!("http://127.0.0.1:{port}");

        if !self.name_dirty && self.name_input != server.name {
            self.name_input = server.name.clone();
        }

        // 服务
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(12)
            .children(|ui| {
                ui.row().items_center().gap(8).children(|ui| {
                    ui.text("服务").text_size(16.0).font_bold();
                    pill(ui, &format!("LinkDrop v{} · {}", server.version, server.os), c(BLUE));
                });
                ui.row().w_fill().items_center().gap(14).children(|ui| {
                    ui.column().w(250).gap(2).children(|ui| {
                        ui.text("服务名称").text_size(13.5).font_semibold();
                        ui.text("显示在网页端标题与在线设备看到的信息里，保存后即时生效。")
                            .text_size(11.5)
                            .muted();
                    });
                    let resp = ui
                        .text_input(&mut self.name_input)
                        .placeholder("例如：书房主机 · LinkDrop")
                        .w(340.0);
                    if resp.changed() {
                        self.name_dirty = true;
                    }
                    if ui.button("保存名称").small().primary().icon(IconName::Check).clicked() {
                        let name = self.name_input.trim().to_string();
                        if name.is_empty() {
                            Self::toast(ui, "服务名称不能为空", ToastKind::Error);
                        } else {
                            self.state.set_server_name(&name);
                            self.name_input = name;
                            self.name_dirty = false;
                            Self::toast(ui, "服务名称已保存到 state.json", ToastKind::Success);
                        }
                    }
                });
                ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                ui.row().w_fill().items_center().gap(14).children(|ui| {
                    ui.column().w(250).gap(2).children(|ui| {
                        ui.text("监听端口").text_size(13.5).font_semibold();
                        ui.text("默认 8787，被占用时自动顺延到下一个可用端口；可用启动参数 --port 指定。")
                            .text_size(11.5)
                            .muted();
                    });
                    pill(ui, &format!("当前端口 {port}"), c(ACCENT));
                    pill(ui, "监听地址 0.0.0.0", c(VIOLET));
                });
                ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                ui.row().w_fill().items_center().gap(14).children(|ui| {
                    ui.column().w(250).gap(2).children(|ui| {
                        ui.text("接收文件（收件箱）").text_size(13.5).font_semibold();
                        ui.text("允许同一局域网设备在网页端「发送到电脑」上传文件到独立收件箱；关闭后只保留内容库下载，已收到的文件不受影响。")
                            .text_size(11.5)
                            .muted();
                    });
                    let mut on = server.accept_uploads;
                    let label = if on {
                        "已开启 · 网页端可发送文件到收件箱"
                    } else {
                        "已关闭 · 不接收网页上传"
                    };
                    if ui.switch(&mut on, label).changed() {
                        self.state.set_accept_uploads(on);
                        Self::toast(
                            ui,
                            if on {
                                "已开启接收文件（收件箱）"
                            } else {
                                "已关闭接收文件（收件箱）"
                            },
                            ToastKind::Info,
                        );
                    }
                });
                for (label, url) in [("局域网", &lan_url), ("本机", &local_url)] {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        pill(ui, label, c(BLUE));
                        ui.column().w_fill().children(|ui| {
                            ui.text(url.clone()).text_size(12.5).text_color(c(TEXT_SOFT)).truncate();
                        });
                        if ui.button("复制").small().outline().icon(IconName::Copy).clicked() {
                            ui.copy_text(url.clone());
                            ui.toast("已复制访问地址").success();
                        }
                        if ui.button("打开网页端").small().primary().icon(IconName::ExternalLink).clicked() {
                            open_url(url);
                        }
                    });
                }
            });

        // 内容库与权限
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(10)
            .children(|ui| {
                ui.row().items_center().gap(8).children(|ui| {
                    ui.text("内容库与软链接权限").text_size(16.0).font_bold();
                    if snap.symlink_ok {
                        pill(ui, "可以创建软链接", c(ACCENT));
                    } else {
                        pill(ui, "当前会话无法创建软链接", c(AMBER));
                    }
                });
                path_row(ui, "内容库目录", &server.library_dir, true);
                if !snap.symlink_ok {
                    ui.column()
                        .w_fill()
                        .p(12)
                        .rounded(10)
                        .bg(c(0x2A2110))
                        .gap(4)
                        .children(|ui| {
                            ui.text(format!("检测结果：{}", server.symlink_note))
                                .text_size(12.0)
                                .text_color(c(AMBER));
                            ui.text("开启方式：① 关闭程序后右键「以管理员身份运行」；② Windows 设置 → 系统 → 开发者选项 → 打开「开发人员模式」，重启程序即可。")
                                .text_size(11.5)
                                .text_color(c(TEXT_SOFT));
                            ui.text("也可以手工创建软链接（在 cmd 中执行）：mklink \"<内容库目录>\\文件名\" \"<源文件路径>\"")
                                .text_size(11.5)
                                .muted();
                        });
                }
                ui.text("规则：下载入口每次请求都会重新扫描内容库并确认条目仍是软链接；网页端上传只能写入独立的收件箱目录（data/inbox），不会进入内容库，也不提供修改或删除内容库源文件的接口；移出内容库只删除软链接。")
                    .text_size(11.5)
                    .muted();
            });

        // 数据与日志
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(10)
            .children(|ui| {
                ui.text("数据与日志").text_size(16.0).font_bold();
                path_row(ui, "数据目录", &server.data_dir, true);
                path_row(ui, "日志目录", &server.logs_dir, true);
                path_row(ui, "收件箱目录", &server.inbox_dir, true);
                ui.text(format!(
                    "传输快照写入 {}；每次传输事件（含接收上传）追加到 logs/transfers.jsonl（结构化）与 logs/transfers.log（可读文本）。\
                     未完成的上传分块暂存在数据目录的 uploads/ 子目录，收完后移入 inbox/；临时文件、数据、收件箱与日志全部位于数据目录内，不写入系统盘。",
                    util::display_path(&self.state.transfers_path())
                ))
                .text_size(11.5)
                .muted();
            });

        // 断点续传说明
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(8)
            .children(|ui| {
                ui.text("断点续传与日志规则").text_size(16.0).font_bold();
                for line in [
                    "网页端下载使用分块 Range 请求并记录会话（X-LinkDrop-Session），暂停或断开后点「继续」从已下载字节续传，多段会合并为同一条传输记录。",
                    "浏览器 / 下载器直连同样支持 Range 与 If-Range：连接中断后重新请求会按客户端 IP、文件与已传偏移匹配历史中断记录并继续。",
                    "续传时服务端用版本令牌（大小 + 修改时间）校验文件未被替换；若文件已变化会返回 409，需要重新开始下载。",
                    "「发送到电脑」按 2 MiB 分块上传（PUT /api/uploads/{id}/data?offset=N），分块原子提交：未完成的半块在连接中断时自动回滚，暂停、断网、刷新页面或重启主机后都能从断点续传。",
                    "刷新网页后浏览器无法再直接读取本地文件：已保存的上传任务会提示「重新选择文件继续」，选中同一个文件（按文件名与大小校验）即可接着传。",
                    "「传输中」在连接存活时实时刷新进度与速度；连接断开记为「已中断 · 可续传」，读取源文件 / 写入分块出错记为「失败」，主动取消记为「已取消」；接收方向的事件同样写入日志并带「接收」标记。",
                ] {
                    ui.row().w_fill().gap(8).children(|ui| {
                        dot(ui, c(ACCENT), 5.0);
                        ui.text(line).text_size(12.0).text_color(c(TEXT_SOFT));
                    });
                }
            });
    }
}

impl App for LinkApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let waker = ui.waker();
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
        self.state.tick_live();
        self.snap = Some(self.state.snapshot());

        self.render(ui);

        // 文件选择框：在所有布局完成后打开，结果在关闭的那一帧返回
        if self.ask_add_dialog {
            self.ask_add_dialog = false;
            ui.show_file_dialog(
                "ld-add-files",
                FileDialog::open_files().title("选择要加入内容库的文件（将创建软链接）"),
            );
        }
        if let Some(paths) = ui.file_dialog_result("ld-add-files").map(|p| p.to_vec()) {
            let mut ok = 0usize;
            let mut errors: Vec<String> = Vec::new();
            for path in paths {
                match self.state.add_file(&path) {
                    Ok(item) => {
                        let _ = item;
                        ok += 1;
                    }
                    Err(e) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| util::display_path(&path));
                        errors.push(format!("{name}：{}", e.message()));
                    }
                }
            }
            if ok > 0 {
                let msg = format!("已加入内容库 {ok} 个文件（创建软链接）");
                Self::toast(ui, msg, ToastKind::Success);
            }
            for e in errors {
                Self::toast(ui, e, ToastKind::Error);
            }
        }

        ui.request_repaint_after(Duration::from_millis(250));
    }
}

// ---------------------------------------------------------------------------
// 页面级辅助
// ---------------------------------------------------------------------------

fn page_meta(tab: Tab) -> (&'static str, &'static str) {
    match tab {
        Tab::Overview => ("概览", "局域网服务状态、在线设备与正在进行中的收发传输，一眼掌握。"),
        Tab::Library => ("内容库", "通过软链接放入内容库的文件才能被局域网内的设备下载。"),
        Tab::Inbox => ("收件箱", "电脑端接收的文件：局域网设备在网页端「发送到电脑」上传后保存在这里。"),
        Tab::Transfers => ("传输", "实时传输进度、速度与历史记录（含网页上传接收）；中断后可续传。"),
        Tab::Logs => ("传输日志", "持久化的传输事件流，带发送 / 接收方向，可追溯到每次开始、续传、完成与中断。"),
        Tab::Settings => ("设置", "服务名称、访问地址、接收开关、内容库路径与软链接权限说明。"),
    }
}

fn dot(ui: &mut Ui<'_>, color: Color, size: f32) {
    ui.canvas(size, size).paint(move |p| {
        p.rounded(Rect::new(0.0, 0.0, size, size), size * 0.5, color);
    });
}

fn pill(ui: &mut Ui<'_>, text: &str, color: Color) {
    ui.row()
        .px(8)
        .h(21)
        .items_center()
        .rounded(10)
        .bg(color.alpha(0.16))
        .children(|ui| {
            ui.text(text).text_size(10.5).font_medium().text_color(color);
        });
}

fn col_head(ui: &mut Ui<'_>, text: &str, width: i32) {
    ui.row().w(width).children(|ui| {
        ui.text(text).text_size(10.5).font_semibold().muted();
    });
}

fn stat_card(ui: &mut Ui<'_>, icon: IconName, color: Color, label: &str, value: String, sub: String) {
    ui.column()
        .w_fill()
        .p(15)
        .rounded(14)
        .bg(c(SURFACE))
        .gap(7)
        .children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.row()
                    .w(28)
                    .h(28)
                    .items_center()
                    .justify_center()
                    .rounded(8)
                    .bg(color.alpha(0.14))
                    .children(|ui| {
                        ui.icon(icon).size(15.0).text_color(color);
                    });
                ui.text(label).text_size(12.0).muted();
            });
            ui.text(value).text_size(22.0).font_bold().tabular_nums(true);
            ui.text(sub).text_size(11.0).muted().truncate();
        });
}

fn mini_stat(ui: &mut Ui<'_>, icon: IconName, color: Color, label: &str, value: String, sub: String) {
    ui.row()
        .w_fill()
        .p(14)
        .rounded(14)
        .bg(c(SURFACE))
        .gap(10)
        .items_center()
        .children(|ui| {
            ui.row()
                .w(34)
                .h(34)
                .items_center()
                .justify_center()
                .rounded(10)
                .bg(color.alpha(0.14))
                .children(|ui| {
                    ui.icon(icon).size(17.0).text_color(color);
                });
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(label).text_size(11.0).muted();
                ui.text(value).text_size(16.0).font_bold();
                ui.text(sub).text_size(10.5).muted().truncate();
            });
        });
}

fn hint_box(ui: &mut Ui<'_>, icon: IconName, title: &str, desc: &str) {
    ui.row()
        .w_fill()
        .p(14)
        .rounded(12)
        .bg(c(0x0E192B))
        .gap(10)
        .items_center()
        .children(|ui| {
            ui.icon(icon).size(20.0).text_color(c(MUTED));
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(title).text_size(12.5).font_semibold().text_color(c(TEXT_SOFT));
                ui.text(desc).text_size(11.0).muted();
            });
        });
}

fn path_row(ui: &mut Ui<'_>, label: &str, path: &str, openable: bool) {
    ui.row().w_fill().items_center().gap(8).children(|ui| {
        ui.text(label).text_size(11.5).muted().w(74.0);
        ui.column().w_fill().children(|ui| {
            ui.text(path.to_string())
                .text_size(12.0)
                .text_color(c(TEXT_SOFT))
                .truncate();
        });
        if ui.button("复制").small().outline().icon(IconName::Copy).clicked() {
            ui.copy_text(path.to_string());
            ui.toast("已复制路径").success();
        }
        if openable && ui.button("打开目录").small().outline().icon(IconName::FolderOpen).clicked() {
            open_folder(path);
        }
    });
}

fn state_color(state: TransferState) -> Color {
    match state {
        TransferState::Active => c(BLUE),
        TransferState::Completed => c(ACCENT),
        TransferState::Interrupted => c(AMBER),
        TransferState::Failed => c(RED),
        TransferState::Cancelled => c(MUTED),
    }
}

fn state_pill(ui: &mut Ui<'_>, state: TransferState) {
    pill(ui, state.label_zh(), state_color(state));
}

fn mode_label(mode: &str) -> &'static str {
    match mode {
        "web" => "网页端 · 分块续传",
        "upload" => "网页上传 · 分块续传",
        "browser" => "浏览器 / 下载器直连",
        _ => "接口直连",
    }
}

fn direction_pill(ui: &mut Ui<'_>, direction: &str) {
    if direction == "receive" {
        pill(ui, "接收", c(ACCENT));
    } else {
        pill(ui, "发送", c(BLUE));
    }
}

fn action_style(action: &str) -> (&'static str, Color) {
    match action {
        "start" => ("开始", c(BLUE)),
        "resume" => ("续传", c(VIOLET)),
        "complete" => ("完成", c(ACCENT)),
        "interrupted" => ("中断", c(AMBER)),
        "fail" => ("失败", c(RED)),
        "cancel" => ("取消", c(MUTED)),
        _ => ("事件", c(MUTED)),
    }
}

fn file_icon(ext: &str) -> (IconName, Color) {
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" | "heic" => {
            (IconName::FileImage, c(VIOLET))
        }
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "flv" | "m4v" => {
            (IconName::FileVideo, c(BLUE))
        }
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "opus" => (IconName::FileAudio, c(ACCENT)),
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "zst" => (IconName::FileArchive, c(AMBER)),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "c" | "cpp" | "h" | "hpp" | "json"
        | "toml" | "yaml" | "yml" | "html" | "css" | "sh" | "ps1" | "bat" | "java" | "kt" | "swift"
        | "sql" | "xml" => (IconName::FileCode, c(0x7DD3FC)),
        "txt" | "md" | "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "csv" | "log" => {
            (IconName::FileText, c(0xF0ABFC))
        }
        _ => (IconName::File, c(MUTED)),
    }
}

fn progress_bar(ui: &mut Ui<'_>, frac: f32, color: Color, height: f32) {
    let f = frac.clamp(0.0, 1.0);
    ui.canvas(Sizing::FILL, height).paint(move |p| {
        let (w, h) = p.size();
        p.rounded(Rect::new(0.0, 0.0, w, h), h * 0.5, c(SURFACE_2));
        if f > 0.0 {
            let fw = (w * f).clamp(h.min(w), w);
            let stops = [
                ColorStop::new(color, 0.0),
                ColorStop::new(color.mix(c(0xFFFFFF), 0.28), 1.0),
            ];
            p.fill_gradient(
                Rect::new(0.0, 0.0, fw, h),
                h * 0.5,
                GradientShape::Linear(0.0),
                &stops,
            );
        }
    });
}

/// 进行中的传输卡片。返回 true 表示用户点击了「取消传输」。
fn active_card_inner(ui: &mut Ui<'_>, t: &Transfer, bg: Color) -> bool {
    let mut cancel = false;
    let pct = t.percent();
    let frac = (pct / 100.0) as f32;
    let eta = if t.speed_bps > 1.0 {
        let remain = t.total_size.saturating_sub(t.transferred) as f64;
        util::format_clock(remain / t.speed_bps)
    } else {
        "—".to_string()
    };
    let (icon, color) = file_icon(&util::ext_of(&t.file_name));
    let bar_color = if t.state == TransferState::Active {
        c(BLUE)
    } else {
        state_color(t.state)
    };

    ui.column().w_fill().p(14).rounded(12).bg(bg).gap(9).children(|ui| {
        ui.row().w_fill().items_center().gap(10).children(|ui| {
            ui.row()
                .w(36)
                .h(36)
                .items_center()
                .justify_center()
                .rounded(10)
                .bg(color.alpha(0.14))
                .children(|ui| {
                    ui.icon(icon).size(18.0).text_color(color);
                });
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(&t.file_name).text_size(13.5).font_semibold().truncate();
                ui.text(format!(
                    "{} · {} · {}",
                    t.device,
                    t.client_ip,
                    mode_label(&t.mode)
                ))
                .text_size(11.0)
                .muted()
                .truncate();
            });
            ui.row().gap(8).items_center().children(|ui| {
                if t.is_receive() {
                    pill(ui, "接收", c(ACCENT));
                }
                if t.resumed_count > 0 {
                    pill(ui, &format!("已续传 ×{}", t.resumed_count), c(VIOLET));
                }
                pill(ui, "传输中", bar_color);
                if ui.button("取消传输").small().outline().icon(IconName::Close).clicked() {
                    cancel = true;
                }
            });
        });
        progress_bar(ui, frac, bar_color, 8.0);
        ui.row().w_fill().items_center().gap(14).children(|ui| {
            ui.text(format!("{pct:.1}%"))
                .text_size(16.0)
                .font_bold()
                .tabular_nums(true)
                .text_color(c(TEXT));
            ui.text(format!(
                "{} / {}",
                util::format_size(t.transferred),
                util::format_size(t.total_size)
            ))
            .text_size(11.5)
            .text_color(c(TEXT_SOFT))
            .tabular_nums(true);
            ui.spacer();
            ui.row().gap(5).items_center().children(|ui| {
                ui.icon(IconName::Zap).size(13.0).text_color(c(BLUE));
                ui.text(util::format_speed(t.speed_bps))
                    .text_size(11.5)
                    .text_color(c(BLUE))
                    .tabular_nums(true);
            });
            ui.row().gap(5).items_center().children(|ui| {
                ui.icon(IconName::Timer).size(13.0).text_color(c(MUTED));
                ui.text(format!("剩余 {eta}")).text_size(11.5).muted().tabular_nums(true);
            });
        });
    });
    cancel
}

fn active_card(ui: &mut Ui<'_>, t: &Transfer) -> bool {
    active_card_inner(ui, t, c(SURFACE_2))
}

fn client_row(ui: &mut Ui<'_>, cl: &ClientInfo) {
    ui.row().w_fill().items_center().gap(9).children(|ui| {
        ui.row()
            .w(30)
            .h(30)
            .items_center()
            .justify_center()
            .rounded(9)
            .bg(c(BLUE).alpha(0.14))
            .children(|ui| {
                ui.icon(IconName::Globe).size(15.0).text_color(c(BLUE));
            });
        ui.column().w_fill().gap(1).children(|ui| {
            ui.text(&cl.device).text_size(12.0).font_semibold().truncate();
            ui.text(format!("{} · 连接于 {}", cl.ip, util::format_time_compact(cl.connected_at)))
                .text_size(10.5)
                .muted()
                .truncate();
        });
        ui.column().gap(2).children(|ui| {
            pill(ui, "在线", c(ACCENT));
            ui.text(util::format_relative(cl.last_seen)).text_size(10.0).muted();
        });
    });
}

fn history_row(ui: &mut Ui<'_>, t: &Transfer) {
    let (icon, color) = file_icon(&util::ext_of(&t.file_name));
    let state_col = state_color(t.state);
    let elapsed = ((t.finished_at.unwrap_or(t.updated_at) - t.started_at) as f64 / 1000.0).max(0.0);
    let mut sub = format!("{} · 用时 {}", mode_label(&t.mode), util::format_elapsed(elapsed));
    if t.resumed_count > 0 {
        sub.push_str(&format!(
            " · 续传 ×{}（自 {}）",
            t.resumed_count,
            util::format_size(t.resumed_from)
        ));
    } else if t.segments > 1 {
        sub.push_str(&format!(" · {} 段", t.segments));
    }
    ui.row()
        .w_fill()
        .items_center()
        .gap(10)
        .px(14)
        .py(10)
        .rounded(12)
        .bg(c(SURFACE))
        .children(|ui| {
            ui.row()
                .w(34)
                .h(34)
                .items_center()
                .justify_center()
                .rounded(9)
                .bg(color.alpha(0.14))
                .children(|ui| {
                    ui.icon(icon).size(17.0).text_color(color);
                });
            ui.column().w_fill().gap(2).children(|ui| {
                ui.row().items_center().gap(6).children(|ui| {
                    direction_pill(ui, &t.direction);
                    ui.text(&t.file_name).text_size(12.5).font_semibold().truncate();
                    if t.resumed_count > 0 {
                        pill(ui, "已续传", c(VIOLET));
                    }
                });
                ui.text(sub).text_size(10.5).muted().truncate();
            });
            ui.column().w(132).gap(2).children(|ui| {
                ui.text(&t.device).text_size(11.5).text_color(c(TEXT_SOFT)).truncate();
                ui.text(&t.client_ip).text_size(10.5).muted().truncate();
            });
            ui.column().w(160).gap(5).children(|ui| {
                progress_bar(ui, (t.percent() / 100.0) as f32, state_col, 5.0);
                ui.text(format!(
                    "{} / {} · {:.1}%",
                    util::format_size(t.transferred),
                    util::format_size(t.total_size),
                    t.percent()
                ))
                .text_size(10.5)
                .muted()
                .truncate()
                .tabular_nums(true);
            });
            ui.row().w(120).children(|ui| {
                state_pill(ui, t.state);
            });
            ui.column().w(120).gap(2).children(|ui| {
                ui.text(util::format_time_compact(t.updated_at))
                    .text_size(11.5)
                    .text_color(c(TEXT_SOFT));
                ui.text(util::format_relative(t.updated_at))
                    .text_size(10.5)
                    .muted();
            });
        });
}

// ---------------------------------------------------------------------------
// 文件与进程
// ---------------------------------------------------------------------------

fn read_events(path: &Path, limit: usize) -> Vec<TransferEvent> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<TransferEvent>(line.trim()).ok())
        .take(limit)
        .collect()
}

fn open_url(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

fn open_folder(path: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

// ---------------------------------------------------------------------------
// 自绘图形
// ---------------------------------------------------------------------------

fn paint_logo(p: &mut Painter<'_>, s: f32) {
    let stops = [
        ColorStop::new(c(0x173457), 0.0),
        ColorStop::new(c(0x0C1B2F), 1.0),
    ];
    p.fill_gradient(
        Rect::new(0.0, 0.0, s, s),
        s * 0.28,
        GradientShape::Linear(135.0),
        &stops,
    );
    // 两枚相扣的链环
    let r = s * 0.19;
    let width = s * 0.075;
    p.circle((s * 0.40, s * 0.52), r, width, c(ACCENT));
    p.circle((s * 0.60, s * 0.48), r, width, c(BLUE));
    p.rounded(
        Rect::new(s * 0.455, s * 0.455, s * 0.09, s * 0.09),
        s * 0.045,
        c(0xE8F8FF),
    );
}

fn paint_hero_art(p: &mut Painter<'_>) {
    let (w, h) = p.size();
    let stops = [
        ColorStop::new(c(0x15405C), 0.0),
        ColorStop::new(c(0x0A1A2C), 1.0),
    ];
    p.fill_gradient(
        Rect::new(0.0, 0.0, w, h),
        22.0,
        GradientShape::Linear(135.0),
        &stops,
    );
    // 底部柔光
    p.rounded(
        Rect::new(w * 0.16, h * 0.30, w * 0.68, h * 0.48),
        40.0,
        c(ACCENT).alpha(0.07),
    );
    // 左侧源文件卡片
    let card_a = Rect::new(w * 0.07, h * 0.16, 44.0, 56.0);
    p.rounded(card_a, 9.0, c(TEXT).alpha(0.13));
    p.rounded(Rect::new(card_a.x + 9.0, card_a.y + 11.0, 26.0, 4.0), 2.0, c(ACCENT).alpha(0.85));
    p.rounded(Rect::new(card_a.x + 9.0, card_a.y + 21.0, 18.0, 4.0), 2.0, c(TEXT).alpha(0.35));
    p.rounded(Rect::new(card_a.x + 9.0, card_a.y + 31.0, 22.0, 4.0), 2.0, c(TEXT).alpha(0.25));
    // 右侧软链接卡片（虚线边框感 + 链环）
    let card_b = Rect::new(w - 44.0 - w * 0.07, h * 0.44, 44.0, 56.0);
    p.rounded(card_b, 9.0, c(BLUE).alpha(0.16));
    p.circle((card_b.x + 15.0, card_b.y + 28.0), 6.5, 2.6, c(BLUE));
    p.circle((card_b.x + 27.0, card_b.y + 28.0), 6.5, 2.6, c(ACCENT));
    // 中央相扣双环
    let cx = w * 0.5;
    let cy = h * 0.45;
    p.circle((cx - 15.0, cy), 27.0, 9.0, c(ACCENT));
    p.circle((cx + 15.0, cy), 27.0, 9.0, c(BLUE));
    p.rounded(Rect::new(cx - 5.0, cy - 5.0, 10.0, 10.0), 5.0, c(0xEAF7FF));
    // 传送带：点状弧线 + 箭头
    let mut i = 0;
    while i < 16 {
        let t = i as f32 / 15.0;
        let x = w * 0.14 + t * w * 0.66;
        let y = h * 0.84 + (t * std::f32::consts::PI).sin() * -7.0;
        let color = if i % 2 == 0 { c(ACCENT) } else { c(BLUE) };
        p.rounded(Rect::new(x, y, 5.5, 5.5), 2.75, color.alpha(0.35 + 0.55 * t));
        i += 1;
    }
    // 箭头三角
    let ax = w * 0.85;
    let ay = h * 0.84;
    p.line((ax - 12.0, ay - 6.0), (ax, ay), 2.5, c(ACCENT));
    p.line((ax - 12.0, ay + 6.0), (ax, ay), 2.5, c(ACCENT));
}