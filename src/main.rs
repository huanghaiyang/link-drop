#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! LinkDrop 链传 —— 桌面端入口：CPUI 原生界面 + 内置局域网 HTTP 服务。

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use linkdrop::server;
use linkdrop::state::{self, AppState};
use linkdrop::ui::{LinkApp, linkdrop_theme};
use linkdrop::util;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut port_arg: Option<u16> = None;
    let mut data_arg: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--port" if i + 1 < args.len() => {
                port_arg = args[i + 1].parse::<u16>().ok().filter(|p| *p != 0);
                i += 1;
            }
            "--data-dir" if i + 1 < args.len() => {
                data_arg = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    let data_dir = data_arg.unwrap_or_else(util::resolve_data_dir);
    let _ = std::fs::create_dir_all(data_dir.join("tmp"));
    // 遵守“不向 C 盘写临时文件”：把进程 TEMP/TMP 指到数据目录内
    unsafe {
        std::env::set_var("TEMP", data_dir.join("tmp"));
        std::env::set_var("TMP", data_dir.join("tmp"));
    }

    let preferred_port = port_arg.unwrap_or_else(|| state::configured_port(&data_dir));
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .thread_name("linkdrop-net")
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            write_boot_log(&data_dir, &format!("创建网络运行时失败：{e}"));
            return;
        }
    };

    let app_state = AppState::new(data_dir.clone(), preferred_port);
    let actual = match rt.block_on(server::serve(app_state.clone(), preferred_port)) {
        Ok((addr, handle)) => {
            // 服务句柄由后台运行时托管；GUI 退出时整体 shutdown
            std::mem::forget(handle);
            addr.port()
        }
        Err(e) => {
            write_boot_log(&data_dir, &format!("启动 HTTP 服务失败：{e}"));
            return;
        }
    };
    write_boot_log(
        &data_dir,
        &format!(
            "启动 LinkDrop v{}：端口 {}，数据目录 {}",
            env!("CARGO_PKG_VERSION"),
            actual,
            util::display_path(&data_dir)
        ),
    );

    let (tx, rx) = mpsc::channel();
    let waker_slot: Arc<Mutex<Option<cpui::Waker>>> = Arc::new(Mutex::new(None));
    let app = LinkApp::new(app_state, rt.handle().clone(), tx, rx, waker_slot);

    let mut options = cpui::Options::new("LinkDrop 链传")
        .size(1320.0, 850.0)
        .min_size(1080.0, 700.0)
        .theme(linkdrop_theme());
    if let Some(icon) = cpui::Bitmap::from_rgba(256, 256, include_bytes!("../assets/icon_256.rgba").to_vec()) {
        options = options.icon(icon);
    }
    let _ = cpui::run(options, app);
    rt.shutdown_timeout(Duration::from_millis(600));
}

fn write_boot_log(data_dir: &std::path::Path, message: &str) {
    use std::io::Write;
    let logs = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&logs);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("app.log"))
    {
        let _ = writeln!(f, "[{}] {message}", util::format_datetime(util::now_ms()));
    }
}