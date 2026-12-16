//! 进程内 ffmpeg 音频解码（libavformat / libavcodec / libavutil / libswresample）。
//!
//! 定位：作为 `builtin`（symphonia）内置解码的**增强替代**——覆盖 symphonia 不支持的
//! 格式（APE / WavPack / TTA / TAK / DSD-DSF/DFF / MQA 等），并复用桌面端已长期验证的
//! ffmpeg 解码语义（桌面原本用 ffmpeg 子进程管道，本模块改为进程内调用 libav*，输出完全一致的
//! PCM）。ffmpeg 对字节序 / 位深对齐 / 各类容器的处理经过充分验证，可作为白噪问题的终极兜底。
//!
//! **仅 `feature = "ffmpeg-decode"` 时编译**（默认关闭，保留轻量 symphonia 路径）。
//! 桌面（Windows/Linux/macOS）与 Android 均可用：桌面端配合自编译 ffmpeg 库做播放测试时，
//! 引擎路由改走本模块（进程内 libav*），从而**屏蔽外部 ffmpeg/ffprobe CLI 调用**。
//! 构建需预先提供对应平台的 ffmpeg 库并设置 `FFMPEG_DIR` 指向
//! （Android 见 `scripts/build-ffmpeg-android.ps1`；桌面即 `thirdparty/ffmpeg-8.0.3-build`）。
//!
//! 编译前提（按 `ffmpeg-the-third` 文档对齐 API 细节）：
//!   - 对应平台已放置 libav*.{dll,lib,so,a} 与头文件；
//!   - `FFMPEG_DIR=<预编译根>` 正确设置（桌面已固化进 src-tauri/.cargo/config.toml）。

#![cfg(feature = "ffmpeg-decode")]

use std::collections::VecDeque;
use std::path::Path;

use rodio::Source;

use ffmpeg_the_third as ffmpeg;
use ffmpeg_the_third::{ChannelLayout, ChannelLayoutMask};
use ffmpeg_the_third::codec::Context as CodecContext;
use ffmpeg_the_third::codec::Id as CodecId;
use ffmpeg_the_third::codec::decoder::audio::Audio as AudioDecoder;
use ffmpeg_the_third::format::Sample as AvSample;
use ffmpeg_the_third::format::input_with_dictionary;
use ffmpeg_the_third::Dictionary;
use ffmpeg_the_third::frame::Audio as AudioFrame;
use ffmpeg_the_third::media::Type as MediaType;
use ffmpeg_the_third::software::resampling::Context as Resampler;

use crate::error::{AppError, AppResult};
use crate::player::builtin::{DECODE_FAILED, DECODE_UNSUPPORTED};
use crate::player::engine::DSD_LOWPASS_HZ;

pub const FFMPEG_DECODE_FAILED: &str = DECODE_FAILED;
pub const FFMPEG_DECODE_UNSUPPORTED: &str = DECODE_UNSUPPORTED;

/// 需要归一化到 44.1kHz 的场景共用输出采样率：
/// - DSD：FFmpeg 的 `dsd_*` 解码器输出 DSD 位率 / 8（DSD64 = 352800Hz），
///   其内部多级抽取会把超声噪声混叠进可闻段；若原样交给 rodio，设备侧
///   352800 → 48k/44.1k 的线性下采样又会再混叠一次，表现为盖住音乐的微弱白噪。
///   降到 44.1kHz 后由 libswresample 的多相抗混叠滤波器完成抽取，再叠加一级低通。
/// - 非标准采样率（如 32kHz MP3）：rodio 的 Sink 会在音频回调线程做实时重采样，
///   弱 CPU（车机）上容易欠载产生断续/噪音；改在解码线程用 libswresample
///   一次性重采样到 44.1kHz，避免占用实时音频线程。
const SW_OUTPUT_RATE: u32 = 44_100;

/// DSD 输出侧的二阶 Butterworth 低通（RBJ biquad，Q = 1/√2），左右声道独立状态。
/// 截止频率取 `DSD_LOWPASS_HZ`，与旧 CLI 路径 `-af aresample=44100,lowpass=f=10000`
/// 的处理一致。
struct DsdLowpass {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    /// 每个声道两个延迟单元
    z: [[f64; 2]; 2],
    /// 交织样本相位：0 = L，1 = R
    phase: usize,
}

