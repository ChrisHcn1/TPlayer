//! Android 系统栏 insets 的 Rust 侧桥接。
//!
//! edge-to-edge 下 WebView 会绘制到状态栏与手势条之下，前端需要真实的
//! systemBars 占位来给标题栏 / 播放条加避让。Kotlin 插件（com.tplayer.insets）
//! 只负责读取像素值，换算与 CSS 变量写入由前端完成。
//!
//! 本模块只在 Android 目标编译，桌面构建不包含任何相关代码。

#![cfg(target_os = "android")]

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::sync::OnceLock;
use tauri::plugin::PluginHandle;
use tauri::Wry;

use crate::error::{AppError, AppResult};

static INSETS_PLUGIN: OnceLock<PluginHandle<Wry>> = OnceLock::new();

/// 注册 Tauri Android 插件；必须在 run() 的 builder 链中调用一次。
pub fn init() -> tauri::plugin::TauriPlugin<Wry> {
    tauri::plugin::Builder::<Wry>::new("tplayer-insets")
        .setup(|_app, api| {
            let handle = api.register_android_plugin("com.tplayer.insets", "InsetsPlugin")?;
            let _ = INSETS_PLUGIN.set(handle);
            Ok(())
        })
        .build()
}

/// 系统栏占位，单位 CSS px（WebView 中 1 CSS px = 1 dp）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInsets {
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
}

fn call<T: DeserializeOwned>(command: &str, payload: impl serde::Serialize) -> AppResult<T> {
    INSETS_PLUGIN
        .get()
        .ok_or_else(|| AppError::Library("Insets 插件尚未初始化".into()))?
        .run_mobile_plugin::<T>(command, payload)
        .map_err(|e| AppError::Library(format!("Insets {command} 调用失败: {e}")))
}

/// 查询当前系统栏占位；旋转 / 分屏后前端会重新查询。
#[tauri::command]
pub fn android_window_insets() -> AppResult<WindowInsets> {
    call("get", serde_json::json!({}))
}
