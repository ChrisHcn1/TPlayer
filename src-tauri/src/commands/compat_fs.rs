//! 兼容层（前端 CompatPlayer）文件读取命令
//!
//! 背景：前端读文件的两条通道（plugin-fs / assetProtocol）scope 静态限定在
//! capabilities 与 tauri.conf.json（$AUDIO、$HOME/Music 等），无法覆盖用户
//! 任意盘符的曲库目录；而曲库扫描、原生播放都在 Rust 侧读文件。本模块把
//! 「读库内文件字节」挪到 Rust 侧执行，并沿用同一安全边界：任何路径参数
//! 必须通过 `security::ensure_allowed`（白名单 = config.libraryDirs）。
//!
//! 大文件返回走 `tauri::ipc::Response`（二进制 IPC 通道），避免 `Vec<u8>`
//! JSON 序列化带来的性能与内存问题。

use std::io::Read;
use std::path::Path;

use tauri::ipc::Response;
use tauri::{AppHandle, Manager};

use crate::error::{AppError, AppResult};
use crate::security;
use crate::AppState;

/// 校验路径位于曲库白名单内（与 capabilities / assetProtocol 语义一致的第三层防线）。
///
/// 白名单口径：① 路径已登记在曲库内（权威来源——config.library_dirs 可能被重置，
/// 而曲库数据持久化于 SQLite，扫描产物仍在）；② 退回 config.libraryDirs 前缀匹配
/// （大小写不敏感 + 分隔符边界）。基础规范化沿用 security::normalize（拒绝 .. 越权）。
pub(crate) fn ensure_library_path(state: &AppState, path: &str) -> AppResult<std::path::PathBuf> {
    let normalized = security::normalize(Path::new(path))?;
    let norm = normalize_path_str(path);

    if state.library.lock().unwrap_or_else(|e| e.into_inner()).has_file_path(path) {
        return Ok(normalized);
    }

    let roots: Vec<String> = state.config.lock().unwrap_or_else(|e| e.into_inner()).library_dirs.clone();
    let allowed = roots.iter().any(|root| {
        let r = normalize_path_str(root);
        !r.is_empty()
            && norm.starts_with(&r)
            && (norm.len() == r.len() || norm.as_bytes()[r.len()] == PATH_SEP)
    });
    if allowed {
        return Ok(normalized);
    }

    // 不回显白名单根目录：错误经 IPC 上屏 / 落日志，曲库路径常含 UNC、
    // 用户名等隐私信息。
    Err(AppError::Library(format!(
        "compat 白名单拒绝: path={path} inLibrary=false"
    )))
}

/// 白名单前缀比较用的路径归一化 + 分隔符边界字符（平台隔离）。
///
/// Windows：反斜杠语义 + 大小写折叠（NTFS 语义）。
/// Linux：POSIX 语义——路径分隔符本就是 `/`、大小写敏感。旧实现把 `/` 统一
///   替换为 `\\` 虽因两侧一致仍能工作，但属于 Windows 语义硬编码，且大小写
///   折叠会把 `/Music` 与 `/music` 视为同一目录，与 Linux 文件系统语义不符。
///   平台分支修齐（NTFS 挂载点在 Linux 同样以 POSIX 路径暴露）：Linux 原样
///   比较（文件名中合法出现的 `\` 字符不受影响），边界字符取 `/`。
#[cfg(windows)]
fn normalize_path_str(s: &str) -> String {
    s.replace('/', "\\").to_lowercase()
}

#[cfg(windows)]
const PATH_SEP: u8 = b'\\';

#[cfg(not(windows))]
fn normalize_path_str(s: &str) -> String {
    s.to_string()
}

#[cfg(not(windows))]
const PATH_SEP: u8 = b'/';

/// Linux：把入库时写入的容错路径字符串还原为文件系统真实路径。
///
/// NTFS 上的非常规文件名（非 UTF-8）扫描入库时使用 `to_string_lossy()` 容错
/// 编码，直接按该字符串打开会 ENOENT。合法路径零成本（一次 exists 探测），
/// 仅对确实无法直连的路径回父目录反查真实条目（见 `library::scan_linux`）。
#[cfg(target_os = "linux")]
fn real_path(path: &std::path::Path) -> std::path::PathBuf {
    crate::library::scan_linux::resolve_path_str(&path.to_string_lossy())
}

/// 读曲库内音频文件头（前 len 字节，1..=4096）——兼容层魔数预判用
#[tauri::command]
pub async fn compat_read_head(app: AppHandle, path: String, len: u32) -> AppResult<Response> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        compat_read_head_blocking(state, &path, len)
    })
    .await
    .map_err(|e| AppError::Library(format!("读取文件头任务执行失败: {e}")))?
}

fn compat_read_head_blocking(state: &AppState, path: &str, len: u32) -> AppResult<Response> {
    let path = ensure_library_path(state, path)?;
    // Linux：还原非 UTF-8 文件名的容错编码路径（合法路径零成本直连）
    #[cfg(target_os = "linux")]
    let path = real_path(&path);
    let take = len.clamp(1, 4096) as usize;
    let mut file = std::fs::File::open(&path)
        .map_err(|e| AppError::Library(format!("无法打开音频文件 {}: {}", path.display(), e)))?;
    let mut buf = vec![0u8; take];
    let mut total = 0usize;
    while total < take {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(AppError::Library(format!("读取文件头失败: {}", e))),
        }
    }
    buf.truncate(total);
    Ok(Response::new(buf))
}

/// 全量读曲库内音频文件——兼容层 L1/L2 解码用
#[tauri::command]
pub async fn compat_read_full(app: AppHandle, path: String) -> AppResult<Response> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        compat_read_full_blocking(state, &path)
    })
    .await
    .map_err(|e| AppError::Library(format!("读取音频任务执行失败: {e}")))?
}

fn compat_read_full_blocking(state: &AppState, path: &str) -> AppResult<Response> {
    let path = ensure_library_path(state, path)?;
    // Linux：还原非 UTF-8 文件名的容错编码路径（合法路径零成本直连）
    #[cfg(target_os = "linux")]
    let path = real_path(&path);

    // 兜底解码是「整文件读入内存 → wasm 内产出整段 PCM WAV」。
    // 无上限时一张高解析度 DSD/长录音会同时占住 Rust Vec + IPC 副本 +
    // WebView ArrayBuffer + wasm 堆，移动端直接 OOM 黑屏。
    // 这里先按元数据长度挡一道，返回稳定错误码交前端给出明确提示。
    // Android 内存更紧，阈值低于桌面。
    #[cfg(target_os = "android")]
    const MAX_COMPAT_BYTES: u64 = 256 * 1024 * 1024;
    #[cfg(not(target_os = "android"))]
    const MAX_COMPAT_BYTES: u64 = 512 * 1024 * 1024;

    let size = std::fs::metadata(&path)
        .map_err(|e| AppError::Library(format!("无法读取音频文件 {}: {}", path.display(), e)))?
        .len();
    if size > MAX_COMPAT_BYTES {
        return Err(AppError::Library("COMPAT_FILE_TOO_LARGE".into()));
    }

    let bytes = std::fs::read(&path)
        .map_err(|e| AppError::Library(format!("无法读取音频文件 {}: {}", path.display(), e)))?;
    Ok(Response::new(bytes))
}
