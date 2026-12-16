//! 独占输出播放实现（共享端 / 独占端统一抽象）。
//!
//! 设计目标：
//!  - 对外暴露与 `rodio::Sink` 同形的极小子集（append / set_volume / set_speed /
//!    pause / play / stop / clear / empty），供引擎在共享 / 独占之间无感切换；
//!  - **独占端**（Windows WASAPI `AUDCLNT_SHAREMODE_EXCLUSIVE`）由「解码泵线程 +
//!    环形缓冲 + 渲染线程」组成，复用引擎既有的 Source 链（解码/EQ/淡变/响度）：
//!      Source ──泵线程(重采样→音量)──▶ DecodedRing ──渲染线程──▶ 声卡
//!  - 任何一步失败都返回 `Err`，由调用方回退共享输出，绝不 panic。
//!
//! 约束（诚实声明）：
//!  - 独占端只在采样率与源一致、解码链为 16bit 整数 PCM、且无变速时才是
//!    "bit-perfect"；变速（rate != 1.0）下引擎会直接使用共享输出；
//!  - 独占端不做交叉淡化与预加载（同一时刻只能有一条独占链路持有设备），
//!    切换曲目时直接停旧链路，避免设备抢占失败被误判为"回退共享"；
//!  - 仅 Windows 实现真正的独占；其它平台 `open` 恒返回 `Err` → 共享回退。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::decode_ring::{DecodedRing, StereoResampler};
#[cfg(windows)]
use super::dsd::{dop_ring_frames, DopPacker, DsdReader, DOP_FRAME_BYTES};
use super::dsd::{DopRing, DsdInfo};

/// 最近一次独占渲染错误（供输出状态快照展示，用户可在设置页看到原因）。
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);
/// 已写入设备的帧数（诊断用：长期为 0 说明渲染线程没有真正出声）。
static FRAMES_WRITTEN: AtomicU64 = AtomicU64::new(0);

/// 读取最近一次独占渲染错误；从未出错时为 None。
pub fn last_error() -> Option<String> {
    LAST_ERROR.lock().ok().and_then(|g| g.clone())
}

/// 读取已写入设备的帧数。
pub fn frames_written() -> u64 {
    FRAMES_WRITTEN.load(Ordering::Relaxed)
}

fn clear_last_error() {
    if let Ok(mut g) = LAST_ERROR.lock() {
        *g = None;
    }
}

fn record_error(message: String) {
    eprintln!("[exclusive] {message}");
    if let Ok(mut g) = LAST_ERROR.lock() {
        if g.is_none() {
            *g = Some(message);
        }
    }
}

/// 与 `rodio::Sink` 对齐的播放端抽象。
pub struct OutputSink {
    kind: SinkKind,
}

enum SinkKind {
    Shared(rodio::Sink),
    Exclusive(Arc<ExclusiveSink>),
}

impl OutputSink {
    pub fn shared(sink: rodio::Sink) -> Self {
        Self {
            kind: SinkKind::Shared(sink),
        }
    }

    pub fn exclusive(sink: Arc<ExclusiveSink>) -> Self {
        Self {
            kind: SinkKind::Exclusive(sink),
        }
    }

    pub fn is_exclusive(&self) -> bool {
        matches!(self.kind, SinkKind::Exclusive(_))
    }

    /// 独占端实际生效的参数（共享端为 None）。
    pub fn exclusive_format(&self) -> Option<super::exclusive::SampleFormat> {
        match &self.kind {
            SinkKind::Shared(_) => None,
            SinkKind::Exclusive(s) => Some(s.format()),
        }
    }

    /// 让独占端直接读取 DSD 源并输出 DoP 帧。共享端不支持（会被 PCM 链路忽略）。
    pub fn start_dop(
        &self,
        path: &std::path::Path,
        info: &DsdInfo,
        start_ms: u64,
    ) -> Result<(), String> {
        match &self.kind {
            SinkKind::Exclusive(s) => s.start_dop(path, info, start_ms),
            SinkKind::Shared(_) => Err("共享输出不支持 DoP，请切换到独占输出".to_string()),
        }
    }

    /// 本链路是否正在输出 DoP 帧（供输出状态快照如实展示）。
    pub fn is_dop(&self) -> bool {
        match &self.kind {
            SinkKind::Exclusive(s) => s.is_dop(),
            SinkKind::Shared(_) => false,
        }
    }

    pub fn append<S>(&self, source: S)
    where
        S: rodio::Source<Item = i16> + Send + 'static,
    {
        match &self.kind {
            SinkKind::Shared(sink) => sink.append(source),
            SinkKind::Exclusive(sink) => sink.append(source),
        }
    }

    /// 请求下一次 append 走"预热换源"：先解码出一段缓冲再原子切换，
    /// 让独占设备在拖动进度时不断流。共享端无需处理（本就能原地 seek）。
    pub fn request_seamless_swap(&self) {
        if let SinkKind::Exclusive(sink) = &self.kind {
            sink.request_seamless_swap();
        }
    }