impl DsdLowpass {
    fn new(sample_rate: u32, cutoff_hz: u32) -> Self {
        let fs = sample_rate as f64;
        let f0 = (cutoff_hz as f64).min(fs * 0.45);
        let w0 = 2.0 * std::f64::consts::PI * f0 / fs;
        let cos_w = w0.cos();
        // Q = 1/√2 → 最平坦的 Butterworth 响应
        let alpha = w0.sin() / (2.0 * 0.707_106_781_186_547_6);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cos_w) / 2.0) / a0,
            b1: (1.0 - cos_w) / a0,
            b2: ((1.0 - cos_w) / 2.0) / a0,
            a1: (-2.0 * cos_w) / a0,
            a2: (1.0 - alpha) / a0,
            z: [[0.0; 2]; 2],
            phase: 0,
        }
    }

    #[inline]
    fn process(&mut self, sample: i16) -> i16 {
        let ch = self.phase;
        self.phase ^= 1;
        let x = f64::from(sample) / 32768.0;
        let z = &mut self.z[ch];
        let y = self.b0 * x + z[0];
        z[0] = self.b1 * x - self.a1 * y + z[1];
        z[1] = self.b2 * x - self.a2 * y;
        (y * 32768.0).round().clamp(-32768.0, 32767.0) as i16
    }
}

/// release 构建无控制台，前端只看到稳定错误码；把具体原因写进应用可访问的
/// decode.log（Android 为应用私有 cacheDir，桌面为系统临时目录）。
fn log_decode(msg: &str) {
    crate::paths::append_log(&format!("[ffmpeg-decode] {msg}"));
}

fn decode_error(reason: impl std::fmt::Display) -> AppError {
    log_decode(&reason.to_string());
    AppError::Player(DECODE_FAILED.into())
}

/// 从重采样输出帧里取出**有效**的 s16 交织字节流。
///
/// `AudioFrame::data(0)` 的长度是 `linesize[0]`（分配的缓冲容量），并不是有效样本数。
/// 同率格式转换时两者恰好相等，但降采样（DSD 352800 → 44100）时 swr 会按输入样本数
/// 分配输出缓冲，`nb_samples` 只有它的 1/8；若把整个 buffer 读进播放队列，多出来的
/// 尾部是未初始化内存，经过低通后就是明显的宽带白噪。必须按 `samples()` 截断。
fn valid_i16_bytes(frame: &AudioFrame) -> &[u8] {
    if frame.planes() == 0 {
        return &[];
    }
    let bytes = frame.data(0);
    // 输出格式固定为 packed s16 / STEREO：每帧 2 声道 × 2 字节。
    let valid = frame.samples().saturating_mul(4).min(bytes.len());
    &bytes[..valid]
}

pub struct FfmpegSource {
    input: ffmpeg::format::context::Input,
    decoder: AudioDecoder,
    /// 首帧解码后才建立：用真实帧的 format/ch_layout/rate 构造，避免解码器参数未初始化。
    resampler: Option<Resampler>,
    /// 建立 resampler 时用的输入布局；每帧需回填，否则 swr_convert_frame 布局不匹配。
    in_mask: Option<ChannelLayoutMask>,
    stream_index: usize,
    sample_rate: u32,
    buffer: VecDeque<i16>,
    drained: bool,
    /// 剩余样本数（交织 i16）；CUE 分轨限长用，None 表示不限（播到文件末尾）。
    remaining: Option<u64>,
    /// 仅 DSD 源启用：输出侧低通，压掉 DSD 噪声整形混叠进可闻段的部分。
    lowpass: Option<DsdLowpass>,
}

// SAFETY: `FfmpegSource` 在 `open()` 的调用线程创建后，会被**唯一**地移动到
// `RingBridgeSource` 的生产者线程独占使用；此后只有该线程访问内部 ffmpeg 上下文
// （`Input` / `AudioDecoder` / `Resampler`，都是单线程语义、不可共享），消费者仅经
// `DecodedRing` 读取，绝不会跨线程并发触碰这些裸指针。因此将其标记为 `Send` 是安全的。
unsafe impl Send for FfmpegSource {}

