//! 解码环形缓冲：生产者（解码线程）/ 消费者（音频输出线程）解耦。
//!
//! 用于「高性能音频输出」：
//!  - 解码不在音频输出线程内进行，避免解码阻塞造成的卡顿；
//!  - 有界环形提供天然背压，防止内存随文件大小无限增长；
//!  - 预解码缓冲（环形容量即预解码时长）+ 下溢静音兜底，消除起播 / 换曲爆音。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::cpal::default_host;

/// 独占输出生效时的采样率覆盖（0 = 未启用，回落 cpal 查询）。
///
/// 独占模式由 WASAPI 协商出实际采样率（可能不等于系统共享混音率），
/// `RingBridgeSource` 的生产者线程必须按该采样率重采样，否则环形里存的是
/// 共享率样本、渲染线程按独占率写出 → 音调偏移/欠载。
static OUTPUT_RATE_OVERRIDE: AtomicU32 = AtomicU32::new(0);

/// 设置/清除独占输出采样率覆盖（`None` 恢复按 cpal 设备查询）。
pub fn set_output_rate_override(rate: Option<u32>) {
    OUTPUT_RATE_OVERRIDE.store(rate.unwrap_or(0), Ordering::Relaxed);
}

/// 设备采样率缓存：Android/Oboe 上每次 `default_output_config()` 会触发约 52 次
/// JNI 枚举（13 档采样率 × 2 声道掩码 × 2 格式），每首歌 play/preload 都查一次
/// 会在弱车机上明显拖慢起播并放大预加载超时。设备采样率只在重建输出流时变化，
/// 由 `invalidate_device_rate_cache()` 清除后重新查询。
static DEVICE_RATE_CACHE: AtomicU32 = AtomicU32::new(0);

/// 设备默认输出格式缓存（采样率, 位深, 声道数）：同 `DEVICE_RATE_CACHE`，
/// 避免 publish_output_status 每次起播/预加载都再触发一轮 52 次 JNI 枚举。
static DEVICE_FORMAT_CACHE: Mutex<Option<(u32, u16, u16)>> = Mutex::new(None);

/// 输出流重建 / 切换设备后调用：下次查询重新读取设备默认配置。
pub fn invalidate_device_rate_cache() {
    DEVICE_RATE_CACHE.store(0, Ordering::Relaxed);
    if let Ok(mut g) = DEVICE_FORMAT_CACHE.lock() {
        *g = None;
    }
}

/// 读取当前输出设备的默认格式 `(采样率, 位深, 声道数)`（带缓存）。
pub fn device_output_format() -> Option<(u32, u16, u16)> {
    if let Ok(g) = DEVICE_FORMAT_CACHE.lock() {
        if let Some(v) = *g {
            return Some(v);
        }
    }
    let cfg = default_host()
        .default_output_device()
        .and_then(|d| d.default_output_config().ok())?;
    let v = (
        cfg.sample_rate().0,
        (cfg.sample_format().sample_size() * 8) as u16,
        cfg.channels(),
    );
    if let Ok(mut g) = DEVICE_FORMAT_CACHE.lock() {
        *g = Some(v);
    }
    Some(v)
}

/// 读取当前音频输出设备的采样率。独占生效时优先返回独占协商值；
/// 否则查 cpal 默认设备（带缓存），失败回落 48_000。
pub fn device_sample_rate() -> u32 {
    let override_rate = OUTPUT_RATE_OVERRIDE.load(Ordering::Relaxed);
    if override_rate > 0 {
        return override_rate;
    }
    let cached = DEVICE_RATE_CACHE.load(Ordering::Relaxed);
    if cached > 0 {
        return cached;
    }
    let rate = default_host()
        .default_output_device()
        .and_then(|d| d.default_output_config().ok())
        .map(|c| c.sample_rate().0)
        .unwrap_or(48_000);
    if rate > 0 {
        DEVICE_RATE_CACHE.store(rate, Ordering::Relaxed);
    }
    rate
}

