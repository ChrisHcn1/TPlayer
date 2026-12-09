//! 模块化工作台：独立桌面窗口 + 桌面卡片小组件命令。
//!
//! 工作台本身是一个独立 WebView（label = "workspace"），加载 `workspace.html`。
//! 用户把卡片从画布「拖出来」时，每张卡片再获得自己的独立 WebView
//! （label = "workspace-widget-<id>"），加载 `widget.html?id=..&type=..`，
//! 像桌面小组件一样散布在任意位置。所有窗口共享同一个后端 AppState，
//! 因此播放 / 曲库 / 歌词状态与主窗口实时同源。
//!
//! 一键恢复原界面会先收起所有桌面卡片，再唤起主窗口，避免留下孤立小窗。
//!
//! 注意：窗口创建 / 关闭命令必须是 `async fn`。Tauri 2 的同步命令跑在事件循环
//! 线程上，而 `WebviewWindowBuilder::build()` / `close()` 需要把操作投递给同一
//! 线程并等待结果 —— 同步调用会永久死锁，拖垮整个应用的 IPC。
//!
//! 参数契约（Tauri v2 按 **Rust 形参名** 取参数）：本文件的悬浮窗命令都带一个
//! 结构体形参 `payload`，因此前端必须写成 `invoke(cmd, { payload: { ...字段 } })`。
//! 把字段平铺在最外层会被后端拒绝：
//! `invalid args 'payload' for command 'xxx': command xxx missing required key payload`。
//! 这种失败是静默的——界面显示「显示中」，桌面上却没有窗口。

#[cfg(desktop)]
use tauri::{AppHandle, Emitter, Manager};

#[cfg(desktop)]
use crate::error::{AppError, AppResult};

/// 工作台独立窗口标签（全局唯一）
#[cfg(desktop)]
pub const WORKSPACE_LABEL: &str = "workspace";

/// 桌面卡片小组件窗口标签前缀
#[cfg(desktop)]
pub const WIDGET_LABEL_PREFIX: &str = "workspace-widget-";

/// 桌面卡片收回画布时通知工作台窗口同步状态的事件名
#[cfg(desktop)]
pub const CARD_REATTACH_EVENT: &str = "workspace://card-reattach";

/// 工作台显隐广播：独立窗口关闭时主窗口的开关状态必须同步，语义同悬浮歌词
#[cfg(desktop)]
pub const WORKSPACE_VISIBILITY_EVENT: &str = "workspace-visibility";

/// 全屏透明投放层：模块库拖出时覆盖整个屏幕接收落点
#[cfg(desktop)]
pub const DROP_OVERLAY_LABEL: &str = "workspace-drop-overlay";

/// 新桌面模块创建后通知工作台窗口同步布局
#[cfg(desktop)]
pub const CARD_CREATED_EVENT: &str = "workspace://card-created";

/// 悬浮窗显示/隐藏状态广播，供管理器窗口同步开关
#[cfg(desktop)]
pub const WIDGET_VISIBILITY_EVENT: &str = "workspace://widget-visibility";

/// 悬浮窗贴合分组广播：贴在一起的一组组件共享一个顶部菜单
#[cfg(desktop)]
pub const WIDGET_GROUP_EVENT: &str = "workspace://widget-group";

/// 窗口合并 / 拆出 / 隐藏后广播：各窗口重新计算自己该渲染哪些组件。
///
/// 贴合后的多个组件在同一个窗口里渲染，成员不再拥有独立窗口，
/// 因此分组与渲染内容都以布局里的组件矩形为准，窗口只负责承载。
#[cfg(desktop)]
pub const WIDGET_REGROUP_EVENT: &str = "workspace://widget-regroup";

/// 是否已退出组件模式。
///
/// 退出时会关掉全部桌面组件窗口；但组件窗口里可能还有「正在对齐窗口」的
/// 异步任务（拖动 / 缩放刚结束），若不拦住，它会把刚关掉的窗口重新创建回来，
/// 表现就是「已经退出组件模式，组件却滞留在桌面上，只能关应用」。
#[cfg(desktop)]
static WIDGETS_SUSPENDED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(desktop)]
fn widgets_suspended() -> bool {
    WIDGETS_SUSPENDED.load(std::sync::atomic::Ordering::SeqCst)
}

