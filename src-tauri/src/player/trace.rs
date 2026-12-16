//! 播放链路诊断日志：终端 + 文件双写，用于定位「播放几首后未响应」。
//!
//! 设计目标：
//! - **终端可见**：Windows 发布版是 GUI 子系统进程（`windows_subsystem = "windows"`），
//!   `eprintln!` 默认没有输出端。这里在首次写日志时 `AttachConsole(父进程)` 并打开
//!   `CONOUT$`，从终端启动即可实时看到日志；从资源管理器启动时自动退回只写文件。
//! - **文件兜底**：同时追加到 `<日志目录>/playback.log`（Windows 为
//!   `%LOCALAPPDATA%\TPlayer\logs\playback.log`，其它平台为应用缓存目录下的
//!   `TPlayer/playback.log`），任何启动方式都能事后取；超过 8MB 自动滚动为 `.1`。
//! - **卡死定位**：`OpGuard` 记录当前持有 player 锁的操作，独立看门狗线程每秒检查；
//!   同一操作持锁超过 3 秒即打印，界面无响应时日志会持续指出是哪个操作卡住。
//!
//! 日志本身不做任何播放决策，关闭终端后仍可用文件排查，开销只在事件点发生。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 当前持锁操作（名称 + 开始时刻）。仅在诊断路径写入，读多写少。
static CURRENT_OP: OnceLock<Mutex<Option<(&'static str, Instant)>>> = OnceLock::new();
/// 日志文件句柄：首次写入时打开并常驻，避免每行重开文件。
static LOG_FILE: OnceLock<Mutex<Option<File>>> = OnceLock::new();

fn log_file() -> &'static Mutex<Option<File>> {
    LOG_FILE.get_or_init(|| {
        // Windows 优先落到 %LOCALAPPDATA%\TPlayer\logs，避免 %TEMP% 被清理；
        // 其它平台沿用应用缓存目录（Android 已在启动期注入私有 cacheDir）。
        let dir = log_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("playback.log");
        // 简单滚动：超过 8MB 时把旧文件改名为 .1（覆盖上一份），避免无限增长。
        if std::fs::metadata(&path).map(|m| m.len() > 8 * 1024 * 1024).unwrap_or(false) {
            let _ = std::fs::rename(&path, dir.join("playback.log.1"));
        }
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        Mutex::new(file)
    })
}

fn log_dir() -> std::path::PathBuf {
    #[cfg(windows)]
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return std::path::PathBuf::from(base).join("TPlayer").join("logs");
    }
    crate::paths::log_dir()
}

/// Windows 控制台输出端：附加到父进程控制台后打开 `CONOUT$`。
///
/// 直接 `extern` 声明 `AttachConsole`，不引入新的 windows crate feature；
/// 从终端启动时返回 `Some`，从资源管理器启动时返回 `None`（不影响文件日志）。
#[cfg(windows)]
fn console_sink() -> Option<&'static Mutex<File>> {
    static SINK: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    SINK.get_or_init(|| {
        #[allow(non_snake_case)]
        #[link(name = "kernel32")]
        extern "system" {
            fn AttachConsole(dw_process_id: u32) -> i32;
            fn SetConsoleOutputCP(w_code_page: u32) -> i32;
        }
        // ATTACH_PARENT_PROCESS：父进程已有控制台（cmd / PowerShell / 终端）时接上；
        // 进程已自带控制台（debug 构建）时调用失败，但 CONOUT$ 仍可打开。
        unsafe {
            let _ = AttachConsole(0xFFFF_FFFF);
            // 日志统一 UTF-8：否则中文在 GBK 代码页控制台里显示为乱码。
            let _ = SetConsoleOutputCP(65001);
        }
        OpenOptions::new()
            .write(true)
            .open("CONOUT$")
            .ok()
            .map(Mutex::new)
    })
    .as_ref()
}

/// 后台日志队列容量：满时直接丢弃新日志，绝不阻塞调用方。
/// 诊断日志只求"尽力留下线索"，丢失个别行好过让播放链路卡死。
const LOG_QUEUE_CAP: usize = 2048;

/// 日志发送端：首次 log() 时惰性启动一条专用后台线程，所有实际 IO（文件 +
/// CONOUT$）都在该线程串行完成。
///
/// 关键：调用 log() 的线程（持 player 锁的进度时钟、看门狗等）只做一次
/// `try_send`，不会走到 `console_sink()` / `log_file()` 的同步写与 flush。
/// Windows 从终端启动时若控制台管道无人读取，`writeln!(CONOUT$)` 可能阻塞
/// 数秒；旧实现里看门狗持 SINK 锁阻塞、持 player 锁的 tick 又等同一把锁，
/// 直接放大成界面永久"未响应"。异步化后 IO 阻塞只影响日志线程本身。
static LOG_TX: OnceLock<SyncSender<String>> = OnceLock::new();