/// 有状态立体声重采样器：在生产者线程内跨批保持插值相位，
/// 并把多声道下混为立体声。修复此前三个致命 bug：
///  1. 把交错 L/R 当一维信号插值 → L/R 串扰噪声；
///  2. 每批相位从 0 重启 → 批次边界（~46ms）周期性咔哒；
///  3. 输出可能为奇数长度 → 环形里 L/R 配对逐批翻转。
///
/// 现在按**声道分别**线性插值，相位跨批延续，且永远输出完整帧（偶数样本）。
pub struct StereoResampler {
    src_rate: u32,
    dst_rate: u32,
    /// 全局源帧索引（跨批累积），用于计算插值位置
    frame_pos: f64,
    /// 上一批最后一个立体声帧，用于跨批插值
    last_l: f32,
    last_r: f32,
    has_last: bool,
}

impl StereoResampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate,
            dst_rate,
            frame_pos: 0.0,
            last_l: 0.0,
            last_r: 0.0,
            has_last: false,
        }
    }

    /// 输入任意声道的交错 i16 样本，输出设备采样率的立体声交错 i16（偶数长度）。
    pub fn process(&mut self, samples: &[i16], src_channels: u16) -> Vec<i16> {
        if self.src_rate == self.dst_rate && src_channels == 2 {
            return samples.to_vec();
        }
        // 第一步：下混到立体声帧（每帧两个 f32）
        let ch = src_channels.max(1) as usize;
        let mut frames: Vec<(f32, f32)> = Vec::with_capacity(samples.len() / ch + 1);
        for frame in samples.chunks_exact(ch) {
            let (left, right) = if ch == 1 {
                let m = frame[0] as f32;
                (m, m)
            } else if ch == 2 {
                // 立体声原样保留：此前无条件乘 0.8（rest=0）会把音量衰减 20%
                (frame[0] as f32, frame[1] as f32)
            } else {
                // 多声道下混：主声道为主，环绕声道少量混入
                let l = frame[0] as f32;
                let r = frame[1] as f32;
                let rest: f32 = frame[2..].iter().map(|&s| s as f32).sum::<f32>() / (ch - 2) as f32;
                (l * 0.8 + rest * 0.2, r * 0.8 + rest * 0.2)
            };
            frames.push((
                left.clamp(-32768.0, 32767.0),
                right.clamp(-32768.0, 32767.0),
            ));
        }

        // 第二步：按帧位置分别插值 L/R，相位跨批延续
        let ratio = self.dst_rate as f64 / self.src_rate as f64;
        let src_frames = frames.len() as f64;
        let start = self.frame_pos;
        let end = start + src_frames;
        let base = start as usize; // 本批 frames[0] 的全局帧号
        let out_frames = ((end * ratio).ceil() - (start * ratio).floor()).max(0.0) as usize;
        let mut out = Vec::with_capacity(out_frames * 2);

        // 把全局帧号映射到本批本地索引。
        // 批尾越界（idx >= 本批末尾）时必须用**本批**最后一帧保持——之前的 bug
        // 是回退到 self.last_*（上一批末帧），导致每批尾部插值到 ~46ms 前的旧样本，
        // 约每 46ms 一次幅度跳变（~21Hz 周期性咔哒/底噪）。
        // self.last_* 只用于 idx < base（早于本批，理论不会发生）的兜底。
        let last_frame = frames.last().copied();
        let frame_at = |idx: usize| -> (f32, f32) {
            if idx >= base {
                if let Some(&f) = frames.get(idx - base) {
                    return f;
                }
                if let Some(f) = last_frame {
                    return f;
                }
            }
            if self.has_last {
                (self.last_l, self.last_r)
            } else {
                (0.0, 0.0)
            }
        };

        for n in 0..out_frames {
            let dst_frame = start * ratio + n as f64;
            let src_pos = dst_frame / ratio;
            let src_idx = src_pos.floor() as usize;
            let frac = (src_pos - src_idx as f64) as f32;

            // 左/右分别取相邻帧插值，绝不交叉声道
            let (cur_l, cur_r) = frame_at(src_idx);
            let (next_l, next_r) = frame_at(src_idx + 1);

            let l = cur_l + (next_l - cur_l) * frac;
            let r = cur_r + (next_r - cur_r) * frac;
            out.push(l.clamp(-32768.0, 32767.0).round() as i16);
            out.push(r.clamp(-32768.0, 32767.0).round() as i16);
        }

        // 更新跨批状态：帧位置推进到本批末尾；保存末帧供下批插值
        self.frame_pos = end;
        if let Some(&(l, r)) = frames.last() {
            self.last_l = l;
            self.last_r = r;
            self.has_last = true;
        }
        out
    }
}