impl FfmpegSource {
    /// 打开文件 → 探测 → 选解码器 → 配置重采样器（统一输出 s16 交织立体声）。
    /// `start_ms` 为可选起播偏移（CUE 分轨 / seek 重建时用于容器级定位），
    /// `duration_ms` 为可选剩余时长限制（CUE 分轨必须限长，否则会越界播到下一轨）。
    pub fn open(path: &Path, start_ms: u64, duration_ms: Option<u64>) -> AppResult<Self> {
        ffmpeg::init().map_err(|e| decode_error(format!("init: {e}")))?;
        // 增大 AVIO 缓冲区（默认仅 32KB），改善从慢速外部存储（U 盘 / SD 卡）顺序
        // 读取时的播放流畅度，避免低性能车机出现卡顿。
        // 同时加超时保护：损坏 APE/MP3 文件在 FFmpeg 容器解析器里可能死循环，
        // stimeout 设 30s（微秒）防止无限等待；max_analyze_duration 限制探测时长。
        let mut opts = Dictionary::new();
        opts.set("buffer_size", "262144");
        opts.set("stimeout", "30000000");
        opts.set("timeout", "30000000");
        opts.set("max_analyze_duration", "5000000");
        let mut input = input_with_dictionary(path, opts)
            .map_err(|e| decode_error(format!("open {}: {e}", path.display())))?;

        // 容器级定位：ffmpeg 的 seek 以 AV_TIME_BASE（微秒）为单位，值为 i64。
        if start_ms > 0 {
            let ts = (start_ms as i64) * 1000;
            input
                .seek(ts, ..)
                .map_err(|e| decode_error(format!("seek to {start_ms}ms: {e}")))?;
        }

        // 用块作用域结束 stream 对 input 的借用，随后才能把 input 移入 Self。
        // 重采样器**不在这里创建**：decoder.format() / ch_layout() 在 open 之后可能仍是
        // None / UNSPEC（PCM、DSD、多声道 WAV 常见），而 ffmpeg-the-third 的
        // Context::get2 会对输入布局 `mask().unwrap()` → panic；且格式错误会静默产出 0 样本。
        // 改为在收到第一帧后用帧的真实参数建立（见 ensure_resampler）。
        let (stream_index, decoder, out_rate, is_dsd) = {
            let stream = input
                .streams()
                .best(MediaType::Audio)
                .ok_or_else(|| decode_error("no audio stream"))?;
            let index = stream.index();
            let par_rate = stream.parameters().sample_rate();
            // FFmpeg 8 的 codecpar 不再直接暴露 Codec：先由参数构造 AVCodecContext，
            // 再按 codec id 查找解码器并打开为音频解码器。
            let context = CodecContext::from_parameters(stream.parameters())
                .map_err(|e| decode_error(format!("from_parameters: {e}")))?;
            // DSD 判定用 codec id（DSF / DFF / SACD 导出的临时 DSF 落在四个 dsd_* 变体；
            // DST 压缩的 DFF 落在 AV_CODEC_ID_DST），不用采样率猜测，避免误伤高解析 PCM。
            // DST 解码器同样输出 DSD 位率 / 8（352800Hz），必须和 dsd_* 一样降到 44.1k
            // 并叠加低通，否则会把 352800Hz 的抽取噪声直接交给 rodio。
            let is_dsd = matches!(
                context.id(),
                CodecId::DSD_LSBF
                    | CodecId::DSD_MSBF
                    | CodecId::DSD_LSBF_PLANAR
                    | CodecId::DSD_MSBF_PLANAR
                    | CodecId::DST
            );
            let decoder = context
                .decoder()
                .audio()
                .map_err(|e| decode_error(format!("open decoder: {e}")))?;
            // 少数解码器打开后 rate 仍为 0，优先用容器 codecpar 的值；把 0 交给 rodio
            // 会在内部按采样率换算时除零 panic，必须提前拦截。
            let rate = if decoder.rate() > 0 {
                decoder.rate()
            } else {
                par_rate
            };
            if rate == 0 {
                return Err(decode_error(format!(
                    "sample_rate is 0: {}",
                    path.display()
                )));
            }
            // DSD 与非标准采样率统一降到 44.1k：让 libswresample 在解码线程完成
            // 抗混叠重采样，避免 rodio 在音频回调线程做实时重采样（车机弱 CPU 欠载）。
            // 44.1k / 48k 保持原样，避免无谓重采样。
            let out_rate = if is_dsd || (rate != 44_100 && rate != 48_000) {
                SW_OUTPUT_RATE
            } else {
                rate
            };
            (index, decoder, out_rate, is_dsd)
        };

        // CUE 分轨时长限长：交织 s16 样本数 = 毫秒 × 采样率 / 1000 × 2 声道
        let remaining = duration_ms.map(|ms| {
            let frames = (ms as u128 * out_rate as u128) / 1000;
            (frames * 2) as u64
        });

        Ok(Self {
            input,
            decoder,
            resampler: None,
            in_mask: None,
            stream_index,
            sample_rate: out_rate,
            buffer: VecDeque::with_capacity(8192),
            drained: false,
            remaining,
            lowpass: is_dsd.then(|| DsdLowpass::new(out_rate, DSD_LOWPASS_HZ)),
        })
    }

