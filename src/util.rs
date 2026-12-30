//! LinkDrop 公共工具：时间 / 大小 / 速度格式化、ID、UA 解析、局域网地址、数据目录。

use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn format_datetime(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => "-".into(),
    }
}

/// 列表里用的紧凑时间：今天只显示时间，否则显示月-日 时:分。
pub fn format_time_compact(ms: i64) -> String {
    let Some(dt) = Local.timestamp_millis_opt(ms).single() else {
        return "-".into();
    };
    let today = Local::now().date_naive();
    if dt.date_naive() == today {
        dt.format("%H:%M:%S").to_string()
    } else if dt.date_naive().format("%Y").to_string() == today.format("%Y").to_string() {
        dt.format("%m-%d %H:%M").to_string()
    } else {
        dt.format("%Y-%m-%d %H:%M").to_string()
    }
}

pub fn format_relative(ts: i64) -> String {
    let d = (now_ms() - ts).max(0) / 1000;
    if d < 10 {
        "刚刚".into()
    } else if d < 60 {
        format!("{d} 秒前")
    } else if d < 3600 {
        format!("{} 分钟前", d / 60)
    } else if d < 86_400 {
        format!("{} 小时前", d / 3600)
    } else if d < 86_400 * 30 {
        format!("{} 天前", d / 86_400)
    } else {
        format_datetime(ts)
    }
}

/// 以 1024 为进位的容量文本，例如 `12.4 MB`。
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

pub fn format_speed(bps: f64) -> String {
    if !bps.is_finite() || bps <= 0.0 {
        return "0 B/s".into();
    }
    format!("{}/s", format_size(bps as u64))
}

/// 时钟风格时长 `mm:ss` / `h:mm:ss`。
pub fn format_clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let sec = s % 60;
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m:02}:{sec:02}")
    }
}

/// 人类可读的用时，例如 `3.2 秒`、`1 分 24 秒`、`2 小时 5 分`。
pub fn format_elapsed(secs: f64) -> String {
    let s = secs.max(0.0);
    if s < 60.0 {
        format!("{s:.1} 秒")
    } else if s < 3600.0 {
        let m = (s / 60.0).floor() as u64;
        let sec = (s % 60.0).round() as u64;
        if m >= 60 {
            format!("{m} 分")
        } else {
            format!("{m} 分 {sec:02} 秒")
        }
    } else {
        let h = (s / 3600.0).floor() as u64;
        let m = ((s % 3600.0) / 60.0).floor() as u64;
        format!("{h} 小时 {m} 分")
    }
}