/// 无状态包装（供测试/一次性转换使用）
pub fn convert_to_device_rate(
    samples: &[i16],
    src_rate: u32,
    src_channels: u16,
    dst_rate: u32,
) -> Vec<i16> {
    let mut r = StereoResampler::new(src_rate, dst_rate);
    r.process(samples, src_channels)
}

/// 环形缓冲默认容量：8 秒立体声 i16 @ 44.1k ≈ 8*44100*2 = 705_600 样本（约 1.4MB）。
/// 该容量即「预解码缓冲时长」：生产者线程至少会领先消费者 ~8 秒解码量，
/// 足以吸收车机上的 I/O 抖动与解码尖峰，避免欠载破音。
pub const DEFAULT_RING_SAMPLES: usize = 705_600;
/// 预解码阈值：缓冲达到该样本数（默认 0.5s）即视为就绪，可供起播等待使用。
pub const DEFAULT_PREDECODE_SAMPLES: usize = 44_100;

/// 按采样率计算环形容量：目标 8 秒立体声音频，下限为 4s@44.1k，上限 8M 样本
/// （约 16MB）。高采样率（192k/384k）按实际码率放大，避免缓冲时长被压缩到不足 2 秒。
pub fn ring_capacity_for(sample_rate: u32) -> usize {
    (sample_rate as usize)
        .saturating_mul(2)
        .saturating_mul(8)
        .clamp(352_800, 8_000_000)
}

struct Inner {
    buf: VecDeque<i16>,
    capacity: usize,
    done: bool,
    aborted: bool,
}

/// 有界环形缓冲：多生产者单消费者（本播放器每曲仅一个解码生产者）。
pub struct DecodedRing {
    inner: Mutex<Inner>,
    /// 消费者等数据（空→非空时通知）；生产者等空间（满→非满时通知）。
    /// 分开Condvar + notify_one，避免每样本 notify_all 的惊群。
    not_empty: Condvar,
    not_full: Condvar,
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
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        })
    }

    /// 生产者：推送一批解码样本；环形满时阻塞等待（背压），直到消费者取走空间或中止。
    pub fn push_slice(&self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // 只在"满→非满"边沿通知一次生产者（本播放器单生产者，notify_one 足够）。
        let was_full = g.buf.len() >= g.capacity;
        for &s in samples {
            while g.buf.len() >= g.capacity {
                if g.aborted || g.done {
                    if was_full {
                        self.not_full.notify_one();
                    }
                    return;
                }
                g = self.not_full.wait(g).unwrap();
            }
            // 消费者已"退休"该环（换源）：生产者立即停手，不再堆积数据。
            if g.aborted || g.done {
                return;
            }
            g.buf.push_back(s);
        }
        drop(g);
        self.not_empty.notify_one();
    }

    /// 生产者：标记流结束（EOF）。
    pub fn set_done(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.done = true;
        drop(g);
        self.not_empty.notify_one();
        self.not_full.notify_one();
    }

    /// 消费者：阻塞取一个样本；EOF 且缓冲空 → None（流结束）。
    /// 环形空且未 EOF 时阻塞，等待生产者补数据——这是「解码与播放解耦」的关键：
    /// 音频线程不再同步解码，仅在数据未及时到达时短暂让出，不会输出错乱样本（防爆音）。
    pub fn pop_blocking(&self) -> Option<i16> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(s) = g.buf.pop_front() {
                // 仅当取之前是满的，才通知生产者有空间；绝大多数样本不会触发。
                // 注意：这里在持锁状态下 notify_one 是安全的（生产者醒来后需重新拿锁）。
                // 由于无法在 pop 前知道 was_full，改用 len 判断：满阈值时通知。
                if g.buf.len() + 1 >= g.capacity {
                    self.not_full.notify_one();
                }
                return Some(s);
            }
            if g.done || g.aborted {
                return None;
            }
            g = self.not_empty.wait(g).unwrap();
        }
    }

    /// 消费者：实时音频回调专用——**绝不阻塞**。
    ///
    /// `pop_blocking()` 会在环形空时挂起调用线程。音频回调线程被挂起会直接造成
    /// WASAPI 缓冲欠载，驱动重放旧缓冲或输出未初始化数据，听感就是「刺啦」白噪。
    /// 这里在暂时无数据时补 0（静音），只在真正 EOF / 中止时返回 `None` 结束曲目。
    pub fn pop_realtime(&self) -> Option<i16> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = g.buf.pop_front() {
            if g.buf.len() + 1 >= g.capacity {
                self.not_full.notify_one();
            }
            return Some(s);
        }
        if g.done || g.aborted {
            return None;
        }
        Some(0)
    }

    /// 预解码是否就绪：缓冲样本数 ≥ 阈值（用于起播前等待，避免首段下溢）。
    pub fn pre_decode_ready(&self, threshold: usize) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.buf.len() >= threshold || g.done
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 中止：消费者丢弃（切歌 / 停止）时通知生产者尽快退出，避免后台把整文件解码完。
    pub fn abort(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.aborted = true;
        drop(g);
        self.not_empty.notify_one();
        self.not_full.notify_one();
    }

    /// 生产者侧查询：是否已被消费者中止。解码线程每批推送后据此尽快收尾，
    /// 避免切歌后仍把整文件解完（车机弱 CPU 上尤其明显）。
    pub fn is_aborted(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .aborted
    }

    /// 生产者侧查询：该环是否已结束（被中止或被标记 EOF）。
    ///
    /// 与 `is_aborted` 的区别：`set_done()` 用于"退休"——生产者停止写入，
    /// 但消费者仍可取走已缓冲的数据（独占换源时的接缝交叉淡化依赖这一点）。
    pub fn is_finished(&self) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.aborted || g.done
    }
}