    /// 用 ffmpeg 探测总时长（毫秒）。symphonia 探不到的 APE / DTS / DSD 等容器，
    /// 交给 libavformat 通常能直接取到，用于修正「duration_ms 为 0 → 进度条不动」。
    pub fn probe_duration(path: &Path) -> Option<u64> {
        ffmpeg::init().ok()?;
        let mut opts = Dictionary::new();
        opts.set("buffer_size", "262144");
        // 与 FfmpegSource::open 一致的网络/AVIO 超时：探测发生在持有 player 锁的
        // 进度时钟线程上，若对不可达 NAS 的 open 无界等待，整台播放器连同界面卡死。
        // 这些选项对本地文件是空操作，仅在走网络协议时生效。
        opts.set("stimeout", "30000000");
        opts.set("timeout", "30000000");
        opts.set("max_analyze_duration", "5000000");
        let input = input_with_dictionary(path, opts).ok()?;
        let micros = input.duration(); // AV_TIME_BASE 单位（微秒）
        if micros > 0 {
            Some((micros / 1000) as u64)
        } else {
            None
        }
    }

    /// 从输入流拉包 → 送解码器 → 收帧 → 重采样 → 入缓冲；返回 false 表示流结束或不可恢复错误。
    fn refill(&mut self) -> bool {
        // 迭代上限：损坏 APE 文件在 FFmpeg 容器解析器里可能死循环，
        // 限制 50 万次迭代（约 5-10 秒 CPU 时间）防止无限阻塞整个播放引擎。
        const MAX_PACKET_ITERATIONS: u32 = 500_000;
        let mut iter = 0u32;
        loop {
            iter += 1;
            if iter > MAX_PACKET_ITERATIONS {
                log_decode(&format!("refill exceeded {MAX_PACKET_ITERATIONS} iterations, aborting"));
                return false;
            }
            match self.input.packets().next() {
                // ffmpeg-the-third 4.x 的 PacketIter 返回 Option<Result<..>>；
                // 单个坏包或读错误都不致命，跳过继续。
                Some(Ok((stream, packet))) if stream.index() == self.stream_index => {
                    if self.decoder.send_packet(&packet).is_err() {
                        continue;
                    }
                    if !self.drain_decoder() {
                        return false;
                    }
                    if !self.buffer.is_empty() {
                        return true;
                    }
                }
                Some(_) => continue,
                None => {
                    // 文件读尽：冲刷解码器与重采样器，导出剩余 PCM。
                    // swresample 的 flush 在耗尽后仍可能返回 Ok 但产出 0 样本；若只按
                    // `is_ok()` 循环会无限打转、卡死 rodio 音频线程。显式检查产出并限次。
                    let _ = self.decoder.send_eof();
                    self.drain_decoder();
                    let mut tail: Vec<i16> = Vec::new();
                    if self.resampler.is_some() {
                        for _ in 0..8 {
                            let mut out = AudioFrame::empty();
                            let ok = self
                                .resampler
                                .as_mut()
                                .map(|r| r.flush(&mut out).is_ok())
                                .unwrap_or(false);
                            if !ok {
                                break;
                            }
                            let valid = valid_i16_bytes(&out);
                            if valid.is_empty() {
                                break;
                            }
                            for chunk in valid.chunks_exact(2) {
                                tail.push(i16::from_ne_bytes([chunk[0], chunk[1]]));
                            }
                        }
                    }
                    self.buffer.extend(tail);
                    self.drained = true;
                    return !self.buffer.is_empty();
                }
            }
        }
    }

