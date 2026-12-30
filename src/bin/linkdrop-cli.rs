//! LinkDrop 链传 —— 命令行 / 无界面服务入口（控制台程序）。
//!
//! 用法：
//!   linkdrop-cli                     显示帮助
//!   linkdrop-cli --web [--port N]    只启动局域网 HTTP 服务（无桌面界面）
//!   linkdrop-cli --add <文件>...      把文件放入内容库（创建软链接）
//!   linkdrop-cli --list              列出内容库条目
//!   linkdrop-cli --remove <ID|名称>   从内容库移除条目（只删除软链接）
//!
//! 任何子命令都支持 `--data-dir <目录>` 指定数据目录。

use std::path::PathBuf;
use std::time::Duration;

use linkdrop::model::TransferState;
use linkdrop::server;
use linkdrop::state::{self, AppState};
use linkdrop::util;

const HELP: &str = r#"LinkDrop 链传 —— 局域网软链内容库文件传输站（命令行 / 无界面服务）

用法：
  linkdrop-cli --web [--port N]      只启动局域网 HTTP 服务（Ctrl+C 退出）
  linkdrop-cli --add <文件>...        把电脑里的文件放入内容库（在 library/ 下创建软链接）
  linkdrop-cli --list                列出内容库条目
  linkdrop-cli --remove <ID|名称>     从内容库移除条目（只删除软链接，不删除原文件）
  linkdrop-cli --help / --version

通用选项：
  --data-dir <目录>   指定数据目录（默认：调试构建在项目 .runtime/data，发布版在 exe 同级 data）
  --port <N>          指定监听端口（默认读取 data/state.json，其次 8787；被占用时自动顺延）

说明：
  内容库里的每一项都是指向真实文件的软链接。只有 library/ 下的软链接能被局域网网页下载；
  普通文件、文件夹放进 library/ 会被忽略，也不会出现在下载列表里。
  Windows 创建软链接需要管理员权限或开启“开发人员模式”。
"#;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut data_dir: Option<PathBuf> = None;
    let mut port_arg: Option<u16> = None;
    let mut web = false;
    let mut list = false;
    let mut add_paths: Vec<PathBuf> = Vec::new();
    let mut remove_keys: Vec<String> = Vec::new();
    // args[0] 是可执行文件路径，从第一个真正的参数开始解析。
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return;
            }
            "--version" | "-V" => {
                println!("LinkDrop 链传 v{}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--web" => web = true,
            "--list" => list = true,
            "--data-dir" if i + 1 < args.len() => {
                data_dir = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--port" if i + 1 < args.len() => {
                port_arg = args[i + 1].parse::<u16>().ok().filter(|p| *p != 0);
                i += 1;
            }
            "--add" => {
                i += 1;
                while i < args.len() && !args[i].starts_with("--") {
                    add_paths.push(PathBuf::from(&args[i]));
                    i += 1;
                }
                continue;
            }
            "--remove" => {
                i += 1;
                while i < args.len() && !args[i].starts_with("--") {
                    remove_keys.push(args[i].clone());
                    i += 1;
                }
                continue;
            }
            other => {
                eprintln!("未知参数：{other}\n");
                println!("{HELP}");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let data_dir = data_dir.unwrap_or_else(util::resolve_data_dir);
    let _ = std::fs::create_dir_all(data_dir.join("tmp"));
    unsafe {
        std::env::set_var("TEMP", data_dir.join("tmp"));
        std::env::set_var("TMP", data_dir.join("tmp"));
    }

    let preferred_port = port_arg.unwrap_or_else(|| state::configured_port(&data_dir));
    let app_state = AppState::new(data_dir.clone(), preferred_port);

    let mut exit_code = 0;

    if !add_paths.is_empty() {
        for path in &add_paths {
            match app_state.add_file(path) {
                Ok(item) => println!(
                    "已放入内容库：{}  →  {}（{}，ID {}）",
                    item.name,
                    item.target_path,
                    util::format_size(item.size),
                    item.id
                ),
                Err(e) => {
                    eprintln!("加入失败 {}：{e}", path.display());
                    exit_code = 1;
                }
            }
        }
    }

    if !remove_keys.is_empty() {
        let view = app_state.refresh_library();
        for key in &remove_keys {
            let id = if util::is_valid_id(key) {
                key.clone()
            } else {
                match view.items.iter().find(|it| &it.name == key) {
                    Some(it) => it.id.clone(),
                    None => {
                        eprintln!("移除失败：内容库里没有名为“{key}”的条目");
                        exit_code = 1;
                        continue;
                    }
                }
            };
            match app_state.remove_item(&id) {
                Ok(item) => println!("已移出内容库（只删除了软链接）：{}（ID {}）", item.name, item.id),
                Err(e) => {
                    eprintln!("移除失败 {key}：{e}");
                    exit_code = 1;
                }
            }
        }
    }

    if list {
        let view = app_state.refresh_library();
        println!(
            "内容库：{} 项，共 {}（目录 {}）",
            view.items.len(),
            util::format_size(view.total_bytes),
            util::display_path(app_state.library_dir())
        );
        if view.ignored > 0 {
            println!("注意：忽略了 {} 个非软链接条目（普通文件 / 文件夹不能传输）", view.ignored);
        }
        if view.broken > 0 {
            println!("注意：有 {} 个悬空或目标不是普通文件的软链接", view.broken);
        }
        for it in &view.items {
            println!(
                "  {}  {:>10}  {}  ->  {}",
                it.id,
                util::format_size(it.size),
                it.name,
                it.target_path
            );
        }
    }

    if web {
        if exit_code != 0 {
            std::process::exit(exit_code);
        }
        run_web(app_state, preferred_port);
        return;
    }

    if add_paths.is_empty() && remove_keys.is_empty() && !list {
        println!("{HELP}");
    }
    std::process::exit(exit_code);
}

fn run_web(app_state: AppState, preferred_port: u16) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("linkdrop-net")
        .enable_all()
        .build()
        .expect("创建 tokio 运行时失败");
    rt.block_on(async {
        match server::serve(app_state.clone(), preferred_port).await {
            Ok((addr, _handle)) => {
                let port = addr.port();
                println!("LinkDrop 链传 v{} 已启动", env!("CARGO_PKG_VERSION"));
                println!("  本机访问：http://127.0.0.1:{port}");
                for url in app_state.lan_urls(true) {
                    if !url.contains("127.0.0.1") {
                        println!("  局域网访问：{url}");
                    }
                }
                println!("  内容库目录：{}", util::display_path(app_state.library_dir()));
                println!("  收件箱目录：{}", util::display_path(&app_state.inbox_dir()));
                println!("  传输日志：{}", util::display_path(&app_state.events_path()));
                if !app_state.symlink_ok() {
                    println!("  提示：{}", app_state.symlink_note());
                }
                println!("按 Ctrl+C 退出。");
                let _ = tokio::signal::ctrl_c().await;
            }
            Err(e) => {
                eprintln!("启动 HTTP 服务失败：{e}");
                std::process::exit(1);
            }
        }
    });
    rt.shutdown_timeout(Duration::from_millis(500));

    // 避免未使用告警
    let _ = TransferState::Active;
}