/// 生产者线程提权（尽力而为）。
///
/// 解码线程与音频线程虽然已通过环形缓冲解耦，但在车机这类弱 SoC + 高负载场景下，
/// 默认优先级的解码线程会被 UI / 扫描 / 网络线程抢占，导致环形补数不及时而下溢。
/// 这里直接对**当前线程**提权：
///  - Windows：`SetThreadPriority(THREAD_PRIORITY_HIGHEST)`；
///  - Linux / Android / macOS：先尝试 `SCHED_FIFO` 实时策略（多数 Android 应用无权限
///    会被拒），失败再退回 `nice -10`。
/// 全部为 best-effort：无权限时静默失败，不影响播放。
///
/// 说明：Android 上若希望达到 `THREAD_PRIORITY_AUDIO`（-16）的更强效果，仍可在 Kotlin
/// 侧对 `decode-prod` 线程调用 `Process.setThreadPriority(THREAD_PRIORITY_AUDIO)`。
pub fn elevate_producer_priority() {
    #[cfg(windows)]
    unsafe {
        // kernel32：把当前解码线程提到 HIGHEST（避开 TIME_CRITICAL 抢占 UI 的风险）。
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(handle: isize, priority: i32) -> i32;
        }
        const THREAD_PRIORITY_HIGHEST: i32 = 2;
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }

    #[cfg(any(target_os = "android", target_os = "linux", target_os = "macos"))]
    unsafe {
        #[repr(C)]
        struct SchedParam {
            sched_priority: i32,
        }
        extern "C" {
            fn pthread_self() -> usize;
            fn pthread_setschedparam(
                thread: usize,
                policy: i32,
                param: *const SchedParam,
            ) -> i32;
            fn setpriority(which: i32, who: u32, prio: i32) -> i32;
        }
        const SCHED_FIFO: i32 = 1;
        const PRIO_PROCESS: i32 = 0;
        let param = SchedParam { sched_priority: 40 };
        if pthread_setschedparam(pthread_self(), SCHED_FIFO, &param) != 0 {
            // 无实时调度权限：退回到较高的静态优先级。
            setpriority(PRIO_PROCESS, 0, -10);
        }
    }

    #[cfg(not(any(
        windows,
        target_os = "android",
        target_os = "linux",
        target_os = "macos"
    )))]
    {
        // 其它平台保持默认优先级。
    }
}