    pub fn set_volume(&self, volume: f32) {
        match &self.kind {
            SinkKind::Shared(sink) => sink.set_volume(volume),
            SinkKind::Exclusive(sink) => sink.set_volume(volume),
        }
    }

    /// 独占端不支持变速（变速会破坏 bit-perfect），此调用为 no-op；
    /// 引擎在 `rate != 1.0` 时不会选择独占端。
    pub fn set_speed(&self, speed: f32) {
        if let SinkKind::Shared(sink) = &self.kind {
            sink.set_speed(speed);
        }
    }

    pub fn pause(&self) {
        match &self.kind {
            SinkKind::Shared(sink) => sink.pause(),
            SinkKind::Exclusive(sink) => sink.set_paused(true),
        }
    }

    pub fn play(&self) {
        match &self.kind {
            SinkKind::Shared(sink) => sink.play(),
            SinkKind::Exclusive(sink) => sink.set_paused(false),
        }
    }

    pub fn stop(&self) {
        match &self.kind {
            SinkKind::Shared(sink) => sink.stop(),
            SinkKind::Exclusive(sink) => sink.stop(),
        }
    }

    pub fn clear(&self) {
        match &self.kind {
            SinkKind::Shared(sink) => sink.clear(),
            SinkKind::Exclusive(sink) => sink.clear(),
        }
    }

    pub fn empty(&self) -> bool {
        match &self.kind {
            SinkKind::Shared(sink) => sink.empty(),
            SinkKind::Exclusive(sink) => sink.empty(),
        }
    }

    /// 原地定位。独占端不支持（环形缓冲不可回退），由引擎改用「重建源 + 偏移」实现。
    pub fn try_seek(&self, position: std::time::Duration) -> Result<(), String> {
        match &self.kind {
            SinkKind::Shared(sink) => sink.try_seek(position).map_err(|e| e.to_string()),
            SinkKind::Exclusive(_) => Err("独占输出不支持原地 seek".to_string()),
        }
    }
}

impl std::fmt::Debug for OutputSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            SinkKind::Shared(s) => write!(f, "OutputSink::Shared(empty={})", s.empty()),
            SinkKind::Exclusive(s) => write!(f, "OutputSink::Exclusive({:?})", s.format()),
        }
    }
}

/// 独占端共享状态（泵线程 / 渲染线程 / 引擎线程三方可见）。
struct Shared {
    volume: AtomicU32,
    paused: AtomicBool,
    stop: AtomicBool,
    finished: AtomicBool,
    /// 下一次 append 采用"预热后原子换环"（拖动进度用），避免设备断流。
    seamless: AtomicBool,
}

impl Shared {
    /// `paused = true` 用于启动预热：渲染线程保持暂停，既不 Start 也不写设备。
    fn new(paused: bool) -> Self {
        Self {
            volume: AtomicU32::new(1.0f32.to_bits()),
            paused: AtomicBool::new(paused),
            stop: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            seamless: AtomicBool::new(false),
        }
    }
}

/// 独占输出端。
///
/// 生命周期：`open` 打开并协商独占格式 → `append` 起泵线程 → `stop`/`Drop` 收尾。
pub struct ExclusiveSink {
    shared: Arc<Shared>,
    format: super::exclusive::SampleFormat,
    buffer_frames: u32,
    ring_slot: Arc<Mutex<Option<Arc<DecodedRing>>>>,
    dop_slot: Arc<Mutex<Option<Arc<DopRing>>>>,
    pump: Mutex<Option<JoinHandle<()>>>,
    render: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for ExclusiveSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ExclusiveSink {{ rate: {}, channels: {}, bits: {}, buffer_frames: {} }}",
            self.format.sample_rate,
            self.format.channels,
            self.format.bits_per_sample,
            self.buffer_frames
        )
    }
}

/// 有上限地回收线程：超过 200ms 仍未退出就放弃 join（detach）。
///
/// 独占链路的收尾都发生在引擎线程上，任何一次无界 join 都可能把播放命令队列
/// 整条拖住（表现为界面卡死、后续 seek/切歌全部排队）。丢弃 JoinHandle 后，
/// 线程会在下一次消费 / 中止 / 超时时自行退出。
fn retire_thread(handle: Option<JoinHandle<()>>) {
    let Some(h) = handle else { return };
    let deadline = std::time::Instant::now() + Duration::from_millis(200);
    while !h.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    if h.is_finished() {
        let _ = h.join();
    }
}

impl ExclusiveSink {
    /// 打开独占输出并协商格式。
    ///
    /// `requested_rate` 为曲目采样率（0 表示跟随设备原生）。成功返回后，
    /// 全局 `decode_ring` 的"设备采样率"会被覆盖为**实际生效**的独占采样率，
    /// 保证后续 `RingBridgeSource` 生产者按该采样率重采样。
    #[cfg(windows)]
    pub fn open(requested_rate: u32) -> Result<Self, String> {
        Self::open_with(requested_rate, false, false)
    }

