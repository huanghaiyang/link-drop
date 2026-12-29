use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect(dir: &Path, root: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, root, out);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                out.push((rel, path));
            }
        }
    }
}

fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        "map" => "application/json; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    println!("cargo:rerun-if-changed=web/dist");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    // 把 Vite 构建产物嵌入二进制：发布版单 exe 即可携带完整网页端。
    let dist = manifest_dir.join("web").join("dist");
    let mut files = Vec::new();
    collect(&dist, &dist, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut code = String::new();
    code.push_str("// 由 build.rs 自动生成：web/dist 内嵌资源表\n");
    code.push_str("pub static EMBEDDED_ASSETS: &[EmbeddedAsset] = &[\n");
    for (rel, path) in &files {
        let abs = path.to_string_lossy().replace('\\', "/");
        let escaped = abs.replace('\\', "\\\\");
        code.push_str(&format!(
            "    EmbeddedAsset {{ path: \"{}\", content_type: \"{}\", bytes: include_bytes!(\"{}\") }},\n",
            rel.replace('"', "\\\""),
            content_type(rel),
            escaped
        ));
    }
    code.push_str("];\n");
    fs::write(out_dir.join("embedded_assets.rs"), code).unwrap();

    // Windows exe 图标（存在才嵌入）
    let icon = manifest_dir.join("assets").join("icon.ico");
    if icon.exists() {
        #[cfg(target_os = "windows")]
        {
            let mut res = winresource::WindowsResource::new();
            res.set_icon(icon.to_str().unwrap());
            res.set("ProductName", "LinkDrop");
            res.set("FileDescription", "LinkDrop 链传 — 局域网软链内容库文件传输站");
            res.set("CompanyName", "LinkDrop");
            res.set("LegalCopyright", "MIT License");
            if let Err(e) = res.compile() {
                println!("cargo:warning=嵌入 Windows 图标失败: {e}");
            }
        }
    }
}