fn log_sender() -> &'static SyncSender<String> {
    LOG_TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<String>(LOG_QUEUE_CAP);
        let _ = std::thread::Builder::new()
            .name("play-log".into())
            .spawn(move || {
                // log_dir()/log_file()/console_sink() 的首次惰性初始化也在这里完成；
                // 之后每行只做内存排队 + 本线程的普通写，调用方零阻塞。
                for line in rx {
                    write_line(&line);
                }
            });
        tx
    })
}

/// 真正落盘 + 写终端，仅由 `play-log` 后台线程调用。
fn write_line(line: &str) {
    // 文件优先：先落 playback.log，再尽力写终端。
    if let Ok(mut guard) = log_file().lock() {
        if let Some(file) = guard.as_mut() {
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
    }
    // 终端：Windows 发布版写父控制台；无控制台（资源管理器启动）时退回 stderr。
    // 二者只取其一，否则同一行会在终端出现两遍（一遍乱码、一遍正常）。
    #[cfg(windows)]
    {
        if let Some(sink) = console_sink() {
            if let Ok(mut guard) = sink.lock() {
                let _ = writeln!(guard, "{line}");
                let _ = guard.flush();
            }
        } else {
            eprintln!("{line}");
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("{line}");
        crate::paths::android_log(line);
    }
}

/// 写一行播放诊断日志（终端 + playback.log）。
///
/// 非阻塞：仅格式化后投递到后台日志线程；队列满时丢弃本行。任何持锁调用方
/// 都不会因终端/文件 IO 卡住。
pub fn log(msg: impl AsRef<str>) {
    let now = chrono::Local::now();
    let thread = std::thread::current();
    let thread_name = thread.name().unwrap_or("-");
    let line = format!(
        "[{}][TPlayer][{}] {}",
        now.format("%H:%M:%S%.3f"),
        thread_name,
        msg.as_ref()
    );
    // try_send：队列满立即返回 Err，不等待；日志可丢，播放不能卡。
    let _ = log_sender().try_send(line);
}

/// 持锁操作守卫：进入时登记，离开（含 panic 展开）时注销。
pub struct OpGuard {
    name: &'static str,
    started: Instant,
}

impl OpGuard {
    pub fn begin(name: &'static str) -> Self {
        let started = Instant::now();
        if let Ok(mut g) = CURRENT_OP.get_or_init(|| Mutex::new(None)).lock() {
            *g = Some((name, started));
        }
        Self { name, started }
    }

    pub fn elapsed_ms(&self) -> u128 {
        self.started.elapsed().as_millis()
    }
}

impl Drop for OpGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = CURRENT_OP.get_or_init(|| Mutex::new(None)).lock() {
            let same = matches!(
                g.as_ref(),
                Some((name, started)) if *name == self.name && *started == self.started
            );
            if same {
                *g = None;
            }
        }
    }
}

/// 当前操作持锁是否已超过 `limit`。
pub fn current_op_held(limit: Duration) -> Option<(&'static str, Duration)> {
    let g = CURRENT_OP.get_or_init(|| Mutex::new(None)).lock().ok()?;
    let (name, started) = (*g)?;
    let held = started.elapsed();
    (held >= limit).then_some((name, held))
}

/// 启动看门狗线程：每秒检查一次，持锁超 3 秒即持续打印（时长递增）。
///
/// 时钟线程本身可能正阻塞在 `lock()` 上无法打印，所以必须由独立线程观察。
pub fn spawn_watchdog() {
    let _ = std::thread::Builder::new()
        .name("play-watchdog".into())
        .spawn(|| loop {
            std::thread::sleep(Duration::from_secs(1));
            if let Some((op, held)) = current_op_held(Duration::from_secs(3)) {
                log(format!(
                    "[watchdog] player 锁已被 `{op}` 持有 {}ms，界面可能无响应",
                    held.as_millis()
                ));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_guard_is_detected_then_cleared() {
        // CURRENT_OP 是全局单例，多个用例并行会互相干扰，故合并为一个用例。
        assert!(current_op_held(Duration::from_millis(0)).is_none());
        {
            let guard = OpGuard::begin("test-lock-holder");
            let detected = current_op_held(Duration::from_millis(0));
            assert!(detected.is_some(), "持锁守卫存在时必须可被看门狗检测");
            assert_eq!(detected.unwrap().0, "test-lock-holder");

            std::thread::sleep(Duration::from_millis(20));
            assert!(guard.elapsed_ms() >= 20, "elapsed_ms 反映真实持锁时长");
        }
        // 守卫释放后（Drop 注销）不再报告。
        assert!(current_op_held(Duration::from_millis(0)).is_none());
    }
}