/// 进入组件模式（打开工作台 / 显示或新建组件）时解除挂起。
#[cfg(desktop)]
fn resume_widgets() {
    WIDGETS_SUSPENDED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// 组件贴合间距（逻辑像素）：0 表示贴边即贴合，多个窗口拼成一个整体
#[cfg(desktop)]
pub const WIDGET_DOCK_GAP: f64 = 0.0;

/// 贴合判定容差（逻辑像素）：边缘距离小于该值即视为贴合
#[cfg(desktop)]
pub const WIDGET_DOCK_TOLERANCE: f64 = 6.0;

/// 按与前端 widgetLabel() 完全一致的规则生成卡片窗口标签
#[cfg(desktop)]
fn widget_label_for(id: &str) -> String {
    let suffix: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{WIDGET_LABEL_PREFIX}{suffix}")
}

#[cfg(desktop)]
fn is_valid_widget_label(label: &str) -> bool {
    label.starts_with(WIDGET_LABEL_PREFIX)
        && label.len() > WIDGET_LABEL_PREFIX.len()
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 极简 URL 编码：id 与模块类型通常只含安全字符，但仍做兜底转义。
#[cfg(desktop)]
fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// 打开工作台独立窗口（已存在则唤起并聚焦，幂等）。
///
/// 标题使用 ASCII：MSI(WiX light) 数据库代码页 1252 不支持中文，
/// 用户可见标题在前端 i18n 就绪后通过 `document.title` 本地化设置。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_window_open(app: AppHandle) -> AppResult<()> {
    // 重新进入组件模式：解除退出时的挂起，允许按布局恢复桌面组件
    resume_widgets();
    if let Some(window) = app.get_webview_window(WORKSPACE_LABEL) {
        let _ = window.show();
        #[cfg(not(mobile))]
        let _ = window.unminimize();
        let _ = window.set_focus();
        let _ = app.emit(
            WORKSPACE_VISIBILITY_EVENT,
            serde_json::json!({ "visible": true }),
        );
        return Ok(());
    }

    let window = tauri::WebviewWindowBuilder::new(
        &app,
        WORKSPACE_LABEL,
        tauri::WebviewUrl::App("workspace.html".into()),
    )
    .title("TPlayer Workspace")
    .inner_size(1280.0, 820.0)
    .min_inner_size(960.0, 620.0)
    // 无原生边框：由前端自绘标题栏承载拖动 / 最小化 / 一键返回原界面，
    // 避免出现两条标题栏，也让「整个窗口可在桌面自由拖动」由同一套交互承担。
    .decorations(false)
    .resizable(true)
    .center()
    .build()
    .map_err(|e| AppError::Config(format!("创建工作台窗口失败: {e}")))?;
    // 无论从哪个途径关闭工作台（标题栏按钮 / Alt+F4 / 系统关闭），
    // 都要一并收起桌面组件，避免「退出组件模式后组件仍滞留在桌面」。
    let guard = window.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
            close_all_widgets(guard.app_handle());
        }
    });
    let _ = app.emit(
        WORKSPACE_VISIBILITY_EVENT,
        serde_json::json!({ "visible": true }),
    );

    Ok(())
}

#[cfg(desktop)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetOpenPayload {
    /// 前端按统一规则生成的窗口标签（保留字段便于协议兼容，实际由 id 统一派生）
    pub label: String,
    /// 模块实例 id（写入 widget.html 查询参数）
    pub id: String,
    /// 模块类型（决定渲染哪个内容组件）
    pub module_type: String,
    /// 卡片在屏幕上的逻辑坐标
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[cfg(desktop)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropOverlayPayload {
    pub module_type: String,
    pub offset_x: f64,
    pub offset_y: f64,
    /// 拖拽起点在屏幕上的逻辑坐标，用于多屏时选择投放层所在显示器
    pub screen_x: f64,
    pub screen_y: f64,
}

#[cfg(desktop)]
#[derive(serde::Deserialize, serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WidgetDropPayload {
    pub id: String,
    pub module_type: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[cfg(desktop)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetHidePayload {
    pub id: String,
}

#[cfg(desktop)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetPositionPayload {
    pub id: String,
    pub x: f64,
    pub y: f64,
    /// 可选：贴合排列时同时统一尺寸
    #[serde(default)]
    pub width: Option<f64>,
    /// 可选：贴合排列时同时统一尺寸
    #[serde(default)]
    pub height: Option<f64>,
}

/// 桌面悬浮窗的逻辑像素矩形（供前端做贴靠计算）
#[cfg(desktop)]
#[derive(serde::Deserialize, serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WidgetRectPayload {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// 贴合分组状态：同一组内只有 leader 显示顶部菜单与「返回原界面」
#[cfg(desktop)]
#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WidgetGroupState {
    pub id: String,
    /// 本组件所在组的组长 id
    pub leader: String,
    /// 同组其它成员
    pub members: Vec<String>,
}

