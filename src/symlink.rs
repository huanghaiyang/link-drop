//! 平台软链接操作：只在内容库中创建 / 识别「文件软链接」。
//!
//! Windows 上优先使用 `CreateSymbolicLinkW(..., SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE)`，
//! 以便在已开启“开发人员模式”的机器上无需管理员权限即可创建软链接；权限不足时返回
//! [`SymlinkError::Privilege`]，由界面提示用户“以管理员身份重启”。

use std::fmt;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymlinkError {
    /// 当前进程没有创建软链接的权限（Windows 错误码 1314）。
    Privilege,
    Other(String),
}

impl fmt::Display for SymlinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Privilege => write!(
                f,
                "当前会话没有创建软链接的权限：请以管理员身份运行 LinkDrop，或在 Windows 设置 → 系统 → 开发者选项 中开启“开发人员模式”"
            ),
            Self::Other(msg) => write!(f, "创建软链接失败：{msg}"),
        }
    }
}

impl std::error::Error for SymlinkError {}

#[cfg(windows)]
pub fn create_file_symlink(link: &Path, target: &Path) -> Result<(), SymlinkError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateSymbolicLinkW, SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE,
    };

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    let link_w = wide(link);
    let target_w = wide(target);
    // 0x2 = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE（需要开发者模式）
    let mut flags: u32 = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE;
    for _ in 0..2 {
        let ok = unsafe { CreateSymbolicLinkW(link_w.as_ptr(), target_w.as_ptr(), flags) };
        if ok != 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        let code = err.raw_os_error().unwrap_or(0);
        // 旧系统不认识新标志时退回普通调用；其余错误直接返回。
        if code == 87 && flags != 0 {
            flags = 0;
            continue;
        }
        return Err(if code == 1314 {
            SymlinkError::Privilege
        } else {
            SymlinkError::Other(format!("{err}（系统错误码 {code}）"))
        });
    }
    Err(SymlinkError::Other("创建软链接失败".into()))
}

#[cfg(unix)]
pub fn create_file_symlink(link: &Path, target: &Path) -> Result<(), SymlinkError> {
    std::os::unix::fs::symlink(target, link)
        .map_err(|e| SymlinkError::Other(format!("{e}")))
}

#[cfg(not(any(windows, unix)))]
pub fn create_file_symlink(_link: &Path, _target: &Path) -> Result<(), SymlinkError> {
    Err(SymlinkError::Other("当前平台不支持软链接".into()))
}

/// 该路径本身（不跟随链接）是否是一个软链接。
pub fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// 探测当前环境能否创建文件软链接（在 `tmp_dir` 中创建后立刻清理）。
pub fn probe(tmp_dir: &Path) -> (bool, String) {
    let target = tmp_dir.join(".__linkdrop_probe_target");
    let link = tmp_dir.join(".__linkdrop_probe_link");
    let _ = std::fs::create_dir_all(tmp_dir);
    let _ = std::fs::remove_file(&link);
    let _ = std::fs::remove_file(&target);
    if std::fs::write(&target, b"linkdrop-probe").is_err() {
        return (false, "无法写入探测文件".into());
    }
    let result = create_file_symlink(&link, &target);
    let _ = std::fs::remove_file(&link);
    let _ = std::fs::remove_file(&target);
    match result {
        Ok(()) => (true, "当前环境可以创建软链接".into()),
        Err(SymlinkError::Privilege) => (
            false,
            "当前会话没有创建软链接的权限：请以管理员身份运行 LinkDrop，或在 Windows 设置 → 系统 → 开发者选项 中开启“开发人员模式”".into(),
        ),
        Err(SymlinkError::Other(msg)) => (false, format!("软链接不可用：{msg}")),
    }
}
