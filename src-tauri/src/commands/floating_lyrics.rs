//! 实验室·悬浮歌词：独立窗口命令。
//!
//! 悬浮歌词窗口是一个**独立**的 Tauri WebView（`label = "floating-lyrics"`），与主窗口
//! 互不依附：它有自己的渲染上下文，通过 IPC 连到同一个后端（AppState 为唯一真相源），
//! 订阅 `playback://event` 实时同步播放状态与歌词进度。主窗口最小化 / 隐藏 / 关闭（托盘驻留）
//! 都不会让该窗口消失——只要应用进程存活，悬浮窗口始终独立存在于桌面之上。
//!
//! 窗口特性（满足「脱离主窗口」诉求）：
//!  - `transparent`: 无边框半透明（如需不透明由前端 CSS 控制）；
//!  - `decorations(false)`: 无原生标题栏 / 边框；
//!  - `always_on_top(true)`: 置顶显示，不被其它窗口遮挡；
//!  - 拖动由前端 `getCurrentWindow().startDragging()` 驱动。

#[cfg(desktop)]
use tauri::{AppHandle, Emitter, Manager};

#[cfg(desktop)]
use crate::error::{AppError, AppResult};

/// 悬浮歌词窗口标签（全局唯一）
pub const FLOATING_LYRICS_LABEL: &str = "floating-lyrics";

/// 任务栏歌词窗口标签：与悬浮窗同源，用 URL 查询参数 mode=taskbar 区分形态。
/// 独立 label 让两种形态可同时存在、互不干扰。
pub const TASKBAR_LYRICS_LABEL: &str = "taskbar-lyrics";

/// 打开悬浮歌词窗口（已存在则视为已打开，幂等）。
///
/// 仅在实验室·悬浮歌词功能开启时被前端调用。窗口加载 `floating-lyrics.html`
/// （dev 下映射到 devUrl，构建后映射到 frontendDist），挂载独立的精简 Vue 应用。
/// 注意：必须是 `async fn`。Tauri 2 的**同步命令跑在主线程（事件循环线程）**上，
/// 而 `WebviewWindowBuilder::build()` 需要把创建请求投递给事件循环并阻塞等待；
/// 若在主线程上同步调用，等待的正是自己 → **永久死锁**，会导致界面上所有 IPC
/// （曲库扫描、歌单刷新、退出请求）全部无响应。改为 async 后命令在异步线程池执行，
/// `build()` 可安全投递到主线程完成创建。
// 悬浮歌词是「脱离主窗口」的独立桌面窗口；移动端不支持独立窗口，仅桌面端提供命令。
#[cfg(desktop)]
#[tauri::command]
pub async fn floating_lyrics_open(app: AppHandle) -> AppResult<()> {
    if app.get_webview_window(FLOATING_LYRICS_LABEL).is_some() {
        return Ok(());
    }
    tauri::WebviewWindowBuilder::new(
        &app,
        FLOATING_LYRICS_LABEL,
        tauri::WebviewUrl::App("floating-lyrics.html".into()),
    )
    .title("TPlayer")
    .inner_size(220.0, 48.0)
    .min_inner_size(120.0, 32.0)
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .resizable(false)
    .shadow(false)
    .skip_taskbar(true)
    .center()
    .build()
    .map_err(|e| AppError::Config(format!("创建悬浮歌词窗口失败: {e}")))?;
    Ok(())
}