#[cfg(desktop)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetArrangePayload {
    pub items: Vec<WidgetPositionPayload>,
}

/// 期望窗口清单中的一项：窗口 id（= 组长组件 id）、类型与包围盒
#[cfg(desktop)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetApplyWindow {
    pub id: String,
    pub module_type: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[cfg(desktop)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetApplyPayload {
    pub windows: Vec<WidgetApplyWindow>,
}

/// 窗口跑出可视区（换屏 / 分辨率变化 / 副屏拔除）时，把它拉回主屏工作区。
///
/// 显示器位置与尺寸、以及窗口外框位置都是物理像素，可以直接比较。
#[cfg(desktop)]
fn ensure_window_on_screen(app: &AppHandle, window: &tauri::WebviewWindow) {
    let monitors = match app.available_monitors() {
        Ok(list) => list,
        Err(_) => return,
    };
    let pos = match window.outer_position() {
        Ok(p) => p,
        Err(_) => return,
    };
    let size = match window.outer_size() {
        Ok(s) => s,
        Err(_) => return,
    };
    let cx = pos.x as f64 + size.width as f64 / 2.0;
    let cy = pos.y as f64 + size.height as f64 / 2.0;
    let on_screen = monitors.iter().any(|m| {
        let p = m.position();
        let s = m.size();
        let left = p.x as f64;
        let top = p.y as f64;
        cx >= left && cx <= left + s.width as f64 && cy >= top && cy <= top + s.height as f64
    });
    if on_screen {
        return;
    }
    if let Ok(Some(monitor)) = app.primary_monitor() {
        let p = monitor.position();
        let sf = monitor.scale_factor();
        let _ = window.set_position(tauri::LogicalPosition::new(
            p.x as f64 / sf + 48.0,
            p.y as f64 / sf + 48.0,
        ));
    }
}

/// 真正创建桌面卡片窗口；脱离画布与从模块库直接投放到桌面共用这一条路径。
#[cfg(desktop)]
fn build_widget_window(
    app: &AppHandle,
    id: &str,
    module_type: &str,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> AppResult<()> {
    let label = widget_label_for(id);
    if !is_valid_widget_label(&label) {
        return Err(AppError::Config("无效的卡片 id".into()));
    }
    if let Some(window) = app.get_webview_window(&label) {
        // 已存在：只做「显示 + 置顶 + 聚焦」，用于把被遮挡的窗口重新拉到前台
        let _ = window.show();
        let _ = window.set_always_on_top(true);
        ensure_window_on_screen(app, &window);
        let _ = window.set_focus();
        return Ok(());
    }

    let url = format!(
        "widget.html?id={}&type={}",
        urlencode(id),
        urlencode(module_type),
    );
    let window = tauri::WebviewWindowBuilder::new(app, &label, tauri::WebviewUrl::App(url.into()))
        .title("TPlayer")
        .inner_size(width.max(220.0), height.max(160.0))
        .min_inner_size(220.0, 160.0)
        .decorations(false)
        .position(x, y)
        .resizable(true)
        // 关掉原生阴影：无边框窗口开启阴影时，Windows 会把客户区向内缩进
        // （SM_CXSIZEFRAME + SM_CXPADDEDBORDER，约 8px），导致按外框贴边后
        // 两个窗口之间始终露出一条桌面缝隙。关掉后客户区铺满整个窗口，
        // 贴合才是真正的无缝拼接。
        .shadow(false)
        // 桌面小组件必须浮在最上层：否则会被工作台窗口（1280x820）或主窗口整块盖住，
        // 表现为「清单里显示中，桌面上却看不到」。与悬浮歌词窗口采用同一套窗口特性。
        .always_on_top(true)
        .skip_taskbar(true)
        .build()
        .map_err(|e| AppError::Config(format!("创建桌面卡片窗口失败: {e}")))?;
    // 新建窗口默认可能落在工作台后面；主动置前，用户才能立刻看到卡片已经独立出来。
    #[cfg(not(mobile))]
    let _ = window.unminimize();
    let _ = window.set_focus();
    Ok(())
}

/// 把一张已有卡片变成桌面独立小组件窗口（已存在则聚焦，幂等）。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_open(app: AppHandle, payload: WidgetOpenPayload) -> AppResult<()> {
    resume_widgets();
    build_widget_window(
        &app,
        &payload.id,
        &payload.module_type,
        payload.x,
        payload.y,
        payload.width,
        payload.height,
    )
}

/// 打开覆盖主显示器的透明投放层，让模块库可以拖到屏幕任意位置。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_drop_overlay_open(
    app: AppHandle,
    payload: DropOverlayPayload,
) -> AppResult<()> {
    if let Some(window) = app.get_webview_window(DROP_OVERLAY_LABEL) {
        let _ = window.close();
    }

    // 多屏：投放层必须覆盖拖拽起点所在的那块屏幕，否则指针根本不会进入新窗口
    let mut target = app.primary_monitor().ok().flatten();
    if let Ok(monitors) = app.available_monitors() {
        for monitor in monitors {
            let sf = monitor.scale_factor();
            let p = monitor.position();
            let s = monitor.size();
            let mx = p.x as f64 / sf;
            let my = p.y as f64 / sf;
            let mw = s.width as f64 / sf;
            let mh = s.height as f64 / sf;
            if (payload.screen_x >= mx && payload.screen_x <= mx + mw)
                && (payload.screen_y >= my && payload.screen_y <= my + mh)
            {
                target = Some(monitor);
                break;
            }
        }
    }
    let (x, y, width, height) = match target {
        Some(monitor) => {
            let sf = monitor.scale_factor();
            let p = monitor.position();
            let s = monitor.size();
            (
                p.x as f64 / sf,
                p.y as f64 / sf,
                s.width as f64 / sf,
                s.height as f64 / sf,
            )
        }
        None => (0.0, 0.0, 1920.0, 1080.0),
    };
    let url = format!(
        "workspace-drop.html?type={}&offsetX={}&offsetY={}",
        urlencode(&payload.module_type),
        payload.offset_x,
        payload.offset_y,
    );
    let window = tauri::WebviewWindowBuilder::new(
        &app,
        DROP_OVERLAY_LABEL,
        tauri::WebviewUrl::App(url.into()),
    )
    .title("TPlayer")
    .inner_size(width, height)
    .position(x, y)
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .resizable(false)
    .shadow(false)
    .skip_taskbar(true)
    .build()
    .map_err(|e| AppError::Config(format!("创建投放层失败: {e}")))?;
    let _ = window.set_focus();
    Ok(())
}