/// 通用「解码器 → 有界环形」桥接源。
///
/// 把任意逐样本解码器（如 `FfmpegSource`）放进**独立生产者线程**解码，消费者
/// （rodio 音频输出线程）只从环形取样本。这是消除「音频线程边播边解码」卡顿的
/// 关键：APE / DSD 等重解码即使突发占用 CPU，也只影响生产者线程，不再阻塞音频回调。
pub struct RingBridgeSource {
    ring: Arc<DecodedRing>,
    sample_rate: u32,
    channels: u16,
    total_duration: Option<std::time::Duration>,
    /// 性能观测降频计数器（每 512 样本读一次环形水位）
    observe_counter: u32,
}

impl RingBridgeSource {
    /// 启动生产者线程并返回桥接源。
    ///
    /// `producer` 为已打开的逐样本解码器（必须是 `Send + 'static`，例如 `FfmpegSource`）；
    /// `channels` / `sample_rate` / `total_duration` 由调用方在移动 `producer` 前取出。
    pub fn spawn(
        mut producer: impl Iterator<Item = i16> + Send + 'static,
        channels: u16,
        sample_rate: u32,
        total_duration: Option<std::time::Duration>,
    ) -> Self {
        // 环形容量按**设备采样率**算：生产者线程内已把样本重采样到设备率，
        // 环形里存的是设备采样率的立体声 i16。用源采样率算容量会让
        // 96k→48k 时实际缓冲时长减半（预解码不足，车机切歌易下溢）。
        let dst_rate = device_sample_rate();
                let ring = DecodedRing::new(ring_capacity_for(dst_rate));
                let prod_ring = ring.clone();
                // 先把源采样率/声道 clone 出来：闭包 move 后这两个值不能再被返回值构造使用。
                let src_rate = sample_rate;
                let src_channels = channels;
                std::thread::Builder::new()
                                    .name("decode-prod".into())
                                    .spawn(move || {
                                        elevate_producer_priority();
                                        // 每批 4096 样本：兼顾锁开销与首帧延迟。
                                        let mut batch: Vec<i16> = Vec::with_capacity(4096);
                                        // 有状态重采样器：跨批保持相位，避免批次边界咔哒/LR错位
                                        let mut resampler = StereoResampler::new(src_rate, dst_rate);
                                        let mut converted: Vec<i16> = Vec::new();
                                        loop {
                                            if prod_ring.is_aborted() {
                                                break;
                                            }
                                            batch.clear();
                                            for _ in 0..4096 {
                                                match producer.next() {
                                                    Some(s) => batch.push(s),
                                                    None => break,
                                                }
                                            }
                                            if batch.is_empty() {
                                                break;
                                            }
                                            // 格式已匹配：直接推原批次，零分配零拷贝。
                                            // 否则在生产者线程内重采样到设备采样率 + 立体声，
                                            // 环形里始终是设备格式，rodio 只做直通。
                                            if src_rate == dst_rate && src_channels == 2 {
                                                prod_ring.push_slice(&batch);
                                            } else {
                                                converted = resampler.process(&batch, src_channels);
                                                prod_ring.push_slice(&converted);
                                            }
                                        }
                                        prod_ring.set_done();
                                    })
                                    .expect("failed to spawn decode-prod thread");
                Self {
                    ring,
                    // 暴露给 rodio 的必须是设备采样率/立体声：环形里已经是这个格式，
                    // 若仍报源采样率，rodio 会在音频回调线程里再做一次实时重采样，
                                    // 抢占实时输出 → 车机切歌时的"刺啦"噪声。
                    sample_rate: dst_rate,
                    channels: 2,
                    total_duration,
                    observe_counter: 0,
                    }
    }
}

impl Iterator for RingBridgeSource {
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        // 性能观测（全平台）：回调间隔每次记（纯原子），环形水位每 512 样本采一次
        // （len() 需拿 Mutex，降频避免重新引入每样本锁竞争）。
        crate::player::performance::observe_call();
        self.observe_counter = self.observe_counter.wrapping_add(1);
        if self.observe_counter & 511 == 0 {
            crate::player::performance::observe_ring_level(self.ring.len());
        }
        // 音频回调线程绝不阻塞：环形暂时空时补静音，等生产者补数。
        // 阻塞会让 WASAPI 回调超时，驱动输出旧缓冲/垃圾数据 → 可闻白噪。
        self.ring.pop_realtime()
    }
}

