//! 应用级缓存与诊断日志目录。
//!
//! Rust 的 `std::env::temp_dir()` 在 Android 上固定返回 `/data/local/tmp`，普通应用
//! 对该目录通常只有 `--x` 权限、`create_dir_all` 必然失败。SACD ISO 分轨需要把单轨
//! DSF/DFF 写到临时文件再交给进程内 FFmpeg 解码；若沿用 temp_dir，车机上会表现为
//! 「ISO 能解析出分轨，但一点播放就报内置解码错误」（缓存目录建不出来）。
//!
//! 因此在启动期把 Tauri 的 `app.path().cache_dir()`（应用私有可写目录）注入这里，
//! 桌面未注入时保持原来的系统临时目录行为不变。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

static CACHE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// 启动期注入一次；重复调用（例如测试）会被忽略。
pub fn init_cache_dir(dir: PathBuf) {
    let _ = CACHE_DIR.set(dir);
}

/// 可写的缓存根目录。
pub fn cache_dir() -> PathBuf {
    CACHE_DIR.get().cloned().unwrap_or_else(std::env::temp_dir)
}

/// 诊断日志目录。
pub fn log_dir() -> PathBuf {
    cache_dir().join("TPlayer")
}

/// 把一行诊断输出镜像到 Android logcat（tag = `TPlayer`）。
///
/// Android 发布版的 Rust `eprintln!` 不进入 logcat，而应用私有 cache 目录在非
/// debuggable 包上也无法 `adb pull`；`__android_log_print` 对 logcat 始终可见
/// （`adb logcat -s TPlayer`），是车机/真机取日志的主通道。非 Android 平台为空操作。
#[allow(unused_variables)]
pub fn android_log(line: &str) {
    #[cfg(target_os = "android")]
    {
        use std::ffi::CString;
        use std::os::raw::{c_char, c_int};
        #[link(name = "log")]
        extern "C" {
            fn __android_log_print(
                prio: c_int,
                tag: *const c_char,
                fmt: *const c_char,
                ...
            ) -> c_int;
        }
        const ANDROID_LOG_INFO: c_int = 4;
        static TAG: &[u8] = b"TPlayer\0";
        let clean: Vec<u8> = line.bytes().filter(|b| *b != 0).collect();
        if let Ok(msg) = CString::new(clean) {
            unsafe {
                __android_log_print(
                    ANDROID_LOG_INFO,
                    TAG.as_ptr() as *const c_char,
                    b"%s\0".as_ptr() as *const c_char,
                    msg.as_ptr(),
                );
            }
        }
    }
}

/// 把解码失败的技术细节写入 `decode.log`，同时输出到 logcat / stderr。
///
/// 前端只看到稳定错误码，真机无法开 USB 调试时，用户仍可从应用缓存目录取到日志。
pub fn append_log(line: &str) {
    eprintln!("{line}");
    android_log(line);
    let dir = log_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("decode.log"))
    {
        let _ = writeln!(file, "{line}");
    }
}