/// 关闭透明投放层（正常松手 / Esc / 取消时调用）。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_drop_overlay_close(app: AppHandle) -> AppResult<()> {
    if let Some(window) = app.get_webview_window(DROP_OVERLAY_LABEL) {
        window
            .close()
            .map_err(|e| AppError::Config(format!("关闭投放层失败: {e}")))?;
    }
    Ok(())
}

/// 从投放层落点直接创建桌面卡片，并通知工作台窗口同步布局。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_drop(app: AppHandle, payload: WidgetDropPayload) -> AppResult<()> {
    resume_widgets();
    build_widget_window(
        &app,
        &payload.id,
        &payload.module_type,
        payload.x,
        payload.y,
        payload.width,
        payload.height,
    )?;
    app.emit_to(WORKSPACE_LABEL, CARD_CREATED_EVENT, &payload)
        .map_err(|e| AppError::Config(format!("同步桌面模块失败: {e}")))?;
    if let Some(window) = app.get_webview_window(DROP_OVERLAY_LABEL) {
        let _ = window.close();
    }
    Ok(())
}

/// 按保存的几何显示一个桌面悬浮窗（管理器「显示」按钮）。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_show(app: AppHandle, payload: WidgetDropPayload) -> AppResult<()> {
    resume_widgets();
    build_widget_window(
        &app,
        &payload.id,
        &payload.module_type,
        payload.x,
        payload.y,
        payload.width,
        payload.height,
    )?;
    // 校验窗口确实存在：前端据此判断「显示」是否真的生效，而不是只写进清单
    if app
        .get_webview_window(&widget_label_for(&payload.id))
        .is_none()
    {
        return Err(AppError::Config("悬浮窗创建失败：窗口未出现在桌面".into()));
    }
    app.emit_to(
        WORKSPACE_LABEL,
        WIDGET_VISIBILITY_EVENT,
        serde_json::json!({ "id": payload.id, "visible": true }),
    )
    .map_err(|e| AppError::Config(format!("同步悬浮窗状态失败: {e}")))?;
    Ok(())
}

/// 隐藏一个桌面悬浮窗：只关窗口，不删除模块记录，之后可从管理器重新显示。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_hide(app: AppHandle, payload: WidgetHidePayload) -> AppResult<()> {
    let label = widget_label_for(&payload.id);
    if !is_valid_widget_label(&label) {
        return Err(AppError::Config("无效的卡片 id".into()));
    }
    if let Some(window) = app.get_webview_window(&label) {
        window
            .close()
            .map_err(|e| AppError::Config(format!("隐藏悬浮窗失败: {e}")))?;
    }
    app.emit_to(
        WORKSPACE_LABEL,
        WIDGET_VISIBILITY_EVENT,
        serde_json::json!({ "id": payload.id, "visible": false }),
    )
    .map_err(|e| AppError::Config(format!("同步悬浮窗状态失败: {e}")))?;
    // 少了一个组件，贴合分组要立刻重算（否则剩余成员仍以为自己是旧组员）
    let groups = compute_widget_groups(&app);
    let _ = app.emit(WIDGET_GROUP_EVENT, serde_json::json!({ "groups": groups }));
    Ok(())
}