/// 打开任务栏歌词窗口：沿主显示器工作区底边居中显示，始终置顶、不占任务栏。
///
/// 与悬浮窗共用 floating-lyrics.html，通过 `?mode=taskbar` 让前端渲染精简单行形态。
/// 定位用 `work_area`（已扣除任务栏），因此窗口正好贴在任务栏上沿；缩放用
/// `scale_factor` 把物理像素换算为逻辑像素，避免在高 DPI 屏上位置偏移。
#[cfg(desktop)]
#[tauri::command]
pub async fn taskbar_lyrics_open(app: AppHandle) -> AppResult<()> {
    if app.get_webview_window(TASKBAR_LYRICS_LABEL).is_some() {
        return Ok(());
    }

    // 窗口尺寸（逻辑像素）：窄条单行，宽度足够容纳常见歌词；前端会按内容再微调
    const WIDTH: f64 = 560.0;
    const HEIGHT: f64 = 34.0;

    // 默认居中，若拿到主显示器工作区则贴底边
    let mut x = 0.0;
    let mut y = 0.0;
    if let Ok(Some(monitor)) = app.primary_monitor() {
        let work = monitor.work_area();
        let sf = monitor.scale_factor();
        let w = work.size.width as f64 / sf;
        let h = work.size.height as f64 / sf;
        let px = work.position.x as f64 / sf;
        let py = work.position.y as f64 / sf;
        x = px + (w - WIDTH) / 2.0;
        // 工作区底边往上留 2px 间隙，避免与任务栏像素重叠
        y = py + h - HEIGHT - 2.0;
    }

    let window = tauri::WebviewWindowBuilder::new(
        &app,
        TASKBAR_LYRICS_LABEL,
        tauri::WebviewUrl::App("floating-lyrics.html?mode=taskbar".into()),
    )
    .title("TPlayer")
    .inner_size(WIDTH, HEIGHT)
    .min_inner_size(120.0, 28.0)
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .resizable(false)
    .shadow(false)
    .skip_taskbar(true)
    .position(x, y)
    .build()
    .map_err(|e| AppError::Config(format!("创建任务栏歌词窗口失败: {e}")))?;

    // 多显示器场景 work_area 可能为 0；构建后再按 scale 校正一次位置
    if let Ok(Some(monitor)) = window.primary_monitor() {
        let work = monitor.work_area();
        let sf = monitor.scale_factor();
        let w = work.size.width as f64 / sf;
        let h = work.size.height as f64 / sf;
        let px = work.position.x as f64 / sf;
        let py = work.position.y as f64 / sf;
        let _ = window.set_position(tauri::LogicalPosition::new(
            px + (w - WIDTH) / 2.0,
            py + h - HEIGHT - 2.0,
        ));
    }
    Ok(())
}

/// 关闭任务栏歌词窗口（不存在则幂等）。
#[cfg(desktop)]
#[tauri::command]
pub async fn taskbar_lyrics_close(app: AppHandle) -> AppResult<()> {
    if let Some(window) = app.get_webview_window(TASKBAR_LYRICS_LABEL) {
        window
            .close()
            .map_err(|e| AppError::Config(format!("关闭任务栏歌词窗口失败: {e}")))?;
    }
    let _ = app.emit(
        "taskbar-lyrics-visibility",
        serde_json::json!({ "visible": false }),
    );
    Ok(())
}

/// 查询任务栏歌词窗口是否打开。
#[cfg(desktop)]
#[tauri::command]
pub fn taskbar_lyrics_is_open(app: AppHandle) -> bool {
    app.get_webview_window(TASKBAR_LYRICS_LABEL).is_some()
}

/// 关闭悬浮歌词窗口（不存在则幂等）。同样用 `async fn` 避免在主线程上做窗口操作。
#[cfg(desktop)]
#[tauri::command]
pub async fn floating_lyrics_close(app: AppHandle) -> AppResult<()> {
    if let Some(window) = app.get_webview_window(FLOATING_LYRICS_LABEL) {
        window
            .close()
            .map_err(|e| AppError::Config(format!("关闭悬浮歌词窗口失败: {e}")))?;
    }
    // 浮窗是独立 WebView，关闭按钮在浮窗内触发；主窗口的 localStorage 命名空间不共享，
    // 必须由后端广播给主窗口，让它把「期望可见」持久化为 false，下次启动才不会自动恢复。
    let _ = app.emit("floating-lyrics-visibility", serde_json::json!({ "visible": false }));
    Ok(())
}

/// 查询悬浮歌词窗口当前是否处于打开状态（供前端回显开关）。
#[cfg(desktop)]
#[tauri::command]
pub fn floating_lyrics_is_open(app: AppHandle) -> bool {
    app.get_webview_window(FLOATING_LYRICS_LABEL).is_some()
}

/// 双击悬浮歌词时唤起主界面（复用托盘的显示/重建逻辑）。
#[cfg(desktop)]
#[tauri::command]
pub async fn floating_lyrics_activate_main(app: AppHandle) -> AppResult<()> {
    crate::show_or_create_main(app).await;
    Ok(())
}
