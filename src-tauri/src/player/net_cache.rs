//! 网络盘媒体文件本地缓存。
//!
//! 产品决策：网络共享曲目先完整缓存到本地临时目录，再本地解码播放，
//! 避免 ffmpeg / 引擎线程被网络 I/O 阻塞导致未响应。缓存失败或超时
//! 即视为该曲不可播，由调用方跳过并继续下一首。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CACHE_TIMEOUT: Duration = Duration::from_secs(5);
const CACHE_DIR_NAME: &str = "net-cache";

fn cache_dir() -> PathBuf {
    // 与 trace::log_dir 一致的本地应用目录
    #[cfg(windows)]
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join("TPlayer").join(CACHE_DIR_NAME);
    }
    std::env::temp_dir().join("TPlayer").join(CACHE_DIR_NAME)
}

fn cache_path_for(src: &str) -> PathBuf {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    src.hash(&mut h);
    let name = src.rsplit(['\\', '/']).next().unwrap_or("track");
    cache_dir().join(format!("{:x}_{}", h.finish(), name))
}

pub fn cache_file(src: &str) -> Result<PathBuf, String> {
    // 纵深防御：冷却期内的共享直接拒绝 —— 播放路径对不可达共享零网络访问。
    // 正常情况下调用方（play_once）已前置检查，这里兜底其它调用入口。
    if crate::player::net_guard::is_blacklisted(src) {
        return Err("网络共享冷却期内，已跳过缓存".to_string());
    }
    let dst = cache_path_for(src);
    if dst.exists() {
        // 已缓存且非空，直接复用
        if let Ok(meta) = fs::metadata(&dst) {
            if meta.len() > 0 {
                return Ok(dst);
            }
        }
        let _ = fs::remove_file(&dst);
    }
    let _ = fs::create_dir_all(cache_dir());

    // 写入 .part 后再原子改名：超时返回后残留的半成品不会被后续播放复用。
    let part = PathBuf::from(format!("{}.part", dst.display()));
    let _ = fs::remove_file(&part);
    let cancelled = Arc::new(AtomicBool::new(false));

    // 在独立线程里复制，带硬超时；超时/失败即跳过
    let src_owned = src.to_string();
    let dst_owned = dst.clone();
    let part_owned = part.clone();
    let cancelled_flag = Arc::clone(&cancelled);
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("net-cache".into())
        .spawn(move || {
            let result = (|| -> Result<(), String> {
                use std::io::{Read, Write};
                let mut input = fs::File::open(&src_owned).map_err(|e| e.to_string())?;
                let mut output = fs::File::create(&part_owned).map_err(|e| e.to_string())?;
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    let n = input.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    output.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                }
                output.flush().map_err(|e| e.to_string())?;
                drop(output);
                // 调用方已超时放弃：丢弃半成品，不改名（避免残留文件被误复用）
                if cancelled_flag.load(Ordering::Relaxed) {
                    let _ = fs::remove_file(&part_owned);
                    return Ok(());
                }
                fs::rename(&part_owned, &dst_owned).map_err(|e| e.to_string())
            })();
            let _ = tx.send(result);
        });
    if spawned.is_err() {
        return Err("无法创建缓存线程".to_string());
    }
    let started = Instant::now();
    match rx.recv_timeout(CACHE_TIMEOUT) {
        Ok(Ok(())) => {
            crate::player::trace::log(format!(
                "[net-cache] 缓存完成 耗时 {}ms {} -> {}",
                started.elapsed().as_millis(),
                src,
                dst.display()
            ));
            Ok(dst)
        }
        Ok(Err(e)) => {
            let _ = fs::remove_file(&part);
            Err(format!("缓存失败: {e}"))
        }
        Err(_) => {
            // 超时：置取消标记，线程结束时会自行清理；播放路径立即跳过，不阻塞
            cancelled.store(true, Ordering::Relaxed);
            let _ = fs::remove_file(&part);
            Err(format!("缓存超时 {}ms", CACHE_TIMEOUT.as_millis()))
        }
    }
}