/// 收集所有桌面悬浮窗的逻辑像素矩形。
///
/// 位置与尺寸取自操作系统（物理像素），再按窗口缩放系数换算成逻辑像素，
/// 保证与前端 CSS 像素坐标系一致，贴靠计算才不会错位。
#[cfg(desktop)]
fn collect_widget_rects(app: &AppHandle) -> Vec<WidgetRectPayload> {
    let mut out: Vec<WidgetRectPayload> = Vec::new();
    for (label, window) in app.webview_windows() {
        if !is_valid_widget_label(label.as_str()) {
            continue;
        }
        let pos = match window.outer_position() {
            Ok(p) => p,
            Err(_) => continue,
        };
        let size = match window.outer_size() {
            Ok(s) => s,
            Err(_) => continue,
        };
        let scale = window.scale_factor().unwrap_or(1.0);
        let id = label
            .strip_prefix(WIDGET_LABEL_PREFIX)
            .unwrap_or(label.as_str())
            .to_string();
        out.push(WidgetRectPayload {
            id,
            x: pos.x as f64 / scale,
            y: pos.y as f64 / scale,
            width: size.width as f64 / scale,
            height: size.height as f64 / scale,
        });
    }
    out
}

/// 两个区间在某一轴上的重叠长度
#[cfg(desktop)]
fn overlap(a_start: f64, a_len: f64, b_start: f64, b_len: f64) -> f64 {
    let start = a_start.max(b_start);
    let end = (a_start + a_len).min(b_start + b_len);
    (end - start).max(0.0)
}

/// 判断两个组件是否贴靠在一起：相邻边距离 ≈ gap，且另一轴存在重叠
#[cfg(desktop)]
fn is_docked(a: &WidgetRectPayload, b: &WidgetRectPayload) -> bool {
    let tol = WIDGET_DOCK_TOLERANCE;
    let gap = WIDGET_DOCK_GAP;
    let a_right = a.x + a.width;
    let a_bottom = a.y + a.height;
    let b_right = b.x + b.width;
    let b_bottom = b.y + b.height;
    let vertical_overlap = overlap(a.y, a.height, b.y, b.height) > 0.0;
    let horizontal_overlap = overlap(a.x, a.width, b.x, b.width) > 0.0;
    (a_right + gap - b.x).abs() <= tol && vertical_overlap
        || (b_right + gap - a.x).abs() <= tol && vertical_overlap
        || (a_bottom + gap - b.y).abs() <= tol && horizontal_overlap
        || (b_bottom + gap - a.y).abs() <= tol && horizontal_overlap
}

/// 依据实际窗口位置计算贴合分组。
///
/// 组内 leader 取最靠左上角的成员（x 最小，其次 y 最小）。同一组成员各自算出的
/// leader 完全一致，因此不会出现「每个窗口都显示一套顶部菜单」。
#[cfg(desktop)]
fn compute_widget_groups(app: &AppHandle) -> Vec<WidgetGroupState> {
    let rects = collect_widget_rects(app);
    let n = rects.len();
    let mut parent: Vec<usize> = (0..n).collect();

    fn find(parent: &mut Vec<usize>, mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }

    for i in 0..n {
        for j in (i + 1)..n {
            if is_docked(&rects[i], &rects[j]) {
                let ri = find(&mut parent, i);
                let rj = find(&mut parent, j);
                if ri != rj {
                    parent[rj] = ri;
                }
            }
        }
    }

    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        match groups.iter_mut().find(|(r, _)| *r == root) {
            Some((_, members)) => members.push(i),
            None => groups.push((root, vec![i])),
        }
    }

    let mut out = Vec::with_capacity(n);
    for (_, members) in groups {
        let leader_idx = members
            .iter()
            .copied()
            .min_by(|a, b| {
                let ra = &rects[*a];
                let rb = &rects[*b];
                ra.x.partial_cmp(&rb.x)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(ra.y.partial_cmp(&rb.y).unwrap_or(std::cmp::Ordering::Equal))
            })
            .unwrap_or(members[0]);
        let leader = rects[leader_idx].id.clone();
        let member_ids: Vec<String> = members
            .iter()
            .map(|i| rects[*i].id.clone())
            .filter(|id| id != &leader)
            .collect();
        for i in members {
            out.push(WidgetGroupState {
                id: rects[i].id.clone(),
                leader: leader.clone(),
                members: member_ids.clone(),
            });
        }
    }
    out
}

