//! 文件关联「双击打开」：捕获进程启动参数里的文件路径，前端就绪后取走入库播放。
//!
//! Windows 通过 tauri.conf.json 的 fileAssociations 注册后，双击音频文件会把路径
//! 作为命令行参数传给新进程。Tauri 2 没有 on_open_files 回调，因此在这里读取
//! std::env::args_os()；前端挂载后调用 open_files_take 拉取，避免 setup 阶段 emit
//! 事件时前端监听尚未注册而丢事件。
//!
//! 已知限制：单实例互斥在 main.rs 里先于本模块执行——已有实例运行时再双击文件，
//! 新进程聚焦旧窗口后直接退出，本次参数不会传入旧进程。首实例启动（最常见场景）
//! 完整支持。

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static PENDING: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();

fn pending() -> &'static Mutex<Vec<PathBuf>> {
    PENDING.get_or_init(|| Mutex::new(Vec::new()))
}

/// 从命令行参数捕获存在的文件路径。仅桌面端调用；移动端无文件关联。
pub fn capture_from_args() {
    let mut files = pending().lock().unwrap_or_else(|e| e.into_inner());
    for arg in std::env::args_os().skip(1) {
        let path = PathBuf::from(arg);
        // 只接收真实存在的文件（过滤 flag、目录、不存在的路径）；
        // 是否音频由前端 importDropped → 后端 library_import_files 统一判定。
        if path.is_file() {
            files.push(path);
        }
    }
}

/// 取走并清空待处理文件（前端启动后调用一次）。
pub fn take() -> Vec<String> {
    let mut files = pending().lock().unwrap_or_else(|e| e.into_inner());
    files
        .drain(..)
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_drains_pending() {
        let mut f = pending().lock().unwrap();
        f.clear();
        f.push(PathBuf::from("a.flac"));
        drop(f);
        let got = take();
        assert_eq!(got, vec!["a.flac"]);
        assert!(take().is_empty());
    }
}
