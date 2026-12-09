//! Android 媒体库目录访问的 Rust 侧桥接与命令。
//!
//! 授权模型：**一次性全局授权**——由 native 层在安装后首次启动时完成一次，
//! 之后不再自动弹出任何授权提示；本模块所有命令都不申请、不撤销逐目录授权。
//! 桌面版曲库以 `config.library_dirs: Vec<String>` 里的绝对路径为根，直接
//! `std::fs::read_dir` 递归；Android 在全局权限授予后同样使用真实绝对路径，
//! 由 Kotlin 插件（com.tplayer.saf.SafPlugin）提供系统目录选择器、存储卷/子目录
//! 浏览与目录清单，扫描 / 解码直接读原文件，不再镜像到内部缓存。
//! 系统目录选择器只负责「选哪个目录」，不产生逐目录授权记录。
//!
//! 本模块只在 Android 目标编译，桌面构建不包含任何相关代码。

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

/// 一个用户所选目录（rootPath 即真实绝对路径，可直接作为曲库根传给 library_add_dir）。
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

/// 重新同步「已选目录清单」（新增/删除的音乐文件由此进入曲库）。
/// 不触发任何授权流程，权限已授予时直接返回真实路径供扫描。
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

/// 列出本机与外置存储卷（含 U 盘 / 移动硬盘），作为目录选择器的根目录。
#[tauri::command]
pub async fn android_list_storage_roots() -> AppResult<StorageRoots> {
    call_blocking("listStorageRoots", serde_json::json!({})).await
}

/// 用系统默认浏览器打开外部网址。
///
/// 复用 SAF 插件的 PluginHandle 通道，不再新增插件；Kotlin 侧发 ACTION_VIEW，
/// 避免 Rust 在 app 进程里 spawn `am` 被 SELinux / 包可见性拦截后静默失败。
/// URL 的安全校验已在 `commands::app::open_external_url` 完成。
pub async fn open_external_url(url: String) -> AppResult<()> {
    let _: serde_json::Value =
        call_blocking("openExternalUrl", serde_json::json!({ "url": url })).await?;
    Ok(())
}

/// 列出某个目录下的直接子目录（一层），供前端逐级浏览。
#[tauri::command]
pub async fn android_list_child_dirs(parent: String) -> AppResult<ChildDirs> {
    call_blocking("listChildDirs", serde_json::json!({ "parent": parent })).await
}

/// 存储访问能力/权限状态（按 Android 版本分层，供前端选择目录访问策略）。
#[tauri::command]
pub async fn android_storage_access_info() -> AppResult<StorageAccessInfo> {
    call_blocking("getStorageAccessInfo", serde_json::json!({})).await
}

/// 用户主动打开系统存储权限设置（设置页手动兜底入口）。
/// 首次启动的一次性全局授权由 native 层完成，目录选择器不再调用本命令；
/// Android 10 及以下该权限不存在，返回 `applicable=false`。
#[tauri::command]
pub async fn android_request_all_files_access() -> AppResult<AllFilesAccess> {
    call_blocking("requestAllFilesAccess", serde_json::json!({})).await
}

/// 把用户勾选的多个本地目录加入曲库白名单（真实路径，不复制），返回各自的根信息。
/// 绝不整盘扫描：只处理所选目录及其子目录里的音频。
#[tauri::command]
pub async fn android_import_local_dirs(dirs: Vec<String>) -> AppResult<SafSyncResult> {
    call_blocking("importLocalDirs", serde_json::json!({ "dirs": dirs })).await
}

/// 当前设备是否提供系统目录选择器（DocumentsUI）。
/// 车机 / 精简 ROM 常裁掉该组件，前端据此直接回退应用内目录浏览器。
#[tauri::command]
pub async fn android_system_picker_available() -> AppResult<SystemPickerAvailability> {
    call_blocking("canUseSystemPicker", serde_json::json!({})).await
}

/// 打开 Android 系统自带的目录选择器，返回用户所选目录的真实绝对路径信息。
///
/// 系统选择器只用来「选哪个目录」：权限来自首次启动的一次性全局授权，Kotlin 侧
/// 不申请逐目录持久授权、不复制任何文件；返回值交给 `android_import_local_dirs`
/// 统一入库。取消、provider 无法映射真实路径时由 Kotlin 侧 reject，前端据此回退。
#[tauri::command]
pub async fn android_pick_library_tree() -> AppResult<SafRoot> {
    call_blocking("pickLibraryTree", serde_json::json!({})).await
}

/// `android_system_picker_available` 的返回结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemPickerAvailability {
    pub available: bool,
}

/// 单个存储卷的元信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageRoot {
    pub path: String,
    pub name: String,
    pub removable: bool,
}

/// `android_list_storage_roots` 的返回结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageRoots {
    pub roots: Vec<StorageRoot>,
}

/// 单个子目录的元信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildDir {
    pub name: String,
    pub path: String,
    pub has_children: bool,
}

/// `android_list_child_dirs` 的返回结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildDirs {
    pub dirs: Vec<ChildDir>,
}

/// `android_storage_access_info` 的返回结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageAccessInfo {
    pub sdk_int: i32,
    /// "legacy"(<29) | "scoped-legacy-read"(==29, Android 10) | "scoped-manage"(>=30)
    pub mode: String,
    pub read_granted: bool,
    pub all_files_granted: bool,
    pub can_request_all_files: bool,
}

/// `android_request_all_files_access` 的返回结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllFilesAccess {
    pub granted: bool,
    /// 该权限在当前系统版本是否适用（仅 Android 11+ 为 true）
    #[serde(default)]
    pub applicable: bool,
}