    /// DoP 专用：只协商 24/32-bit 立体声，且采样率必须与目标 DSD 的 DoP 频率一致。
    #[cfg(windows)]
    pub fn open_dop(requested_rate: u32) -> Result<Self, String> {
        Self::open_with(requested_rate, false, true)
    }

    /// 启动预热用：打开独占客户端但渲染线程保持暂停（不 Start、不写设备），
    /// 首次播放接管后再解除暂停开始出声。
    #[cfg(windows)]
    pub fn open_paused(requested_rate: u32) -> Result<Self, String> {
        Self::open_with(requested_rate, true, false)
    }

    #[cfg(windows)]
    fn open_with(requested_rate: u32, paused: bool, dop: bool) -> Result<Self, String> {
        clear_last_error();
        FRAMES_WRITTEN.store(0, Ordering::Relaxed);
        let shared = Arc::new(Shared::new(paused));
        let ring_slot: Arc<Mutex<Option<Arc<DecodedRing>>>> = Arc::new(Mutex::new(None));
        let dop_slot: Arc<Mutex<Option<Arc<DopRing>>>> = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel::<Result<(super::exclusive::SampleFormat, u32), String>>();
        let shared_render = shared.clone();
        let slot_render = ring_slot.clone();
        let dop_render = dop_slot.clone();
        let rate = requested_rate;

        let render = std::thread::Builder::new()
            .name("wasapi-exclusive".into())
            .spawn(move || render_loop(rate, dop, shared_render, slot_render, dop_render, tx))
            .map_err(|e| format!("创建独占渲染线程失败: {e}"))?;

        // 有界等待设备协商回执：渲染线程若在 COM/WASAPI 初始化里卡住，
        // 无界 recv 会把引擎线程（单线程命令循环）一起拖死。超时按初始化失败
        // 处理，走既有共享输出回退路径。
        let (format, buffer_frames) = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| "独占渲染线程初始化超时".to_string())?
            .map_err(|e| e)?;

        // 声道必须为 2（泵线程只输出立体声）；位深只支持 16/24/32 整数 PCM。
        // DoP 需要能原样写入标记字节，因此只接受 24/32-bit，且不能回退到别的采样率。
        let invalid = if format.channels != 2 {
            Some(format!(
                "独占设备协商为 {} 声道，当前仅支持立体声独占",
                format.channels
            ))
        } else if dop && !matches!(format.bits_per_sample, 24 | 32) {
            Some(format!(
                "DoP 需要 24/32-bit 独占格式，设备协商为 {} bit",
                format.bits_per_sample
            ))
        } else if dop && requested_rate > 0 && format.sample_rate != requested_rate {
            Some(format!(
                "设备不接受 DoP 目标采样率 {} Hz（实际 {} Hz）",
                requested_rate, format.sample_rate
            ))
        } else if !dop && !matches!(format.bits_per_sample, 16 | 24 | 32) {
            Some(format!(
                "独占设备协商为 {} bit，当前仅支持 16/24/32 bit 整数 PCM",
                format.bits_per_sample
            ))
        } else {
            None
        };
        if let Some(reason) = invalid {
            // 协商结果不可用：停掉渲染线程再返回错误，避免线程泄漏。
            shared.stop.store(true, Ordering::Relaxed);
            let _ = render.join();
            return Err(reason);
        }

        // 让解码环形按独占采样率工作（在此之前 RingBridgeSource 尚不会创建）。
        super::decode_ring::set_output_rate_override(Some(format.sample_rate));

