//! Android 系统目录访问（Storage Access Framework）的 Rust 侧桥接与命令。
//!
//! 桌面版曲库以 `config.library_dirs: Vec<String>` 里的绝对路径为根，直接
//! `std::fs::read_dir` 递归；Android 分区存储下公共目录不可遍历，故改由
//! Kotlin 插件（com.tplayer.saf.SafPlugin）通过 ACTION_OPEN_DOCUMENT_TREE
//! 取得可持久化授权的 treeUri，再枚举音频文档并镜像到应用内部 cacheDir。
//! 镜像目录仍是普通本地目录，因此既有扫描 / rodio 播放链无需改造。
//!
//! 本模块只在 Android 目标编译，桌面构建不包含任何 SAF 代码。

#![cfg(target_os = "android")]

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::sync::OnceLock;
use tauri::plugin::PluginHandle;
use tauri::Wry;

use crate::error::{AppError, AppResult};

static SAF_PLUGIN: OnceLock<PluginHandle<Wry>> = OnceLock::new();

/// 注册 Tauri Android 插件；必须在 run() 的 builder 链中调用一次。
pub fn init() -> tauri::plugin::TauriPlugin<Wry> {
    tauri::plugin::Builder::<Wry>::new("tplayer-saf")
        .setup(|_app, api| {
            let handle = api.register_android_plugin("com.tplayer.saf", "SafPlugin")?;
            let _ = SAF_PLUGIN.set(handle);
            Ok(())
        })
        .build()
}

/// 一个已授权的目录树及其镜像目录（可直接作为曲库根传给 library_add_dir）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SafRoot {
    pub tree_uri: String,
    pub display_name: String,
    pub root_path: String,
    pub file_count: usize,
}

/// 全量重新同步的结果：最新镜像根列表 + 音频文件总数。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SafSyncResult {
    pub roots: Vec<SafRoot>,
    pub file_count: usize,
}

fn plugin() -> AppResult<&'static PluginHandle<Wry>> {
    SAF_PLUGIN
        .get()
        .ok_or_else(|| AppError::Library("SAF 插件尚未初始化".into()))
}

fn call<T: DeserializeOwned>(command: &str, payload: impl Serialize) -> AppResult<T> {
    plugin()?
        .run_mobile_plugin::<T>(command, payload)
        .map_err(|e| AppError::Library(format!("SAF {command} 调用失败: {e}")))
}

/// 把同步的插件调用移出 WebView 主线程。
///
/// Tauri 2 中**非 async 命令默认跑在主线程**；`run_mobile_plugin` 会一直阻塞到
/// Kotlin 侧 `invoke.resolve`，而 SAF 首次镜像整库音频可能持续数十秒~数分钟。
/// 该期间 WebView 无法绘制，Android 上直接表现为「选完目录后黑屏」甚至 ANR。
/// 因此这几个命令必须是 `async fn`，并在 blocking 线程池里等待插件结果。
async fn call_blocking<T>(command: &'static str, payload: serde_json::Value) -> AppResult<T>
where
    T: DeserializeOwned + Send + 'static,
{
    let joined = tauri::async_runtime::spawn_blocking(move || call::<T>(command, payload))
        .await
        .map_err(|e| AppError::Library(format!("SAF {command} 任务异常: {e}")))?;
    joined
}

/// 打开系统目录选择器，取得持久化授权并把音频镜像到内部缓存。
/// 用户取消时返回错误，前端据此保持原曲库配置不变。
#[tauri::command]
pub async fn android_pick_library_tree() -> AppResult<SafRoot> {
    call_blocking("pickAndSync", serde_json::json!({})).await
}

/// 重新同步所有已授权目录树（新增/删除的音乐文件由此进入曲库）。
#[tauri::command]
pub async fn android_sync_library() -> AppResult<SafSyncResult> {
    call_blocking("syncAll", serde_json::json!({})).await
}

/// 撤销某个目录树授权并清理镜像缓存。
#[tauri::command]
pub async fn android_release_library_tree(tree_uri: String) -> AppResult<()> {
    let _: serde_json::Value =
        call_blocking("releaseTree", serde_json::json!({ "treeUri": tree_uri })).await?;
    Ok(())
}
