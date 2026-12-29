//! 内容库：`library/` 目录里只有「软链接」条目才算数。
//!
//! - 添加：在 `library/` 下创建指向电脑里真实文件的软链接（原文件留在原地，不搬动）。
//! - 列表：只扫描软链接；普通文件 / 文件夹会被忽略并计数；悬空链接计入 broken。
//! - 移除：只删除软链接本身，绝不删除目标文件。

use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::{LibraryItem, LibraryView};
use crate::symlink::{self, SymlinkError};
use crate::util;

#[derive(Debug, Clone)]
pub enum LibraryError {
    NotFound(String),
    NotAFile(String),
    Privilege(String),
    Io(String),
}

impl LibraryError {
    pub fn message(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for LibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(m) => write!(f, "{m}"),
            Self::NotAFile(m) => write!(f, "{m}"),
            Self::Privilege(m) => write!(f, "{m}"),
            Self::Io(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for LibraryError {}

fn mtime_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn version_token(size: u64, modified_at: i64) -> String {
    format!("{size}-{modified_at}")
}

/// 扫描内容库目录，只返回软链接且目标为普通文件的条目。
pub fn scan(lib_dir: &Path) -> LibraryView {
    let _ = fs::create_dir_all(lib_dir);
    let mut view = LibraryView {
        refreshed_at: util::now_ms(),
        ..Default::default()
    };
    let Ok(entries) = fs::read_dir(lib_dir) else {
        return view;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.is_empty() {
            continue;
        }
        let link_path = entry.path();
        let Ok(link_meta) = fs::symlink_metadata(&link_path) else {
            continue;
        };
        // 只认软链接：普通文件、文件夹（包括其它不是软链接的东西）一律忽略。
        if !link_meta.file_type().is_symlink() {
            view.ignored += 1;
            continue;
        }
        let Ok(meta) = fs::metadata(&link_path) else {
            // 悬空软链接
            view.broken += 1;
            continue;
        };
        if !meta.is_file() {
            view.broken += 1;
            continue;
        }
        let Ok(canonical) = fs::canonicalize(&link_path) else {
            view.broken += 1;
            continue;
        };
        let modified_at = meta.modified().map(mtime_ms).unwrap_or(0);
        let added_at = link_meta
            .modified()
            .map(mtime_ms)
            .unwrap_or_else(|_| util::now_ms());
        let size = meta.len();
        view.items.push(LibraryItem {
            id: util::item_id(&name),
            ext: util::ext_of(&name),
            name,
            size,
            modified_at,
            added_at,
            target_path: util::display_path(&canonical),
            version: version_token(size, modified_at),
        });
    }
    view.items.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    view.total_bytes = view.items.iter().map(|i| i.size).sum();
    view
}

/// 在内容库里按 ID 查找条目（总是重新扫描，保证当前仍是软链接）。
pub fn find(lib_dir: &Path, id: &str) -> Option<LibraryItem> {
    scan(lib_dir).items.into_iter().find(|i| i.id == id)
}

fn split_name(name: &str) -> (String, String) {
    match name.rfind('.') {
        Some(pos) if pos > 0 && pos + 1 < name.len() => {
            (name[..pos].to_string(), name[pos..].to_string())
        }
        _ => (name.to_string(), String::new()),
    }
}

fn unique_link_name(lib_dir: &Path, base: &str) -> String {
    let (stem, ext) = split_name(base);
    let candidate = base.to_string();
    if fs::symlink_metadata(lib_dir.join(&candidate)).is_err() {
        return candidate;
    }
    for n in 2..10_000u32 {
        let candidate = format!("{stem} ({n}){ext}");
        if fs::symlink_metadata(lib_dir.join(&candidate)).is_err() {
            return candidate;
        }
    }
    format!("{stem} ({}){ext}", util::now_ms())
}

/// 把电脑里的真实文件“放入内容库”：在 `library/` 下创建指向它的软链接。
/// 原文件留在原位置，不复制、不移动。
pub fn add_file(lib_dir: &Path, src: &Path) -> Result<LibraryItem, LibraryError> {
    let meta = fs::metadata(src).map_err(|e| LibraryError::Io(format!("无法读取文件：{e}")))?;
    if !meta.is_file() {
        return Err(LibraryError::NotAFile(
            "只能把普通文件放入内容库（不支持文件夹）".into(),
        ));
    }
    let canonical = fs::canonicalize(src).map_err(|e| LibraryError::Io(format!("无法解析路径：{e}")))?;
    let target_display = util::display_path(&canonical);
    let target_clean = std::path::PathBuf::from(&target_display);

    fs::create_dir_all(lib_dir).map_err(|e| LibraryError::Io(format!("无法创建内容库目录：{e}")))?;
    let base_name = canonical
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "file".into());
    let link_name = unique_link_name(lib_dir, &base_name);
    let link_path = lib_dir.join(&link_name);

    symlink::create_file_symlink(&link_path, &target_clean).map_err(|e| match e {
        SymlinkError::Privilege => LibraryError::Privilege(e.to_string()),
        SymlinkError::Other(msg) => LibraryError::Io(format!("创建软链接失败：{msg}")),
    })?;

    let link_meta = fs::symlink_metadata(&link_path)
        .map_err(|e| LibraryError::Io(format!("读取软链接失败：{e}")))?;
    let modified_at = meta.modified().map(mtime_ms).unwrap_or(0);
    let added_at = link_meta
        .modified()
        .map(mtime_ms)
        .unwrap_or_else(|_| util::now_ms());
    let size = meta.len();
    Ok(LibraryItem {
        id: util::item_id(&link_name),
        ext: util::ext_of(&link_name),
        name: link_name,
        size,
        modified_at,
        added_at,
        target_path: target_display,
        version: version_token(size, modified_at),
    })
}

/// 从内容库移除条目：只删除软链接，原文件保持不动。
pub fn remove_item(lib_dir: &Path, id: &str) -> Result<LibraryItem, LibraryError> {
    let item = find(lib_dir, id).ok_or_else(|| LibraryError::NotFound("未找到该内容库条目".into()))?;
    let link_path = lib_dir.join(&item.name);
    if !symlink::is_symlink(&link_path) {
        // 极端情况：条目在扫描后被替换成了普通文件，绝不能删除。
        return Err(LibraryError::Io(
            "该条目已不再是软链接，已拒绝删除（原文件不会被触碰）".into(),
        ));
    }
    fs::remove_file(&link_path).map_err(|e| LibraryError::Io(format!("移除软链接失败：{e}")))?;
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_dir(tag: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".runtime")
            .join("test-tmp")
            .join(format!("lib-{tag}-{}", util::now_ms()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scan_only_accepts_symlinks() {
        let base = test_dir("scan");
        let lib = base.join("library");
        fs::create_dir_all(&lib).unwrap();
        fs::write(lib.join("plain.txt"), b"not a link").unwrap();
        fs::create_dir_all(lib.join("subdir")).unwrap();
        let view = scan(&lib);
        assert!(view.items.is_empty(), "普通文件不能进入内容库列表");
        assert_eq!(view.ignored, 2, "普通文件与文件夹都应被忽略并计数");
        assert_eq!(view.broken, 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn add_and_remove_roundtrip() {
        let base = test_dir("roundtrip");
        let lib = base.join("library");
        let src_dir = base.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let src = src_dir.join("测试 文档.txt");
        fs::write(&src, b"hello linkdrop").unwrap();

        let item = match add_file(&lib, &src) {
            Ok(item) => item,
            Err(LibraryError::Privilege(_)) => {
                eprintln!("跳过：当前环境没有创建软链接的权限（需管理员/开发者模式）");
                let _ = fs::remove_dir_all(&base);
                return;
            }
            Err(e) => panic!("add_file failed: {e}"),
        };
        assert_eq!(item.name, "测试 文档.txt");
        assert_eq!(item.size, 14);
        assert!(symlink::is_symlink(&lib.join(&item.name)));
        assert_eq!(item.target_path, util::display_path(&fs::canonicalize(&src).unwrap()));

        let view = scan(&lib);
        assert_eq!(view.items.len(), 1);
        assert_eq!(view.items[0].id, item.id);
        assert_eq!(view.total_bytes, 14);
        assert_eq!(view.ignored, 0);

        // 同名文件再次加入时自动改名，不会覆盖已有软链接
        let second = add_file(&lib, &src).unwrap();
        assert_ne!(second.name, item.name);
        assert_eq!(scan(&lib).items.len(), 2);

        // 移除只删除软链接，原文件还在
        let removed = remove_item(&lib, &item.id).unwrap();
        assert_eq!(removed.name, item.name);
        assert!(!lib.join(&item.name).exists());
        assert!(src.exists(), "原文件必须保留");
        assert_eq!(fs::read(&src).unwrap(), b"hello linkdrop");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn folders_are_rejected() {
        let base = test_dir("folder");
        let lib = base.join("library");
        let src_dir = base.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let err = add_file(&lib, &src_dir).unwrap_err();
        assert!(matches!(err, LibraryError::NotAFile(_)));
        let _ = fs::remove_dir_all(&base);
    }
}