pub fn format_percent(done: u64, total: u64) -> f64 {
    if total == 0 {
        if done == 0 { 100.0 } else { 0.0 }
    } else {
        ((done as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
    }
}

/// FNV-1a 64 位散列：用于把内容库条目名映射为稳定的短 ID（无额外依赖）。
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 内容库条目 ID：条目名（软链接文件名）的 16 位十六进制 FNV-1a。
pub fn item_id(name: &str) -> String {
    format!("{:016x}", fnv1a64(name.as_bytes()))
}

pub fn is_valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 去掉 Windows `\\?\` 逐字前缀，得到方便展示的普通路径。
pub fn display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.to_string()
    }
}

/// 按扩展名返回 Content-Type。
pub fn mime_for_ext(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "txt" | "log" | "md" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "zip" => "application/zip",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "gz" | "tgz" => "application/gzip",
        "exe" | "msi" => "application/octet-stream",
        _ => "application/octet-stream",
    }
}

/// 内容库条目的扩展名（小写、无点）。
pub fn ext_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 12 => {
            ext.to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

/// 把 User-Agent 压成简短可读的设备标签，例如 `Chrome · Windows`。
pub fn device_label(ua: &str) -> String {
    let lower = ua.to_ascii_lowercase();
    if ua.trim().is_empty() {
        return "未知设备".into();
    }
    let browser = if lower.contains("edg/") || lower.contains("edgios") || lower.contains("edga") {
        "Edge"
    } else if lower.contains("opr/") || lower.contains("opera") {
        "Opera"
    } else if lower.contains("firefox/") || lower.contains("fxios") {
        "Firefox"
    } else if lower.contains("chrome/") || lower.contains("crios") {
        "Chrome"
    } else if lower.contains("safari/") {
        "Safari"
    } else if lower.contains("curl/") {
        "curl"
    } else if lower.contains("powershell") {
        "PowerShell"
    } else if lower.contains("python") {
        "Python"
    } else if lower.contains("okhttp") {
        "OkHttp"
    } else {
        "HTTP 客户端"
    };
    let os = if lower.contains("windows") {
        "Windows"
    } else if lower.contains("android") {
        "Android"
    } else if lower.contains("iphone") || lower.contains("ipad") || lower.contains("ios") {
        "iOS"
    } else if lower.contains("mac os") || lower.contains("macintosh") {
        "macOS"
    } else if lower.contains("linux") {
        "Linux"
    } else {
        ""
    };
    if os.is_empty() {
        browser.to_string()
    } else {
        format!("{browser} · {os}")
    }
}

/// 远端 IP 的展示形式（IPv6 环回归并为 IPv4 环回）。
pub fn normalize_ip(ip: &str) -> String {
    if ip == "::1" || ip == "[::1]" {
        "127.0.0.1".into()
    } else if let Some(rest) = ip.strip_prefix("::ffff:") {
        rest.to_string()
    } else {
        ip.to_string()
    }
}

/// 探测本机首选局域网 IPv4 地址（UDP connect 不会真的发包）。
pub fn lan_ipv4() -> Option<String> {
    for target in ["8.8.8.8:80", "10.255.255.255:1", "192.168.1.1:80", "1.1.1.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    let ip = addr.ip();
                    if ip.is_ipv4() && !ip.is_loopback() && !ip.is_unspecified() {
                        return Some(ip.to_string());
                    }
                }
            }
        }
    }
    None
}

/// 运行数据目录：
/// - 优先 `LINKDROP_DATA_DIR` 环境变量；
/// - 调试构建放项目下的 `.runtime/data`（不写 C 盘临时目录）；
/// - 发布构建放 exe 同级的 `data`。
pub fn resolve_data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("LINKDROP_DATA_DIR") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    if cfg!(debug_assertions) {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".runtime").join("data")
    } else if let Ok(exe) = std::env::current_exe() {
        exe.parent()
            .map(|p| p.join("data"))
            .unwrap_or_else(|| PathBuf::from("data"))
    } else {
        PathBuf::from("data")
    }
}

/// 清理文件名里不适合出现在 ASCII 回退字段中的字符；纯中文名回退为 `download.<ext>`。
pub fn ascii_fallback_name(name: &str) -> String {
    let sanitize = |s: &str| -> String {
        s.chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '+' | '(' | ')') {
                    ch
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mapped = sanitize(name);
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
    let stem_has_alnum = stem.chars().any(|c| c.is_ascii_alphanumeric());
    if stem_has_alnum && !mapped.trim_matches('_').is_empty() {
        return mapped;
    }
    match name.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()) => {
            format!("download.{ext}")
        }
        _ => "download".into(),
    }
}

/// 清理网页上传文件名：去掉路径部分与非法字符，规避 Windows 保留设备名与结尾点/空格。
/// 结果永远不会包含路径分隔符，也不能为空。
pub fn sanitize_upload_name(raw: &str) -> String {
    // 只取最后一段文件名，杜绝路径穿越（同时兼容 / 与 \）
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let mut cleaned: String = base
        .chars()
        .map(|ch| match ch {
            c if (c as u32) < 0x20 || c == '\u{7f}' => '_',
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c => c,
        })
        .collect();
    // Windows 会吃掉结尾的点和空格
    while cleaned.ends_with('.') || cleaned.ends_with(' ') {
        cleaned.pop();
    }
    let cleaned = cleaned.trim_start().to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "未命名文件".into();
    }

    // 限制长度（按字符），尽量保留扩展名
    const MAX_CHARS: usize = 160;
    let mut name = cleaned;
    if name.chars().count() > MAX_CHARS {
        let ext = ext_of(&name);
        let suffix = if ext.is_empty() {
            String::new()
        } else {
            format!(".{ext}")
        };
        let keep = MAX_CHARS.saturating_sub(suffix.chars().count()).max(1);
        let stem: String = name.chars().take(keep).collect();
        let stem = stem.trim_end_matches(['.', ' ']).to_string();
        name = format!("{stem}{suffix}");
    }

    // Windows 保留设备名（CON / PRN / AUX / NUL / COM1-9 / LPT1-9）：在主干后加下划线
    let (stem, rest) = match name.find('.') {
        Some(i) => (&name[..i], &name[i..]),
        None => (name.as_str(), ""),
    };
    let upper = stem.trim().to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && upper.as_bytes()[3].is_ascii_digit());
    if reserved {
        return format!("{stem}_{rest}");
    }
    name
}

/// 在目录里为一个新文件挑选不冲突的名字：`name`、`name (2).ext`、`name (3).ext` …
pub fn unique_file_name(dir: &Path, name: &str) -> String {
    if !dir.join(name).exists() {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 2..100_000u32 {
        let candidate = format!("{stem} ({n}){ext}");
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
    format!("{stem}-{}{ext}", now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_speeds() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_size(12 * 1024 * 1024 + 400 * 1024), "12.4 MB");
        assert_eq!(format_speed(0.0), "0 B/s");
        assert_eq!(format_speed(2.5 * 1024.0 * 1024.0), "2.50 MB/s");
    }

    #[test]
    fn clocks_and_elapsed() {
        assert_eq!(format_clock(9.0), "00:09");
        assert_eq!(format_clock(189.0), "03:09");
        assert_eq!(format_clock(3723.0), "1:02:03");
        assert_eq!(format_elapsed(3.24), "3.2 秒");
        assert_eq!(format_elapsed(84.0), "1 分 24 秒");
        assert_eq!(format_elapsed(7500.0), "2 小时 5 分");
    }

    #[test]
    fn ids_are_stable_hex() {
        let a = item_id("测试文件.zip");
        let b = item_id("测试文件.zip");
        assert_eq!(a, b);
        assert!(is_valid_id(&a));
        assert_ne!(a, item_id("other.zip"));
        assert!(!is_valid_id("../../etc/passwd"));
    }

    #[test]
    fn device_labels() {
        let chrome = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";
        assert_eq!(device_label(chrome), "Chrome · Windows");
        assert_eq!(device_label("curl/8.5.0"), "curl");
        assert_eq!(device_label(""), "未知设备");
        let ios = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Version/17.0 Mobile/15E148 Safari/604.1";
        assert_eq!(device_label(ios), "Safari · iOS");
    }

    #[test]
    fn paths_and_names() {
        assert_eq!(display_path(Path::new(r"\\?\D:\data\a.txt")), r"D:\data\a.txt");
        assert_eq!(ascii_fallback_name("中文 文件名.zip"), "download.zip");
        assert_eq!(ascii_fallback_name("报告"), "download");
        assert_eq!(ascii_fallback_name("hello world.txt"), "hello_world.txt");
        assert_eq!(ext_of("a.tar.gz"), "gz");
        assert_eq!(ext_of("README"), "");
        assert_eq!(normalize_ip("::1"), "127.0.0.1");
    }

    #[test]
    fn upload_names_are_sanitized() {
        assert_eq!(sanitize_upload_name("报告 2026.pdf"), "报告 2026.pdf");
        assert_eq!(sanitize_upload_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_upload_name(r"C:\Users\a\照片.jpg"), "照片.jpg");
        assert_eq!(sanitize_upload_name("a<b>:c\"d|e?f*g.txt"), "a_b__c_d_e_f_g.txt");
        assert_eq!(sanitize_upload_name("trailing...  "), "trailing");
        assert_eq!(sanitize_upload_name(".."), "未命名文件");
        assert_eq!(sanitize_upload_name("   "), "未命名文件");
        assert_eq!(sanitize_upload_name("CON"), "CON_");
        assert_eq!(sanitize_upload_name("con.txt"), "con_.txt");
        assert_eq!(sanitize_upload_name("COM1.log"), "COM1_.log");
        assert_eq!(sanitize_upload_name("COM10.log"), "COM10.log");
        let long = format!("{}.txt", "长".repeat(300));
        let safe = sanitize_upload_name(&long);
        assert!(safe.chars().count() <= 160);
        assert!(safe.ends_with(".txt"));
    }

    #[test]
    fn unique_names_append_counter() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".runtime")
            .join("test-tmp")
            .join(format!("unique-{}", now_ms()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        assert_eq!(unique_file_name(&base, "a.txt"), "a.txt");
        std::fs::write(base.join("a.txt"), b"1").unwrap();
        assert_eq!(unique_file_name(&base, "a.txt"), "a (2).txt");
        std::fs::write(base.join("a (2).txt"), b"2").unwrap();
        assert_eq!(unique_file_name(&base, "a.txt"), "a (3).txt");
        assert_eq!(unique_file_name(&base, "noext"), "noext");
        std::fs::write(base.join("noext"), b"x").unwrap();
        assert_eq!(unique_file_name(&base, "noext"), "noext (2)");
        let _ = std::fs::remove_dir_all(&base);
    }
}