/// 列出所有桌面悬浮窗的矩形，供前端在拖动时做贴靠计算。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_rects(app: AppHandle) -> AppResult<Vec<WidgetRectPayload>> {
    Ok(collect_widget_rects(&app))
}

/// 重新计算贴合分组并广播：一组内只有 leader 显示顶部菜单与「返回原界面」。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_sync_groups(app: AppHandle) -> AppResult<Vec<WidgetGroupState>> {
    let groups = compute_widget_groups(&app);
    let _ = app.emit(WIDGET_GROUP_EVENT, serde_json::json!({ "groups": groups }));
    Ok(groups)
}

/// 批量排列悬浮窗，避免全部叠在同一位置互相遮挡。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_arrange(
    app: AppHandle,
    payload: WidgetArrangePayload,
) -> AppResult<()> {
    for item in payload.items {
        let label = widget_label_for(&item.id);
        if !is_valid_widget_label(&label) {
            continue;
        }
        if let Some(window) = app.get_webview_window(&label) {
            // 贴合排列会同时统一尺寸：先改尺寸再定位，避免左上角跳动
            if item.width.is_some() || item.height.is_some() {
                if let Ok(size) = window.inner_size() {
                    let scale = window.scale_factor().unwrap_or(1.0);
                    let width = item.width.unwrap_or(size.width as f64 / scale);
                    let height = item.height.unwrap_or(size.height as f64 / scale);
                    let _ = window
                        .set_size(tauri::LogicalSize::new(width.max(220.0), height.max(160.0)));
                }
            }
            let _ = window.set_position(tauri::LogicalPosition::new(item.x, item.y));
        }
    }
    Ok(())
}

/// 按期望清单对齐桌面窗口：缺少的创建、已有的移动 / 缩放、多余的关闭。
///
/// 贴合后的多个组件共用一个窗口（组长窗口渲染全部成员），因此窗口数量可以
/// 显著少于组件数量：每少一个窗口就少一个 WebView2 渲染进程，这是降低内存占用的
/// 主要手段。分组与包围盒由前端按布局矩形算好，后端只做幂等的窗口增删改。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_apply(
    app: AppHandle,
    payload: WidgetApplyPayload,
) -> AppResult<()> {
    // 已退出组件模式：任何迟到的对齐请求都只能关闭窗口，绝不能再创建
    if widgets_suspended() {
        close_all_widgets(&app);
        return Ok(());
    }
    let mut keep: std::collections::HashSet<String> = std::collections::HashSet::new();
    for item in &payload.windows {
        let label = widget_label_for(&item.id);
        if !is_valid_widget_label(&label) {
            continue;
        }
        keep.insert(label.clone());
        match app.get_webview_window(&label) {
            Some(window) => {
                // 合并后的窗口尺寸 / 位置由包围盒决定：先尺寸后位置，避免左上角跳动
                let _ = window.set_size(tauri::LogicalSize::new(
                    item.width.max(220.0),
                    item.height.max(160.0),
                ));
                let _ = window.set_position(tauri::LogicalPosition::new(item.x, item.y));
                let _ = window.show();
            }
            None => {
                // 逐项再确认一次：批量对齐期间可能刚好被「退出组件模式」打断
                if widgets_suspended() {
                    continue;
                }
                build_widget_window(
                    &app,
                    &item.id,
                    &item.module_type,
                    item.x,
                    item.y,
                    item.width,
                    item.height,
                )?;
            }
        }
    }
    // 多余窗口（被合并、隐藏或不再是组长的旧窗口）最后统一关闭
    let stale: Vec<String> = app
        .webview_windows()
        .keys()
        .filter(|label| is_valid_widget_label(label.as_str()) && !keep.contains(label.as_str()))
        .cloned()
        .collect();
    for label in stale {
        if let Some(window) = app.get_webview_window(&label) {
            let _ = window.close();
        }
    }
    let _ = app.emit(WIDGET_REGROUP_EVENT, serde_json::json!({}));
    Ok(())
}