    /// 从解码器收取全部已解码帧并送重采样；单帧解码错误跳过剩余（不致命）。
    fn drain_decoder(&mut self) -> bool {
        // 同样加迭代上限：损坏解码器输出可能无限产帧
        const MAX_FRAME_ITERATIONS: u32 = 10_000;
        let mut iter = 0u32;
        loop {
            iter += 1;
            if iter > MAX_FRAME_ITERATIONS {
                log_decode(&format!("drain_decoder exceeded {MAX_FRAME_ITERATIONS} iterations, aborting"));
                break;
            }
            let mut frame = AudioFrame::empty();
            match self.decoder.receive_frame(&mut frame) {
                Ok(()) => {
                    if !self.ensure_resampler(&frame) {
                        continue;
                    }
                    // PCM/DSD 解码帧常为 UNSPEC 布局；swr_convert_frame 会校验输入帧布局
                    // 与 swr 配置一致，不一致直接报错（静音）。回填建立 resampler 时的布局。
                    if let Some(mask) = self.in_mask {
                        if let Some(layout) = ChannelLayout::from_mask(mask) {
                            frame.set_ch_layout(layout);
                        }
                    }
                    let mut out = AudioFrame::empty();
                    let ok = self
                        .resampler
                        .as_mut()
                        .map(|r| r.run(&frame, &mut out).is_ok())
                        .unwrap_or(false);
                    if ok {
                        self.push_frame(&out);
                    }
                }
                // FFmpeg 8 绑定中 EAGAIN 归为 Error::Other；Eof / 其它错误都停止收帧。
                Err(_) => break,
            }
        }
        true
    }

    /// 首帧到达后按帧的**真实**参数建立重采样器（统一输出 s16 交织立体声）。
    /// 输入布局必须带 mask，否则 ffmpeg-the-third 的 `resampler2` 内部 `mask().unwrap()`
    /// 会 panic；UNSPEC/CUSTOM 布局按声道数回落到标准布局。
    fn ensure_resampler(&mut self, frame: &AudioFrame) -> bool {
        if self.resampler.is_some() {
            return true;
        }
        let format = frame.format();
        if matches!(format, AvSample::None) {
            log_decode("first decoded frame has no sample format");
            return false;
        }
        let channels = frame.ch_layout().channels().max(1);
        let mask = frame
            .ch_layout()
            .mask()
            .or_else(|| ChannelLayout::default_for_channels(channels).mask())
            .unwrap_or_else(|| {
                ChannelLayoutMask::from_bits_truncate((1u64 << channels.min(60)) - 1)
            });
        let Some(in_layout) = ChannelLayout::from_mask(mask) else {
            log_decode("cannot build input channel layout from frame");
            return false;
        };
        let in_rate = if frame.rate() > 0 {
            frame.rate()
        } else {
            self.sample_rate
        };
        match ffmpeg::software::resampler2(
            (format, in_layout, in_rate),
            (
                AvSample::I16(ffmpeg::format::sample::Type::Packed),
                ChannelLayout::STEREO,
                self.sample_rate,
            ),
        ) {
            Ok(r) => {
                self.resampler = Some(r);
                self.in_mask = Some(mask);
                true
            }
            Err(e) => {
                log_decode(&format!("resampler: {e}"));
                false
            }
        }
    }

    /// 把重采样后的 s16 交织立体声帧压入缓冲（只取 nb_samples 对应的有效数据）。
    fn push_frame(&mut self, frame: &AudioFrame) {
        for chunk in valid_i16_bytes(frame).chunks_exact(2) {
            self.buffer
                .push_back(i16::from_ne_bytes([chunk[0], chunk[1]]));
        }
    }
}

impl Iterator for FfmpegSource {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        loop {
            if let Some(rem) = self.remaining {
                if rem == 0 {
                    return None;
                }
            }
            if let Some(s) = self.buffer.pop_front() {
                if let Some(rem) = self.remaining.as_mut() {
                    *rem -= 1;
                }
                let out = match self.lowpass.as_mut() {
                    Some(lp) => lp.process(s),
                    None => s,
                };
                return Some(out);
            }
            if self.drained {
                return None;
            }
            if !self.refill() {
                self.drained = true;
            }
        }
    }
}

impl Source for FfmpegSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        2
    }
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}
