//! 内嵌的网页端静态资源（Vite 构建产物由 build.rs 生成资源表）。

pub struct EmbeddedAsset {
    pub path: &'static str,
    pub content_type: &'static str,
    pub bytes: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));

/// 按相对路径查找内嵌资源。
pub fn lookup(path: &str) -> Option<&'static EmbeddedAsset> {
    let path = path.trim_start_matches('/');
    EMBEDDED_ASSETS.iter().find(|a| a.path == path)
}

pub fn asset_count() -> usize {
    EMBEDDED_ASSETS.len()
}

pub fn total_bytes() -> usize {
    EMBEDDED_ASSETS.iter().map(|a| a.bytes.len()).sum()
}

pub fn list_paths() -> Vec<&'static str> {
    EMBEDDED_ASSETS.iter().map(|a| a.path).collect()
}