/// 收起所有桌面卡片小组件窗口。供「一键恢复原界面」与退出路径共用。
///
/// 先置挂起标记再关窗：关窗过程中若有窗口的异步对齐任务赶到，
/// 只会被拒绝创建，不会把组件重新开回来。
#[cfg(desktop)]
fn close_all_widgets(app: &AppHandle) {
    WIDGETS_SUSPENDED.store(true, std::sync::atomic::Ordering::SeqCst);
    let labels: Vec<String> = app
        .webview_windows()
        .keys()
        .filter(|label| is_valid_widget_label(label))
        .cloned()
        .collect();
    for label in labels {
        if let Some(window) = app.get_webview_window(&label) {
            let _ = window.close();
        }
    }
}

#[cfg(desktop)]
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetReturnPayload {
    pub id: String,
    pub width: f64,
    pub height: f64,
}

/// 把桌面卡片收回工作台：关闭卡片窗口，并通知工作台窗口同步 Pinia 状态。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_return(
    app: AppHandle,
    payload: WidgetReturnPayload,
) -> AppResult<()> {
    resume_widgets();
    let label = widget_label_for(&payload.id);
    if !is_valid_widget_label(&label) {
        return Err(AppError::Config("无效的卡片 id".into()));
    }
    if let Some(window) = app.get_webview_window(&label) {
        window
            .close()
            .map_err(|e| AppError::Config(format!("关闭桌面卡片窗口失败: {e}")))?;
    }
    // 事件先发再聚焦工作台：工作台收到后会调用 reattachModule 并立即持久化
    app.emit_to(WORKSPACE_LABEL, CARD_REATTACH_EVENT, &payload)
        .map_err(|e| AppError::Config(format!("同步卡片状态失败: {e}")))?;
    if let Some(window) = app.get_webview_window(WORKSPACE_LABEL) {
        let _ = window.show();
        #[cfg(not(mobile))]
        let _ = window.unminimize();
        let _ = window.set_focus();
    } else {
        workspace_window_open(app.clone()).await?;
    }
    let _ = app.emit(
        WORKSPACE_VISIBILITY_EVENT,
        serde_json::json!({ "visible": true }),
    );
    Ok(())
}

/// 关闭单张桌面卡片（不存在则幂等）。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_close(app: AppHandle, label: String) -> AppResult<()> {
    if !is_valid_widget_label(&label) {
        return Err(AppError::Config("无效的卡片窗口标签".into()));
    }
    if let Some(window) = app.get_webview_window(&label) {
        window
            .close()
            .map_err(|e| AppError::Config(format!("关闭桌面卡片窗口失败: {e}")))?;
    }
    Ok(())
}

/// 收起全部桌面卡片（前端「回到工作台」/ 退出时使用）。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_widget_close_all(app: AppHandle) -> AppResult<()> {
    close_all_widgets(&app);
    Ok(())
}

/// 退出组件模式：关闭工作台窗口的同时收起全部桌面组件，并回到主窗口。
///
/// 桌面组件是组件模式的一部分，退出后必须一起收起，否则会出现
/// 「已经退出组件模式、桌面上却还留着组件，只能关应用」的滞留现象。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_window_close(app: AppHandle) -> AppResult<()> {
    close_all_widgets(&app);
    if let Some(window) = app.get_webview_window(WORKSPACE_LABEL) {
        window
            .close()
            .map_err(|e| AppError::Config(format!("关闭工作台窗口失败: {e}")))?;
    }
    let _ = app.emit(
        WORKSPACE_VISIBILITY_EVENT,
        serde_json::json!({ "visible": false }),
    );
    // 退出后回到主界面，避免关掉工作台后桌面上什么都不剩
    crate::show_or_create_main(app).await;
    Ok(())
}

/// 一键恢复原界面：先收起所有桌面卡片与工作台窗口，再唤起主窗口。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_window_restore_main(app: AppHandle) -> AppResult<()> {
    close_all_widgets(&app);
    if let Some(window) = app.get_webview_window(WORKSPACE_LABEL) {
        window
            .close()
            .map_err(|e| AppError::Config(format!("关闭工作台窗口失败: {e}")))?;
    }
    let _ = app.emit(
        WORKSPACE_VISIBILITY_EVENT,
        serde_json::json!({ "visible": false }),
    );
    crate::show_or_create_main(app).await;
    Ok(())
}

/// 从桌面小组件打开完整设置：只显示 / 聚焦主窗口，不关闭工作台与桌面组件。
#[cfg(desktop)]
#[tauri::command]
pub async fn workspace_main_window_show(app: AppHandle) -> AppResult<()> {
    crate::show_or_create_main(app).await;
    Ok(())
}

/// 查询工作台独立窗口是否处于打开状态（供前端回显启动面板）。
#[cfg(desktop)]
#[tauri::command]
pub fn workspace_window_is_open(app: AppHandle) -> bool {
    app.get_webview_window(WORKSPACE_LABEL).is_some()
}