impl Drop for RingBridgeSource {
    fn drop(&mut self) {
        // 消费者丢弃（切歌 / 停止）时中止生产者，避免后台把整文件解码完。
        self.ring.abort();
    }
}

impl rodio::Source for RingBridgeSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<std::time::Duration> {
        self.total_duration
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 重采样必须保持 L/R 分离：左声道恒定、右声道静音时，输出右声道应始终为 0
    /// （修复此前把交错 L/R 当一维插值导致的串扰白噪音）。
    #[test]
    fn resampler_keeps_channels_separate() {
        let mut r = StereoResampler::new(44_100, 48_000);
        // 左=10000，右=0，共 4096 帧
        let mut input = Vec::with_capacity(8192);
        for _ in 0..4096 {
            input.push(10_000);
            input.push(0);
        }
        let out = r.process(&input, 2);
        assert_eq!(out.len() % 2, 0, "输出必须为完整帧（偶数样本）");
        for pair in out.chunks_exact(2) {
            assert!(pair[0] > 0, "左声道应有信号");
            assert_eq!(pair[1], 0, "右声道应保持静音，不得被左声道串扰");
        }
    }

    /// 跨批相位连续：两批各 4096 帧拼接的输出，不应出现批次边界的幅度跳变
    #[test]
    fn resampler_cross_batch_has_no_discontinuity() {
        let mut r = StereoResampler::new(44_100, 48_000);
        // 源信号连续：第一批 0→20000，第二批 20000→40000（截断到 i16 范围用折返）
        let mut batch1 = Vec::with_capacity(8192);
        let mut batch2 = Vec::with_capacity(8192);
        for i in 0..4096 {
            let v1 = ((i as f32 / 4096.0) * 16000.0) as i16;
            batch1.push(v1);
            batch1.push(v1);
            let v2 = (16000.0 + (i as f32 / 4096.0) * 8000.0) as i16;
            batch2.push(v2);
            batch2.push(v2);
        }
        let out1 = r.process(&batch1, 2);
        let out2 = r.process(&batch2, 2);
        assert_eq!(out1.len() % 2, 0);
        assert_eq!(out2.len() % 2, 0);
        // 第一批末样本与第二批首样本应接近（同一连续信号）
        let last = out1[out1.len() - 2] as i32;
        let first = out2[0] as i32;
        assert!(
            (last - first).abs() < 3000,
            "批次边界跳变过大: {last} -> {first}"
        );
    }

    /// 批尾不得回退到「上一批」的旧帧：恒定信号时每批输出末尾应仍接近常数值。
    /// 之前的 bug 让 frame_at 越界时取 self.last_*（上一批末帧），
    /// 在渐变信号上表现为每批尾部 ~21Hz 周期性尖峰（白噪音）。
    #[test]
    fn resampler_batch_tail_no_stale_frame() {
        let mut r = StereoResampler::new(44_100, 48_000);
        let mut batch = Vec::with_capacity(8192);
        // 每批内部从 0 线性升到 16000；批与批之间是连续的（第二批 16000→32000）
        for base in [0i32, 16_000] {
            batch.clear();
            for i in 0..4096 {
                let v = (base + ((i as f32 / 4096.0) * 16_000.0) as i32) as i16;
                batch.push(v);
                batch.push(v);
            }
            let out = r.process(&batch, 2);
            // 该批输出的最后一帧应接近该批源末值（±5%），绝不能掉回上一批起点
            let tail = out[out.len() - 2] as i32;
            let expected_end = base + 16_000;
            assert!(
                (tail - expected_end).abs() < expected_end / 20,
                "批尾回退到旧帧: tail={tail}, expected≈{expected_end}"
            );
        }
    }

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

    /// 音频回调取数绝不阻塞：空环形应补静音，EOF 后才结束。
    #[test]
    fn pop_realtime_never_blocks() {
        let ring = DecodedRing::new(8);
        assert_eq!(ring.pop_realtime(), Some(0), "空缓冲应补静音");
        ring.push_slice(&[7, 8]);
        assert_eq!(ring.pop_realtime(), Some(7));
        assert_eq!(ring.pop_realtime(), Some(8));
        assert_eq!(ring.pop_realtime(), Some(0));
        ring.set_done();
        assert_eq!(ring.pop_realtime(), None, "EOF 后应结束");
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
