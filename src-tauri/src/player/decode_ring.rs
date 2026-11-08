//! 解码环形缓冲：生产者（解码线程）/ 消费者（音频输出线程）解耦。
//!
//! 用于「高性能音频输出」：
//!  - 解码不在音频输出线程内进行，避免解码阻塞造成的卡顿；
//!  - 有界环形提供天然背压，防止内存随文件大小无限增长；
//!  - 预解码缓冲（环形容量即预解码时长）+ 下溢静音兜底，消除起播 / 换曲爆音。

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

/// 环形缓冲默认容量：4 秒立体声 i16 @ 44.1k ≈ 4*44100*2 = 352_800 样本（约 705KB）。
/// 该容量即「预解码缓冲时长」：生产者线程至少会领先消费者 ~4 秒解码量。
pub const DEFAULT_RING_SAMPLES: usize = 352_800;
/// 预解码阈值：缓冲达到该样本数（默认 0.5s）即视为就绪，可供起播等待使用。
pub const DEFAULT_PREDECODE_SAMPLES: usize = 44_100;

struct Inner {
    buf: VecDeque<i16>,
    capacity: usize,
    done: bool,
    aborted: bool,
}

/// 有界环形缓冲：多生产者单消费者（本播放器每曲仅一个解码生产者）。
pub struct DecodedRing {
    inner: Mutex<Inner>,
    cond: Condvar,
}

impl DecodedRing {
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                buf: VecDeque::with_capacity(capacity.min(1 << 20)),
                capacity: capacity.max(1),
                done: false,
                aborted: false,
            }),
            cond: Condvar::new(),
        })
    }

    /// 生产者：推送一批解码样本；环形满时阻塞等待（背压），直到消费者取走空间或中止。
    pub fn push_slice(&self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        let mut g = self.inner.lock().unwrap();
        for &s in samples {
            while g.buf.len() >= g.capacity {
                if g.aborted {
                    return;
                }
                g = self.cond.wait(g).unwrap();
            }
            g.buf.push_back(s);
        }
        self.cond.notify_all();
    }

    /// 生产者：标记流结束（EOF）。
    pub fn set_done(&self) {
        let mut g = self.inner.lock().unwrap();
        g.done = true;
        drop(g);
        self.cond.notify_all();
    }

    /// 消费者：阻塞取一个样本；EOF 且缓冲空 → None（流结束）。
    /// 环形空且未 EOF 时阻塞，等待生产者补数据——这是「解码与播放解耦」的关键：
    /// 音频线程不再同步解码，仅在数据未及时到达时短暂让出，不会输出错乱样本（防爆音）。
    pub fn pop_blocking(&self) -> Option<i16> {
        let mut g = self.inner.lock().unwrap();
        loop {
            if let Some(s) = g.buf.pop_front() {
                self.cond.notify_all();
                return Some(s);
            }
            if g.done || g.aborted {
                return None;
            }
            g = self.cond.wait(g).unwrap();
        }
    }

    /// 预解码是否就绪：缓冲样本数 ≥ 阈值（用于起播前等待，避免首段下溢）。
    pub fn pre_decode_ready(&self, threshold: usize) -> bool {
        let g = self.inner.lock().unwrap();
        g.buf.len() >= threshold || g.done
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 中止：消费者丢弃（切歌 / 停止）时通知生产者尽快退出，避免后台把整文件解码完。
    pub fn abort(&self) {
        let mut g = self.inner.lock().unwrap();
        g.aborted = true;
        drop(g);
        self.cond.notify_all();
    }
}

/// 生产者线程提权（尽力而为的占位实现）。
///
/// Android 上真正的 `THREAD_PRIORITY_AUDIO`（=-16）应由 Kotlin 侧在 spawn 解码线程时设定
/// （`android.os.Process.setThreadPriority(THREAD_PRIORITY_AUDIO)`），或经 NDK
/// `pthread_setschedparam`；Rust 侧此处仅留占位，避免引入 libc 依赖与平台分支。
/// 解码本身较轻量，即使未提权，环形缓冲已将其与音频线程解耦，卡顿主要来自未解耦的解码同步。
pub fn elevate_producer_priority() {
    // 由 Kotlin 侧为解码生产者线程设置音频优先级。
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_pop_eof() {
        let ring = DecodedRing::new(16);
        let r = ring.clone();
        let h = std::thread::spawn(move || {
            r.push_slice(&[1, 2, 3]);
            r.set_done();
        });
        assert_eq!(ring.pop_blocking(), Some(1));
        assert_eq!(ring.pop_blocking(), Some(2));
        assert_eq!(ring.pop_blocking(), Some(3));
        assert_eq!(ring.pop_blocking(), None);
        h.join().unwrap();
    }

    #[test]
    fn bounded_backpressure() {
        let ring = DecodedRing::new(4);
        ring.push_slice(&[1, 2, 3]); // 容量 4，len 3 < 4 不阻塞
        let r = ring.clone();
        let h = std::thread::spawn(move || r.push_slice(&[4, 5, 6, 7]));
        // 生产者推入 4 后环形满（len=4==cap）会阻塞，等待消费腾出空间。
        assert_eq!(ring.pop_blocking(), Some(1));
        assert_eq!(ring.pop_blocking(), Some(2));
        assert_eq!(ring.pop_blocking(), Some(3));
        h.join().unwrap(); // 已腾出空间，生产者能推完全部并退出
        assert_eq!(ring.pop_blocking(), Some(4));
        assert_eq!(ring.pop_blocking(), Some(5));
        assert_eq!(ring.pop_blocking(), Some(6));
        assert_eq!(ring.pop_blocking(), Some(7));
    }
}