        Ok(Self {
            shared,
            format,
            buffer_frames,
            ring_slot,
            dop_slot,
            pump: Mutex::new(None),
            render: Mutex::new(Some(render)),
        })
    }

    #[cfg(not(windows))]
    pub fn open(_requested_rate: u32) -> Result<Self, String> {
        Err("当前平台尚未实现独占输出（仅 Windows WASAPI 可用）".to_string())
    }

    #[cfg(not(windows))]
    pub fn open_paused(_requested_rate: u32) -> Result<Self, String> {
        Err("当前平台尚未实现独占输出（仅 Windows WASAPI 可用）".to_string())
    }

    #[cfg(not(windows))]
    pub fn open_dop(_requested_rate: u32) -> Result<Self, String> {
        Err("当前平台尚未实现 DoP 输出（仅 Windows WASAPI 可用）".to_string())
    }

    /// 渲染线程是否仍存活（设备被拔出 / 失效时线程会退出，此端不可再复用）。
    pub fn is_alive(&self) -> bool {
        if self.shared.stop.load(Ordering::Relaxed) {
            return false;
        }
        self.render
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|h| !h.is_finished()))
            .unwrap_or(false)
    }

    pub fn format(&self) -> super::exclusive::SampleFormat {
        self.format
    }

    /// 起泵线程：把 Source 链解码结果重采样到独占采样率并写入环形。
    pub fn append<S>(&self, source: S)
    where
        S: rodio::Source<Item = i16> + Send + 'static,
    {
        // 拖动进度：走预热换源，旧环继续播放直到新环攒够数据。
        if self.shared.seamless.swap(false, Ordering::Relaxed) {
            self.append_seamless(source);
            return;
        }
        let src_rate = source.sample_rate();
        let src_channels = source.channels();

        self.clear();
        let ring = DecodedRing::new(super::decode_ring::ring_capacity_for(
            self.format.sample_rate,
        ));
        if let Ok(mut slot) = self.ring_slot.lock() {
            *slot = Some(ring.clone());
        }
        self.shared.finished.store(false, Ordering::Relaxed);

        let shared = self.shared.clone();
        let dst_rate = self.format.sample_rate;
        let handle = std::thread::Builder::new()
            .name("exclusive-pump".into())
            .spawn(move || {
                super::decode_ring::elevate_producer_priority();
                let mut source = source;
                let mut resampler = StereoResampler::new(src_rate, dst_rate);
                let mut batch: Vec<i16> = Vec::with_capacity(4096);
                loop {
                    if ring.is_finished() || shared.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if shared.paused.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    batch.clear();
                    for _ in 0..4096 {
                        match source.next() {
                            Some(s) => batch.push(s),
                            None => break,
                        }
                    }
                    if batch.is_empty() {
                        break;
                    }
                    let mut out = if src_rate == dst_rate && src_channels == 2 {
                        batch.clone()
                    } else {
                        resampler.process(&batch, src_channels)
                    };
                    let volume =
                        f32::from_bits(shared.volume.load(Ordering::Relaxed)).clamp(0.0, 1.0);
                    if (volume - 1.0).abs() > f32::EPSILON {
                        for s in out.iter_mut() {
                            *s = (*s as f32 * volume).clamp(-32768.0, 32767.0) as i16;
                        }
                    }
                    ring.push_slice(&out);
                }
                ring.set_done();
            })
            .ok();
        if let Ok(mut guard) = self.pump.lock() {
            if let Some(old) = guard.take() {
                let _ = old.join();
            }
            *guard = handle;
        }
    }

    /// 标记下一次 append 采用预热换源。
    pub fn request_seamless_swap(&self) {
        self.shared.seamless.store(true, Ordering::Relaxed);
    }

    /// 预热换源：新解码源先写入独立环形并攒够缓冲，随后原子替换渲染线程
    /// 正在消费的环形。切换发生在一次缓冲边界，旧环继续出声直到那一刻，
    /// 因此拖动进度时设备不会断流（只剩解码定位本身的极小接缝）。
    fn append_seamless<S>(&self, source: S)
    where
        S: rodio::Source<Item = i16> + Send + 'static,
    {
        let src_rate = source.sample_rate();
        let src_channels = source.channels();
        let next_ring = DecodedRing::new(super::decode_ring::ring_capacity_for(
            self.format.sample_rate,
        ));
        self.shared.finished.store(false, Ordering::Relaxed);

        let shared = self.shared.clone();
        let dst_rate = self.format.sample_rate;
        let pump_ring = next_ring.clone();
        let handle = std::thread::Builder::new()
            .name("exclusive-pump-swap".into())
            .spawn(move || {
                super::decode_ring::elevate_producer_priority();
                let mut source = source;
                let mut resampler = StereoResampler::new(src_rate, dst_rate);
                let mut batch: Vec<i16> = Vec::with_capacity(4096);
                loop {
                    if pump_ring.is_finished() || shared.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if shared.paused.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    batch.clear();
                    for _ in 0..4096 {
                        match source.next() {
                            Some(s) => batch.push(s),
                            None => break,
                        }
                    }
                    if batch.is_empty() {
                        break;
                    }
                    let mut out = if src_rate == dst_rate && src_channels == 2 {
                        batch.clone()
                    } else {
                        resampler.process(&batch, src_channels)
                    };
                    if out.is_empty() {
                        continue;
                    }
                    let volume = f32::from_bits(shared.volume.load(Ordering::Relaxed))
                        .clamp(0.0, 1.0);
                    if (volume - 1.0).abs() > f32::EPSILON {
                        for s in out.iter_mut() {
                            *s = (*s as f32 * volume).clamp(-32768.0, 32767.0) as i16;
                        }
                    }
                    pump_ring.push_slice(&out);
                }
                pump_ring.set_done();
            })
            .ok();

        // 预热：等新环攒到至少两个渲染块（约 200ms，最多等 1.5s）。期间旧环照常播放。
        let threshold = ((self.buffer_frames / 2) as usize
            * self.format.channels as usize
            * 2)
        .max(self.format.sample_rate as usize / 4)
        .max(4096);
        let deadline = std::time::Instant::now() + Duration::from_millis(1500);
        while !next_ring.is_finished() && !self.shared.stop.load(Ordering::Relaxed) {
            // 暂停态下泵线程不会产出（渲染线程也停着），等满 1.5s 只是白卡引擎线程。
            if self.shared.paused.load(Ordering::Relaxed) {
                break;
            }
            if next_ring.pre_decode_ready(threshold) {
                break;
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        // 原子换环。旧环用 `set_done` "退休"而不是 `abort`：生产者立刻停手，
        // 但已解码的数据仍可被渲染线程取走——接缝处靠它做等功率交叉淡化，
        // 避免硬切产生的爆音（拖动进度 / 切歌听感连续）。
        if let Ok(mut slot) = self.ring_slot.lock() {
            if let Some(old) = slot.replace(next_ring) {
                old.set_done();
            }
        }
        if let Ok(mut guard) = self.pump.lock() {
            retire_thread(guard.take());
            *guard = handle;
        }
    }

    /// 启动 DoP：绕开 PCM 环形，直接把 DSD 数据打包成 24-bit 容器帧写入声卡。
    #[cfg(windows)]
    pub fn start_dop(
        &self,
        path: &std::path::Path,
        info: &DsdInfo,
        start_ms: u64,
    ) -> Result<(), String> {
        if !matches!(self.format.bits_per_sample, 24 | 32) {
            return Err(format!(
                "DoP 需要 24/32-bit 独占格式，当前为 {} bit",
                self.format.bits_per_sample
            ));
        }
        if info.channels != 2 {
            return Err(format!(
                "DoP 仅支持双声道 DSD，当前为 {} 声道",
                info.channels
            ));
        }
        if self.format.sample_rate != info.pcm_rate() {
            return Err(format!(
                "独占采样率 {} Hz 与 DoP 目标 {} Hz 不一致",
                self.format.sample_rate,
                info.pcm_rate()
            ));
        }

        self.clear();
        let ring = Arc::new(DopRing::new(dop_ring_frames(info.pcm_rate())));
        if let Ok(mut slot) = self.dop_slot.lock() {
            *slot = Some(ring.clone());
        }
        self.shared.finished.store(false, Ordering::Relaxed);

        let shared = self.shared.clone();
        let path = path.to_path_buf();
        let info = *info;
        let handle = std::thread::Builder::new()
            .name("wasapi-dop".into())
            .spawn(move || {
                super::decode_ring::elevate_producer_priority();
                let Ok((mut reader, _)) = DsdReader::open(&path) else {
                    ring.set_done();
                    return;
                };
                if start_ms > 0 {
                    let _ = reader.seek_ms(start_ms);
                }
                let mut packer = DopPacker::new(&info);
                let mut group = Vec::new();
                let mut frames = Vec::new();
                loop {
                    if shared.stop.load(Ordering::Relaxed) || ring.is_finished() {
                        break;
                    }
                    match reader.next_group(&mut group) {
                        Ok(true) => {
                            frames.clear();
                            if packer.pack(&group, &mut frames) == 0 {
                                continue;
                            }
                            if !ring.push(&frames) {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
                ring.set_done();
            })
            .ok();
        if let Ok(mut guard) = self.pump.lock() {
            retire_thread(guard.take());
            *guard = handle;
        }
        Ok(())
    }

    #[cfg(not(windows))]
    pub fn start_dop(
        &self,
        _path: &std::path::Path,
        _info: &DsdInfo,
        _start_ms: u64,
    ) -> Result<(), String> {
        Err("当前平台不支持 DoP".to_string())
    }

    pub fn is_dop(&self) -> bool {
        self.dop_slot
            .lock()
            .ok()
            .map_or(false, |slot| slot.is_some())
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared
            .volume
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        if let Ok(mut slot) = self.ring_slot.lock() {
            if let Some(ring) = slot.take() {
                ring.abort();
            }
        }
        if let Ok(mut slot) = self.dop_slot.lock() {
            if let Some(ring) = slot.take() {
                ring.abort();
            }
        }
        self.shared.finished.store(false, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.paused.store(false, Ordering::Relaxed);
        self.clear();
        if let Ok(mut guard) = self.pump.lock() {
            retire_thread(guard.take());
        }
        if let Ok(mut guard) = self.render.lock() {
            retire_thread(guard.take());
        }
        super::decode_ring::set_output_rate_override(None);
    }

    pub fn empty(&self) -> bool {
        self.shared.finished.load(Ordering::Relaxed)
    }
}

/// 启动预热槽：应用启动时若用户已选独占，提前打开 WASAPI 客户端（暂停态），
/// 首次播放直接接管，避免「点了播放还要等设备初始化」的数秒无声间隙。
struct Prewarmed {
    sink: Arc<ExclusiveSink>,
    rate: u32,
    at: Instant,
}

/// 预热有效期：超过该时长仍未被播放接管就丢弃（设备可能已被系统重新配置）。
const PREWARM_TTL: Duration = Duration::from_secs(30 * 60);

static PREWARMED: Mutex<Option<Prewarmed>> = Mutex::new(None);

/// 预热线程互斥：避免两次预热并发争抢同一个独占端点（后者必然失败）。
#[cfg(windows)]
static PREWARMING: AtomicBool = AtomicBool::new(false);

/// 采样率是否兼容复用：0 表示跟随设备原生采样率（与 `open(0)` 语义一致）。
fn prewarm_rate_matches(pre: u32, track: u32) -> bool {
    track == 0 || pre == 0 || pre == track
}

/// 后台预打开独占客户端（暂停、不出声）。非 Windows 为 no-op。
///
/// 预热失败只留日志，绝不影响启动与首次播放（首次播放仍会按原逻辑重试，
/// 失败再回退共享）。也不写入 `LAST_ERROR`，避免设置页把预热失败误报为播放失败。
pub fn prewarm_in_background(requested_rate: u32) {
    #[cfg(not(windows))]
    {
        let _ = requested_rate;
    }
    #[cfg(windows)]
    {
        // 已有可复用的预热（同率 / 任一侧跟随设备原生）：不重复打开。
        if let Ok(slot) = PREWARMED.lock() {
            if slot
                .as_ref()
                .is_some_and(|p| p.sink.is_alive() && prewarm_rate_matches(p.rate, requested_rate))
            {
                return;
            }
        }
        if PREWARMING.swap(true, Ordering::SeqCst) {
            return;
        }
        let rate = requested_rate;
        let spawned = std::thread::Builder::new()
            .name("exclusive-prewarm".into())
            .spawn(move || {
                let opened = ExclusiveSink::open_paused(rate);
                PREWARMING.store(false, Ordering::SeqCst);
                match opened {
                    Ok(sink) => {
                        let Ok(mut slot) = PREWARMED.lock() else {
                            return;
                        };
                        // 期间已有更新的存活预热：本次结果直接 drop（渲染线程自行收尾）。
                        if slot.as_ref().is_some_and(|p| p.sink.is_alive()) {
                            return;
                        }
                        *slot = Some(Prewarmed {
                            sink: Arc::new(sink),
                            rate,
                            at: Instant::now(),
                        });
                    }
                    Err(e) => eprintln!("[exclusive] 启动预热失败（首次播放时会重试）: {e}"),
                }
            });
        if spawned.is_err() {
            // 线程都没起来：复位互斥，否则本次运行内再也无法预热。
            PREWARMING.store(false, Ordering::SeqCst);
        }
    }
}

/// 取出可复用的预热客户端；已失效 / 过期 / 采样率不匹配时丢弃并返回 None。
pub fn take_prewarmed(track_rate: u32) -> Option<Arc<ExclusiveSink>> {
    let pre = PREWARMED.lock().ok().and_then(|mut slot| slot.take())?;
    if !pre.sink.is_alive() || pre.at.elapsed() > PREWARM_TTL {
        return None;
    }
    if prewarm_rate_matches(pre.rate, track_rate) {
        Some(pre.sink)
    } else {
        // 不匹配：丢弃（Drop → stop）并清掉全局采样率覆盖，由调用方按曲目重开。
        None
    }
}

/// 丢弃预热客户端并立即释放独占端点（切回共享 / 输出设备变化时调用）。
pub fn discard_prewarmed() {
    let _ = PREWARMED.lock().map(|mut slot| slot.take());
}

impl Drop for ExclusiveSink {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 把 i16 采样按整数 PCM 位深写入设备缓冲（16 / 24 / 32 bit 小端）。
///
/// 24/32 bit 采用左对齐（低位移入 0）：与 WASAPI 整数 PCM 的容器约定一致。
#[cfg(windows)]
#[inline]
unsafe fn write_pcm_sample(dst: *mut u8, sample: i16, bytes_per_sample: usize) {
    match bytes_per_sample {
        2 => std::ptr::write_unaligned(dst as *mut i16, sample),
        3 => {
            let v = ((sample as i32) << 8).to_le_bytes();
            std::ptr::copy_nonoverlapping(v.as_ptr(), dst, 3);
        }
        _ => {
            let v = ((sample as i32) << 16).to_le_bytes();
            std::ptr::copy_nonoverlapping(v.as_ptr(), dst, 4);
        }
    }
}

/// 把一个 24-bit DoP 字写入设备缓冲：3-byte 容器原样拷贝，32-bit 容器左对齐。
#[cfg(windows)]
#[inline]
unsafe fn write_dop_word(dst: *mut u8, src: &[u8], bytes_per_sample: usize) {
    match bytes_per_sample {
        3 => std::ptr::copy_nonoverlapping(src.as_ptr(), dst, 3),
        4 => {
            let word = [0u8, src[0], src[1], src[2]];
            std::ptr::copy_nonoverlapping(word.as_ptr(), dst, 4);
        }
        _ => {}
    }
}

/// 独占渲染线程：协商格式 → Start → 循环从环形取样本写入声卡。
#[cfg(windows)]
fn render_loop(
    requested_rate: u32,
    dop: bool,
    shared: Arc<Shared>,
    ring_slot: Arc<Mutex<Option<Arc<DecodedRing>>>>,
    dop_slot: Arc<Mutex<Option<Arc<DopRing>>>>,
    tx: mpsc::Sender<Result<(super::exclusive::SampleFormat, u32), String>>,
) {
    use super::exclusive::SampleFormat;
    use super::wasapi_exclusive::exclusive_init;

    // PCM 优先 16（最大兼容）；DoP 必须保留 24-bit 容器里的标记字节，只试 24/32。
    // 采样率为 0 时由 exclusive_init 跟随设备原生值。
    let bit_depths: &[u16] = if dop { &[24, 32] } else { &[16, 24, 32] };
    let mut opened = None;
    let mut last_err = String::new();
    for &bits in bit_depths {
        let fmt = SampleFormat {
            sample_rate: requested_rate,
            channels: 2,
            bits_per_sample: bits,
        };
        match exclusive_init(&fmt) {
            Ok(client) => {
                opened = Some(client);
                break;
            }
            Err(e) => last_err = e,
        }
    }
    let client = match opened {
        Some(c) => c,
        None => {
            let _ = tx.send(Err(if last_err.is_empty() {
                "独占初始化失败".to_string()
            } else {
                last_err
            }));
            return;
        }
    };

    let format = client.format();
    let buffer_frames = client.buffer_size_frames().max(1);
    if tx.send(Ok((format, buffer_frames))).is_err() {
        return;
    }

    let channels = format.channels.max(1) as usize;
    let bytes_per_sample = (format.bits_per_sample / 8).max(2) as usize;
    let rate = format.sample_rate.max(8_000);
    // 每次写「半个设备缓冲」。不要用小步长 + 定时睡眠：Windows 默认 sleep 粒度
    // 约 15.6ms，20ms 的小块会被拖成 ~31ms 的周期，导致独占缓冲持续欠载——听感就是
    // 白噪音 + 响度忽高忽低（驱动在欠载时重放旧缓冲）。
    // 写半缓冲时，即使本次被拖延 31ms，缓冲里也始终有 ≥100ms 的存量，不会欠载。
    let write_frames = (buffer_frames / 2).max(1);
    let mut started = false;
    let mut eof = false;
    let mut start_failures: u32 = 0;

    // 换环交叉淡化：约 30ms 等功率淡化，接缝处旧内容淡出、新内容淡入。
    // 旧环换源时只"退休"（停止生产、保留已解码数据），渲染线程正是靠它取到
    // 接缝前的最后一段音频；淡化结束后立即释放该环。
    let blend_frames = ((rate / 33) as usize).max(32);
    let mut last_ring: Option<Arc<DecodedRing>> = None;
    let mut blend_prev: Option<Arc<DecodedRing>> = None;
    let mut blend_left: usize = 0;

    // 预填半缓冲静音，避免 Start 后立刻欠载。
    if let Ok(ptr) = unsafe { client.render().GetBuffer(write_frames) } {
        if !ptr.is_null() {
            unsafe {
                std::ptr::write_bytes(ptr, 0, write_frames as usize * channels * bytes_per_sample);
                let _ = client.render().ReleaseBuffer(write_frames, 0);
            }
        }
    }

    while !shared.stop.load(Ordering::Relaxed) {
        if shared.paused.load(Ordering::Relaxed) {
            if started {
                let _ = unsafe { client.client().Stop() };
                started = false;
            }
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        if !started {
            if unsafe { client.client().Start() }.is_err() {
                start_failures += 1;
                if start_failures == 1 {
                    record_error("IAudioClient::Start 失败，设备可能被其它独占程序占用".into());
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            start_failures = 0;
            started = true;
        }

        // 背压自适应：有半个缓冲的空间就写满半个；没有则短暂退避再试。
        // GetBuffer 因"空间不足"返回错误是正常的（不是故障），绝不能据此退出线程。
        let ptr = match unsafe { client.render().GetBuffer(write_frames) } {
            Ok(p) if !p.is_null() => p,
            Ok(_) => {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            Err(e) => {
                if e.code() == windows::Win32::Media::Audio::AUDCLNT_E_DEVICE_INVALIDATED {
                    record_error("音频设备已失效（被拔出或切换），独占输出停止".into());
                    break;
                }
                // 其余（主要是 AUDCLNT_E_BUFFER_TOO_LARGE）代表缓冲还满，稍后再试
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
        };

        // DoP 优先：DopRing 存在时直接写 24-bit 容器，绝不经过重采样 / 淡化 / 音量。
        let dop = dop_slot.try_lock().ok().and_then(|g| g.clone());
        if let Some(dop_ring) = dop {
            let mut scratch = vec![0u8; write_frames as usize * DOP_FRAME_BYTES];
            let got = dop_ring.try_pop_bytes(&mut scratch);
            let complete = got / DOP_FRAME_BYTES;
            for frame in 0..write_frames as usize {
                let word = if frame < complete {
                    Some(&scratch[frame * DOP_FRAME_BYTES..(frame + 1) * DOP_FRAME_BYTES])
                } else {
                    None
                };
                for ch in 0..channels.min(2) {
                    let offset = (frame * channels + ch) * bytes_per_sample;
                    if let Some(word) = word {
                        unsafe {
                            write_dop_word(
                                ptr.add(offset),
                                &word[ch * 3..ch * 3 + 3],
                                bytes_per_sample,
                            );
                        }
                    } else {
                        unsafe { std::ptr::write_bytes(ptr.add(offset), 0, bytes_per_sample) };
                    }
                }
            }
            if let Err(e) = unsafe { client.render().ReleaseBuffer(write_frames, 0) } {
                record_error(format!("ReleaseBuffer 失败: {:#010X}", e.code().0));
                continue;
            }
            FRAMES_WRITTEN.fetch_add(write_frames as u64, Ordering::Relaxed);
            if got == 0 && dop_ring.is_finished() {
                shared.finished.store(true, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(10));
            }
            continue;
        }

        let ring = ring_slot.lock().ok().and_then(|g| g.clone());
        // 环形身份变化 = 发生了一次换源（拖动进度 / 切歌）：开始一轮短交叉淡化。
        if let Some(cur) = ring.as_ref() {
            let changed = last_ring
                .as_ref()
                .map_or(false, |prev| !Arc::ptr_eq(prev, cur));
            if changed {
                blend_prev = last_ring.clone();
                blend_left = blend_frames;
            }
            last_ring = Some(cur.clone());
        }

        for frame in 0..write_frames as usize {
            let t = if blend_left > 0 {
                1.0 - blend_left as f32 / blend_frames as f32
            } else {
                1.0
            };
            let (fade_in, fade_out) = (t * std::f32::consts::FRAC_PI_2).sin_cos();
            for ch in 0..channels {
                let mut sample = match ring.as_ref() {
                    None => 0i16,
                    Some(r) => match r.pop_realtime() {
                        Some(v) => v,
                        None => {
                            eof = true;
                            0
                        }
                    },
                };
                if blend_left > 0 && ch < 2 {
                    let prev = match blend_prev.as_ref() {
                        Some(p) => p.pop_realtime().unwrap_or(0),
                        None => 0,
                    };
                    sample = ((sample as f32) * fade_in + (prev as f32) * fade_out)
                        .clamp(-32768.0, 32767.0) as i16;
                }
                let offset = (frame * channels + ch) * bytes_per_sample;
                unsafe {
                    write_pcm_sample(ptr.add(offset), sample, bytes_per_sample);
                }
            }
            if blend_left > 0 {
                blend_left -= 1;
                if blend_left == 0 {
                    blend_prev = None;
                }
            }
        }
        if let Err(e) = unsafe { client.render().ReleaseBuffer(write_frames, 0) } {
            record_error(format!("ReleaseBuffer 失败: {:#010X}", e.code().0));
            continue;
        }
        FRAMES_WRITTEN.fetch_add(write_frames as u64, Ordering::Relaxed);

        if eof {
            // 只有「当前环形仍是槽里那一个」才算真正播完。拖动进度 / 切歌换源时旧环被
            // "退休"，其 pop 也返回 None；此时槽里已是新环，应清掉 eof 继续消费。
            let slot_now = ring_slot.lock().ok().and_then(|g| g.clone());
            let still_same = match (&ring, &slot_now) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if still_same {
                shared.finished.store(true, Ordering::Relaxed);
                // 不退出渲染线程、也不关闭设备：独占客户端保持打开，下一曲（自动连播）
                // 只要换环就能立刻继续出声，不必重开 WASAPI（否则每次切歌都有
                // 数百毫秒空档）。停止播放时由 `stop()` 置位并收尾。
                // 短暂退避即可（真正的节流来自 GetBuffer 的缓冲占用），
                // 退避过长会拖慢"下一曲换环"的接管时机。
                std::thread::sleep(Duration::from_millis(10));
            }
            eof = false;
        }
    }

    if started {
        let _ = unsafe { client.client().Stop() };
    }
}

#[cfg(test)]
mod tests {
    use super::prewarm_rate_matches;

    #[test]
    fn prewarm_matches_native_rate_wildcard() {
        // 0 = 跟随设备原生采样率：任一侧为 0 都可复用，由设备协商实际格式。
        assert!(prewarm_rate_matches(0, 44_100));
        assert!(prewarm_rate_matches(48_000, 0));
        assert!(prewarm_rate_matches(0, 0));
    }

    #[test]
    fn prewarm_matches_same_rate() {
        assert!(prewarm_rate_matches(44_100, 44_100));
        assert!(prewarm_rate_matches(192_000, 192_000));
    }

    #[test]
    fn prewarm_rejects_different_rate() {
        // 采样率不一致必须丢弃预热，重开独占——不允许静默重采样冒充 bit-perfect。
        assert!(!prewarm_rate_matches(44_100, 48_000));
        assert!(!prewarm_rate_matches(48_000, 96_000));
    }
}
