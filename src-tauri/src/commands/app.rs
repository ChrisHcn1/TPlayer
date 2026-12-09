//! 应用级命令：打开外部网址（官网入口）

use crate::error::{AppError, AppResult};
use crate::website;

/// 用系统默认浏览器打开外部网址（仅允许 http / https）。
///
/// 桌面：`crate::website` 的 ShellExecuteW / open / xdg-open。
/// Android：转交 Kotlin 插件发 ACTION_VIEW —— app 进程里执行 `am start` 常因
/// SELinux / 包可见性静默失败，原生 Intent 才是可靠路径。
/// 两端共用 `validate_external_url` 的安全校验。
#[tauri::command]
pub async fn open_external_url(url: String) -> AppResult<()> {
    website::validate_external_url(&url).map_err(AppError::Io)?;

    #[cfg(target_os = "android")]
    {
        crate::library::saf::open_external_url(url).await
    }
    #[cfg(not(target_os = "android"))]
    {
        website::open_external_url(&url).map_err(AppError::Io)
    }
}

/// L-05：当前是否运行在原生 Wayland 会话（仅 Linux 有意义，其它平台恒 false）。
///
/// 前端在挂载前调用，用于把「系统级全局快捷键」能力置灰——Wayland 没有
/// X11 式全局按键抓取，Tauri global-shortcut 的注册会静默失败，继续在设置页
/// 展示可绑定项会误导用户。应用内快捷键（WebView 聚焦时）不受影响。
/// 判定：`XDG_SESSION_TYPE=wayland` 且 `WAYLAND_DISPLAY` 非空，且未被
/// `GDK_BACKEND` 显式强制回 X11（XWayland 下全局抓取仍然可用）。
#[tauri::command]
pub fn session_is_wayland() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let session = std::env::var("XDG_SESSION_TYPE")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let wayland_display = std::env::var("WAYLAND_DISPLAY").is_ok_and(|v| !v.is_empty());
    let backend = std::env::var("GDK_BACKEND")
        .unwrap_or_default()
        .to_ascii_lowercase();
    session == "wayland" && wayland_display && !backend.contains("x11")
}