// ===========================================================================
// 布局持久化：appDataDir/layout.json
//
// 为什么不用 localStorage：桌面小组件是多个独立 WebView 窗口共用的布局，
// localStorage 只属于某个渲染进程的文件域（多窗口 / 多 WebView2 实例下并不可靠），
// 且用户换机 / 清理浏览器数据就丢了。落到 appDataDir 后由后端统一持有，
// 任何窗口都能读写同一份布局，也是「恢复上次摆放」的可靠来源。
// ===========================================================================

/// 布局文件名（位于 appDataDir 下）
#[cfg(desktop)]
pub const LAYOUT_FILE_NAME: &str = "layout.json";

/// 布局文件版本：结构不兼容时递增。
/// 读取时遇到高于当前实现的版本直接忽略（不覆盖用户布局，等新版本适配后再恢复）。
#[cfg(desktop)]
pub const LAYOUT_FILE_VERSION: u32 = 1;

/// 布局文件里的单个桌面小组件
#[cfg(desktop)]
#[derive(serde::Deserialize, serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LayoutWidgetEntry {
    /// 实例 id（与窗口 label 一一对应）
    pub id: String,
    /// 模块类型（决定渲染哪个内容组件）
    #[serde(rename = "type")]
    pub module_type: String,
    /// 屏幕逻辑坐标（CSS px）
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// 层级（越大越靠上）
    pub z_index: i64,
    /// 是否显示：X 按钮只隐藏不删除，记录仍留在布局里，可再次显示
    #[serde(default = "layout_visible_default")]
    pub visible: bool,
}

/// visible 缺省为 true：早期布局文件没有该字段时按「显示」处理
#[cfg(desktop)]
fn layout_visible_default() -> bool {
    true
}

/// 布局文件整体结构
#[cfg(desktop)]
#[derive(serde::Deserialize, serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LayoutFile {
    /// 布局文件版本
    #[serde(default)]
    pub version: u32,
    /// 桌面小组件清单
    #[serde(default)]
    pub widgets: Vec<LayoutWidgetEntry>,
    /// 最后写入时间（毫秒时间戳）：前端据此与本地缓存比较新旧，避免旧数据覆盖新布局
    #[serde(default)]
    pub updated_at: u64,
}

/// 保存布局请求体
#[cfg(desktop)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutSavePayload {
    /// 客户端快照版本（仅作参考，落盘版本以 LAYOUT_FILE_VERSION 为准）
    #[serde(default)]
    pub version: u32,
    /// 桌面小组件清单
    #[serde(default)]
    pub widgets: Vec<LayoutWidgetEntry>,
}

/// 当前时间（毫秒时间戳）
#[cfg(desktop)]
fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 布局文件路径：appDataDir/layout.json
#[cfg(desktop)]
fn layout_file_path(app: &AppHandle) -> Result<std::path::PathBuf, AppError> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| AppError::Config(format!("无法定位应用数据目录: {e}")))?;
    Ok(dir.join(LAYOUT_FILE_NAME))
}

/// 写入桌面小组件布局：appDataDir/layout.json。
///
/// 原子写：先写 layout.json.tmp 再 rename 覆盖，避免写到一半进程退出导致布局文件损坏
/// （损坏后只能退回本地缓存，用户会以为布局丢了）。
#[cfg(desktop)]
#[tauri::command]
pub async fn save_layout(app: AppHandle, payload: LayoutSavePayload) -> AppResult<()> {
    let path = layout_file_path(&app)?;
    let file = LayoutFile {
        version: LAYOUT_FILE_VERSION,
        widgets: payload.widgets,
        updated_at: now_millis(),
    };
    let text = serde_json::to_string_pretty(&file)
        .map_err(|e| AppError::Config(format!("序列化布局失败: {e}")))?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text.as_bytes()).map_err(AppError::Io)?;
    std::fs::rename(&tmp, &path).map_err(AppError::Io)?;
    Ok(())
}

/// 读取桌面小组件布局。
///
/// 文件不存在 / 内容损坏 / 版本高于当前实现时返回 null，由前端回退到本地缓存，
/// 绝不返回空布局覆盖用户已有摆放。
#[cfg(desktop)]
#[tauri::command]
pub async fn load_layout(app: AppHandle) -> AppResult<Option<LayoutFile>> {
    let path = layout_file_path(&app)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => return Ok(None),
    };
    match serde_json::from_str::<LayoutFile>(&text) {
        Ok(file) if file.version <= LAYOUT_FILE_VERSION => Ok(Some(file)),
        _ => Ok(None),
    }
}
