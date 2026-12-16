//! 播放引擎：rodio 实现 + 线程通道封装
//!
//! rodio 的 OutputStream/Sink 在 Windows 上非 Send（COM STA 绑定），
//! 因此引擎运行在专用线程，PlayerHandle 通过 mpsc 通道发送命令。

use std::f64::consts::PI;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rodio::cpal::traits::{DeviceTrait, HostTrait};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::error::{AppError, AppResult};
// SACD 分轨缓存 / 解包：桌面播放链与 Android 纯 Rust 解包共用。
use crate::library::sacd::{
    cached_dff_path, cached_dsf_path, ensure_sacd_cache_fresh, SacdDisc,
};
use crate::player::analyser::{AnalyserProcessor, AnalyserSource};
use crate::player::auto_eq::{AdaptiveEq, AutoEqConfig};
use crate::player::exclusive_sink::{ExclusiveSink, OutputSink};
use crate::player::fade_gain::{
    FadeGain, GainSource, LoudnessGain, LoudnessGainSource,
};
use crate::player::limiter::{LimiterConfig, LimiterProcessor};
use crate::player::output_mode::{DsdMode, OutputMode};
use crate::player::output_status::{self as output_status_mod, OutputStatus};

/// symphonia 原生可解码的扩展名；其余格式走 ffmpeg 子进程解码为 PCM。
///
/// 平台差异（Linux，rodio 0.19 原生解码器实际构成）：
///  - mp3  → symphonia-bundle-mp3；
///  - flac → claxon；wav → hound；ogg/oga(vorbis) → lewton；
///  - **aac / m4a / opus 在 rodio 0.19 中没有对应解码器**（symphonia 仅启用
///    mp3 bundle；lewton 仅支持 Vorbis）。这三个扩展名留在原生表会直达
///    `rodio::Decoder::new` 并解码失败（"不支持的音频格式或文件损坏"），
///    连累封装于 .m4a 的 Apple Lossless（ALAC）无损曲目也无法播放。
///
/// 因此 Linux 将 aac/m4a/opus 分流到 ffmpeg 管道：ffmpeg 可用时秒级出声、
/// 可 seek、支持预加载（与 ape/dsd 等冷门格式同一链路）；不可用时不进原生
/// 引擎（避免必败探测），由 `track_needs_compat` 交前端 WASM 兜底。
///
/// Windows 侧保持原表不变——其 aac/m4a/opus 走既有链路（原生失败后由前端
/// 兼容层兜底），行为零变化。
#[cfg(target_os = "linux")]
const NATIVE_EXT: &[&str] = &["mp3", "flac", "wav", "ogg", "oga"];

#[cfg(not(target_os = "linux"))]
const NATIVE_EXT: &[&str] = &["mp3", "flac", "wav", "ogg", "oga", "opus", "aac", "m4a"];

/// 实验室·音频可视化开关（与主程序完全隔离的原子标志）。
///
/// 关闭时播放链中 `AnalyserSource` 仅做直通（一次原子读），零成本；开启时由
/// `lab_set_feature` 原子翻转，即时生效，无需重建播放链、无爆音。
pub static AUDIO_VISUALIZER: AtomicBool = AtomicBool::new(false);

/// 应用退到后台 / 息屏时挂起频谱分析（前端 visibilitychange 驱动，不写配置）。
pub static VIZ_SUSPENDED: AtomicBool = AtomicBool::new(false);

/// 首次起播（含断点续播 / seek 重建源）的最大淡入时长。
///
/// 纯淡入不能沿用交叉淡化时长（用户可配置 3~5s）：那会让「点播放后」听起来像
/// 等了好几秒才出声。曲间交叉淡化仍按用户配置执行，互不影响。
const FIRST_PLAY_FADE_IN_MS: u64 = 250;

/// 响度归一化增益区间（dB）：-18dB（极响曲目压到与安静曲目接近）~ +12dB
/// （极安静曲目提升到可听）。区间之外既不安全也无实际收益；削波由
/// `LoudnessGainSource` 的逐样本峰值限幅兜底，故不再按峰值压缩增益。
const MIN_LOUDNESS_GAIN_DB: f32 = -18.0;
const MAX_LOUDNESS_GAIN_DB: f32 = 12.0;

/// 限制器统计（f32 位模式 / 削波标志），由 EQ 节点写入、引擎线程读取后推前端。
/// Relaxed 序足够：每个值独立，无跨值顺序依赖。
pub static LIMITER_REDUCTION_BITS: AtomicU32 = AtomicU32::new(0);
pub static LIMITER_CLIPPING: AtomicBool = AtomicBool::new(false);

/// 最近一次解码链的真实参数（供诊断报告 / 信号链面板读取）。
/// 全部 Relaxed：每个字段独立更新，消费方只做展示，不据此做音频决策。
pub static LAST_DECODED_RATE: AtomicU32 = AtomicU32::new(0);
pub static LAST_DECODED_CHANNELS: AtomicU16 = AtomicU16::new(0);
pub static LAST_DECODED_RESAMPLED: AtomicBool = AtomicBool::new(false);

/// 当前曲目是否已在引擎侧排空（sink.empty）的原子快照。
///
/// 关键：进度时钟 tick 持 player 锁调用 `is_current_ended()`。旧实现走
/// `EngineCommand::IsEnded` 消息往返，引擎单线程一旦被某条重型命令（解码源
/// 初始化 / seek 重建）占住，这条回执就排队，200ms 超时返回 false；更糟的是
/// 所有引擎命令都在同一队列，UI 命令也会跟着超时。改为由引擎线程在每轮循环
/// 末尾把 `current_ended()` 结果写入本原子量，tick 侧只读原子量、零回执等待，
/// 从根上切断「引擎忙 → tick 持锁等回执 → UI 全卡」的因果链。
///
/// Relaxed 足够：这是单值快照，读方只做曲末判定的一个输入，另有墙钟硬上限兜底。
pub static ENGINE_CURRENT_ENDED: AtomicBool = AtomicBool::new(false);

/// Android：引擎线程检测到的「音频回调停摆」原子快照。
///
/// Oboe/AAudio 输出流遇 error/disconnect 后会被关闭，cpal/rodio 不会重建（错误只
/// 进了 release 不可见的 stderr）；此时所有 Sink 都挂在无人拉取的混音器上，表现为
/// 「进度照走但彻底无声，手动点歌也没声音」。引擎线程用音频回调刷新过的
/// `performance::audio_call_age_ms()` 判断回调是否停摆并写这个原子量，进度时钟
/// 读到后重建输出流（reopen_stream）恢复出声。
pub static ENGINE_STREAM_STALLED: AtomicBool = AtomicBool::new(false);

/// 记录本次播放链的解码参数；在任何 Source 被移入 Sink 前调用。
pub fn note_decoded_source<S: rodio::Source<Item = i16>>(source: &S, resampled: bool) {
    LAST_DECODED_RATE.store(source.sample_rate(), Ordering::Relaxed);
    LAST_DECODED_CHANNELS.store(source.channels(), Ordering::Relaxed);
    LAST_DECODED_RESAMPLED.store(resampled, Ordering::Relaxed);
}

/// 启动期由 `run` 注入的全局 `AppHandle`，供播放链各 Source 发射实验室事件
/// （如 `audio-analyser`）。以 `OnceLock` 持有，避免改动 `spawn_engine` 签名。
pub static ENGINE_APP: OnceLock<AppHandle> = OnceLock::new();

/// ffmpeg 可解码的补充格式（ape/dsd/dts/wma/wv/tta/tak/aiff 等）。
/// Linux 追加 aac/m4a/opus：rodio 无对应原生解码器，改由 ffmpeg 管道解码
/// （含 Apple Lossless 封装于 .m4a 的无损曲目）；ffmpeg 可用时这些格式
/// 计入 `player_capabilities` 的 supportedFormats。
#[cfg(target_os = "linux")]
const FFMPEG_EXT: &[&str] = &[
    "wma", "aif", "aiff", "aifc", "au", "snd", "ape", "wv", "tta", "tak", "dsf", "dff", "dts",
    "aac", "m4a", "opus", "iso-dsd",
];

#[cfg(not(target_os = "linux"))]
const FFMPEG_EXT: &[&str] = &[
    "wma", "aif", "aiff", "aifc", "au", "snd", "ape", "wv", "tta", "tak", "dsf", "dff", "dts",
    "iso-dsd",
];

/// DSD（SACD / .dsf / .dff）解码时追加的低通截止频率（Hz）。
///
/// 背景：部分 SACD 母带的 DSD 噪声底偏高（4-24kHz 有台阶式能量，实测比干净重制 DSF
/// 高数倍，且与音量无关 = 固定噪声底），ffmpeg 的 `dsd_lsbf` 多级抽取又会把 >20kHz 的
/// 超声噪声混叠回可闻段，二者叠加表现为盖住音乐的"嘶声/噪音"。在抽取前加一级 lowpass
/// 抑制。取值在"抑制嘶声"与"保留高频细节"间权衡：
///   10k 更干净（默认， SACD 噪声底主要在 4-10k 以上）
///   16k 更亮/细节更多但噪声更明显
///   8k  极干净但偏闷（损失更多高频空气感）
/// 不同 SACD 噪声强度不同，可依听感调整本常量。
/// 进程内 `FfmpegSource` 的 DSD 路径同样使用此值（见 ffmpeg_decoder.rs）。
pub(crate) const DSD_LOWPASS_HZ: u32 = 10000;

/// DTS 位流同步字表（与 ffmpeg dca_parser 一致，按大端 32-bit 读入后比较）
const DTS_SYNC_WORDS: &[u32] = &[
    0x7FFE8001, // 16-bit big-endian（DTS-CD / 常规裸流最常见）
    0xFF1F00E8, // 14-bit big-endian
    0xE8001FFF, // 14-bit little-endian
    0x0180FE7F, // 16-bit little-endian
    0x64582025, // DTS-HD（XLL / 扩展子流 "dX %"）
];

/// 解析 RIFF 头，返回 data chunk 数据区在 head 内的偏移；无法解析返回 None
fn riff_data_offset(head: &[u8]) -> Option<usize> {
    if head.len() < 12 || &head[0..4] != b"RIFF" {
        return None;
    }
    let mut off = 12usize;
    while off + 8 <= head.len() {
        let id = &head[off..off + 4];
        let size = u32::from_le_bytes([head[off + 4], head[off + 5], head[off + 6], head[off + 7]])
            as usize;
        if id == b"data" {
            return Some(off + 8);
        }
        // chunk 数据区 + 2 字节对齐填充
        off += 8 + size + (size % 2);
    }
    None
}

/// data chunk 起始小窗口内扫描 DTS 同步字（容忍极端帧对齐偏移）
fn head_data_has_dts(head: &[u8]) -> bool {
    let Some(data_off) = riff_data_offset(head) else {
        return false;
    };
    let end = head.len().min(data_off + 16);
    let mut i = data_off;
    while i + 4 <= end {
        let w = u32::from_be_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        if DTS_SYNC_WORDS.contains(&w) {
            return true;
        }
        i += 1;
    }
    false
}

/// 读取文件头判断是否为「WAV 容器封装 DTS」（DTS-CD/DTS-ES 伪装 WAV）。
/// 读失败按非 DTS 处理（保持原路由，由后续解码错误链路兜底）。
fn wav_head_contains_dts(path: &Path) -> bool {
    read_head_4k(path).is_some_and(|head| head_data_has_dts(&head))
}

/// 读取文件前 4KiB（WAV 头解析用，足以覆盖 fmt / LIST / data 前置 chunk）
fn read_head_4k(path: &Path) -> Option<Vec<u8>> {
    const HEAD_LEN: usize = 4096;
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = vec![0u8; HEAD_LEN];
    let mut total = 0usize;
    while total < HEAD_LEN {
        match file.read(&mut head[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(_) => break,
        }
    }
    head.truncate(total);
    Some(head)
}

/// 解析 RIFF 头，返回 fmt chunk 数据区在 head 内的偏移；无法解析返回 None
fn riff_fmt_offset(head: &[u8]) -> Option<usize> {
    if head.len() < 12 || &head[0..4] != b"RIFF" {
        return None;
    }
    let mut off = 12usize;
    while off + 8 <= head.len() {
        let id = &head[off..off + 4];
        let size = u32::from_le_bytes([head[off + 4], head[off + 5], head[off + 6], head[off + 7]])
            as usize;
        if id == b"fmt " {
            return Some(off + 8);
        }
        off += 8 + size + (size % 2);
    }
    None
}

/// 读取 WAV fmt chunk 声明的声道数（兼容 WAVEFORMATEXTENSIBLE）。
///
/// 用于识别「多声道 PCM WAV」（如 6.1 环绕 7ch）：rodio 0.19 的混音器假定
/// 源声道与输出设备声道一致，直接把 7ch 交错样本按 2ch 步长写入设备 buffer，
/// 结果是把相邻声道的采样点错误重排 → 播放为宽带白噪音。这类文件必须绕开
/// 原生解码，交给 ffmpeg 管道 + `PcmStreamSource` 做显式下混。
fn wav_head_channels(path: &Path) -> Option<u16> {
    let head = read_head_4k(path)?;
    let fmt = riff_fmt_offset(&head)?;
    // fmt 数据区：wFormatTag(2) nChannels(2) ...
    if fmt + 4 > head.len() {
        return None;
    }
    Some(u16::from_le_bytes([head[fmt + 2], head[fmt + 3]]))
}

/// 读取 FLAC STREAMINFO 声明的声道数。
///
/// 同上：多声道 FLAC（5.1 环绕母带常见）经 rodio/claxon 原生解码后同样会被
/// 混音器按设备 2ch 步长重排成白噪音，需改走 ffmpeg 管道显式下混。
///
/// STREAMINFO 布局（`fLaC` 后第一个 metadata block，类型 0，数据 34 字节）：
/// 偏移 12（block 内）= sample_rate 低 4 位 + (channels-1) 3 位 + bps-1 最高位。
fn flac_head_channels(path: &Path) -> Option<u16> {
    let head = read_head_4k(path)?;
    if head.len() < 21 || &head[0..4] != b"fLaC" {
        return None;
    }
    // metadata block header：bit7 = last-block，低 7 位 = 类型；类型 0 = STREAMINFO
    if head[4] & 0x7F != 0 {
        return None;
    }
    // 数据区从 offset 8 起；channels-1 位于数据区第 12 字节的 bits 3..1
    Some((((head[8 + 12] >> 1) & 0x07) as u16) + 1)
}

/// 根据路径生成自适应降级的曲目签名。
/// 采样率/声道在解码前未知，这里用扩展名与解码路径做粗分类；
/// 播放中拿到真实 rate/channels 后由 `note_decoded_source` 精化（见 track_min_tier 结算）。
fn adaptive_signature_for_path(path: &Path) -> crate::player::adaptive::TrackSignature {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let native = is_native_format(path);
    // 采样率/声道未知用 0 表示（规则按解码路径+格式分类仍有效）
    crate::player::adaptive::TrackSignature::new(0, 0, if native { "native" } else { "ffmpeg" }, !native)
}

fn is_native_format(path: &Path) -> bool {
    // Android 使用内置 symphonia 解码器（见 player::builtin）：容器自探测、
    // 多声道自行下混，无需桌面版基于扩展名的深检与 ffmpeg 分流。
    // 用 cfg! 而非 #[cfg]，让后续桌面判定与辅助函数仍参与编译，避免死代码告警。
    if cfg!(target_os = "android") {
        // 即使扩展名是 .wav/.flac，也要排除「伪装容器的压缩流」：DTS-in-WAV、
        // WavPack-in-WAV、APE-in-WAV 经 symphonia 按 PCM 播放会输出白噪音，
        // 必须路由到前端 FFmpeg.wasm（与桌面版 WAV 深检同一语义）。
        return crate::player::builtin::is_builtin_format(path)
            && !crate::player::builtin::needs_compat_container(path);
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_lowercase();
    if !NATIVE_EXT.contains(&ext.as_str()) {
        return false;
    }
    // WAV 容器深检：fmt 声称 PCM 但数据实为 DTS 位流（如 DTS-ES 封装在 .wav 中，
    // symphonia 会按 PCM 打开并输出噪声）——识别后路由到 ffmpeg 管道解码。
    // 反向误判（真 PCM 数据开头恰好命中同步字）代价仅为换 ffmpeg 通道，播放结果一致。
    if ext == "wav" {
        if wav_head_contains_dts(path) {
            return false;
        }
        // 多声道 PCM WAV（如 6.1 环绕 7ch 无损抓轨）：rodio 混音器按设备声道步长
        // 直接重排交错样本会把环绕声拆成白噪音。强制走 ffmpeg 管道，由
        // `PcmStreamSource` 按 src_channels 显式下混到设备声道（与 5.1 ape/wv/tta
        // /dts-in-wav 同一语义）。ffmpeg 不可用时由前端兼容层兜底。
        if wav_head_channels(path).is_some_and(|ch| ch > 2) {
            return false;
        }
    }
    // FLAC 同类深检：多声道 FLAC 原生解码同样会被混音器错位成白噪音。
    if ext == "flac" && flac_head_channels(path).is_some_and(|ch| ch > 2) {
        return false;
    }
    true
}

/// 外部工具定位统一委托给 `crate::tools`（查找顺序：公共依赖目录 → 安装目录 →
/// 系统固定路径 → PATH）。此处保留薄封装，避免改动全部调用点。
pub(crate) use crate::tools::resolve_bin_tool;

/// 定位 FFmpeg
pub fn resolve_ffmpeg() -> Option<PathBuf> {
    crate::tools::resolve_ffmpeg()
}

/// 定位 FFprobe
pub fn resolve_ffprobe() -> Option<PathBuf> {
    crate::tools::resolve_ffprobe()
}

/// 探测音频流参数（是否 DSD、采样率、声道数），用于动态构建 ffmpeg 解码命令，
/// 避免写死 `-ar/-ac`（不同格式/文件的采样率与声道数各异）。ffprobe 缺失或解析
/// 失败返回 None，由调用方回退到扩展名判定与安全默认值。
fn probe_audio_stream(path: &Path) -> Option<(bool, u32, u16)> {
    // 屏蔽外部 ffprobe CLI：启用自编译 ffmpeg 时，进程内 FfmpegSource 直接解码，
    // 无需 ffprobe 探测采样率/声道（调用方已回退到扩展名判定与安全默认）。
    #[cfg(feature = "ffmpeg-decode")]
    {
        return None;
    }
    // 缓存键含文件大小与修改时间：文件被替换/重新编码后自动失效。
    // 命中缓存可完全避免 fork ffprobe（Windows 冷启动可达 100ms 级），
    // 这是引擎线程在切歌/预加载期间保持响应的关键——探测与解码准备都在
    // 引擎线程内同步执行，任何多余子进程都会延长 player 锁的持有时间。
    let key = std::fs::metadata(path)
        .ok()
        .map(|m| {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            (path.to_path_buf(), m.len(), mtime)
        });
    if let Some(key) = &key {
        if let Ok(cache) = probe_cache().lock() {
            if let Some(hit) = cache.get(key) {
                return Some(*hit);
            }
        }
    }

    let ffprobe = resolve_ffprobe()?;
    let out = crate::util::hidden_command(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_name,sample_rate,channels",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    // 只取首行并按逗号切分：多流/带 side_data 的输出会有多行，若整体 split
    // 会让字段错位，进而推出错误的声道数（→ ffmpeg 输出与 PcmStreamSource
    // 假设的声道不一致 → 逐帧错位成白噪音）。
    let first = s.lines().next().unwrap_or("").trim();
    let f: Vec<&str> = first.split(',').map(|x| x.trim()).collect();
    if f.len() < 3 {
        return None;
    }
    let is_dsd = f[0].starts_with("dsd");
    let rate: u32 = f[1].parse().ok()?;
    let ch: u16 = f[2].parse().ok()?;
    if let Some(key) = key {
        if let Ok(mut cache) = probe_cache().lock() {
            if cache.len() > 4096 {
                cache.clear();
            }
            cache.insert(key, (is_dsd, rate, ch));
        }
    }
    Some((is_dsd, rate, ch))
}

/// ffprobe 探测缓存（路径 + 大小 + 修改时间 → 参数）。
fn probe_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<(std::path::PathBuf, u64, u64), (bool, u32, u16)>>
{
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(std::path::PathBuf, u64, u64), (bool, u32, u16)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// ffprobe 取到的音频流编码信息（用于 DTS 子类型识别与 lofty 未解析格式的补充）。
#[derive(Debug, Clone)]
pub struct AudioCodecInfo {
    pub codec_name: String,
    pub profile: Option<String>,
    pub bitrate: Option<u32>,
    pub sample_rate: Option<u32>,
}

/// 用 ffprobe 取音频流的 `codec_name` / `profile` / `bit_rate` / `sample_rate`。
///
/// 用于：
///  - DTS 子类型识别（Core / HD HRA / HD MA）——lofty 无法解析 DTS 属性，必须靠 ffprobe；
///  - lofty 未给出码率 / 采样率的格式（dts/tta/tak 等）补充这些字段，使前端能正确分级。
///
/// 输出顺序与 `-show_entries` 字段顺序一致：`codec_name,profile,bit_rate,sample_rate`
/// （profile 缺失时为空串，按空处理）。工具缺失 / 解析失败返回 None。
///
/// 注：扫描阶段调用，非播放引擎热路径，不做缓存（DTS 等稀有格式占比极低）。
pub fn probe_audio_codec(path: &Path) -> Option<AudioCodecInfo> {
    // 屏蔽外部 ffprobe CLI：自编译 ffmpeg 启用时，DTS 子类型等高级探测走进程内解码即可，
    // 此处直接返回 None，由调用方保留 lofty 既有结果（可能为空）。
    #[cfg(feature = "ffmpeg-decode")]
    {
        return None;
    }
    let ffprobe = resolve_ffprobe()?;
    let out = crate::util::hidden_command(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_name,profile,bit_rate,sample_rate",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let first = s.lines().next().unwrap_or("").trim();
    // 字段顺序：codec_name, profile, bit_rate, sample_rate（profile 可能为空串）
    let f: Vec<&str> = first.split(',').map(|x| x.trim()).collect();
    if f.is_empty() || f[0].is_empty() {
        return None;
    }
    let codec_name = f[0].to_string();
    let profile = f.get(1).and_then(|p| {
        let p = p.to_string();
        if p.is_empty() {
            None
        } else {
            Some(p)
        }
    });
    let bitrate = f.get(2).and_then(|b| b.parse::<u32>().ok());
    let sample_rate = f.get(3).and_then(|r| r.parse::<u32>().ok());
    Some(AudioCodecInfo {
        codec_name,
        profile,
        bitrate,
        sample_rate,
    })
}

/// ffmpeg 解码能力是否可用。
/// - 启用 `ffmpeg-decode`：进程内自编译 ffmpeg 已编入二进制，恒为 true
///   （此时无外部 `ffmpeg.exe`，不能再用 `resolve_ffmpeg()` 判断）。
/// - 默认构建：以外部 ffmpeg 是否存在为准。
#[cfg(feature = "ffmpeg-decode")]
pub fn ffmpeg_available() -> bool {
    true
}

#[cfg(not(feature = "ffmpeg-decode"))]
pub fn ffmpeg_available() -> bool {
    resolve_ffmpeg().is_some()
}

/// 用 ffprobe 探测音频时长（秒）。
/// 用于 lofty 无法解析的格式（dsf/dts/tta/tak/dff 等）在扫描与播放时的兜底；
/// 失败（工具缺失/输出异常/时长非正）返回 None。
///
/// 探测顺序（跨平台一致）：
///  1. ffprobe（机器可读输出、开销最小）——随包分发或系统安装时优先；
///  2. 回退 `ffmpeg -i` 解析 stderr 的 `Duration:` 行（依赖 ffmpeg 含对应解复用器，
///     如 dff/dsf 的 DSD 时长也能探测）。ffprobe 缺失或解析失败时自动走此路径，
///     使仅随包分发 ffmpeg（如 arm64 无 ffprobe 二进制）或精简版 ffprobe 的场景
///     也能完成时长探测。
pub fn probe_duration(path: &Path) -> Option<f64> {
    // Linux：曲库路径可能是非 UTF-8 文件名的容错编码，先还原真实路径
    // （合法路径零成本直连），否则 dsf/dff/tta/tak 等时长探测全部失败、
    // 进度条不推进、自动连播失效。
    #[cfg(target_os = "linux")]
    let path = &crate::library::scan_linux::resolve_path_str(&path.to_string_lossy());

    // 屏蔽外部 ffprobe/ffmpeg CLI：启用自编译 ffmpeg 时，时长改由进程内 libavformat 取得
    #[cfg(feature = "ffmpeg-decode")]
    {
        // FfmpegSource::probe_duration 返回毫秒，本函数约定返回秒
        return crate::player::ffmpeg_decoder::FfmpegSource::probe_duration(path).map(|ms| ms as f64 / 1000.0);
    }
    // 1) ffprobe 首选
    if let Some(ffprobe) = resolve_ffprobe() {
        let mut cmd = crate::util::hidden_command(ffprobe);
        cmd.arg("-v")
            .arg("error")
            .arg("-show_entries")
            .arg("format=duration")
            .arg("-of")
            .arg("csv=p=0")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            // CREATE_NO_WINDOW：避免探测时弹出控制台窗口
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        if let Ok(output) = cmd.output() {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                if let Some(secs) = text.trim().parse::<f64>().ok().filter(|s| *s > 0.0) {
                    return Some(secs);
                }
            }
        }
    }

    // 2) 回退：ffprobe 不存在或解析失败时，经 `ffmpeg -i` 解析 stderr 的 `Duration:` 行。
    // 跨平台生效（依赖 ffmpeg 含对应解复用器，如 dff/dsf 的 DSD 时长也能探测）。
    probe_duration_via_ffmpeg(path)
}

/// 回退探测：`ffmpeg -i <file>` 的 stderr 含输入信息（含 `Duration:` 行），跨平台生效。
/// 解析之得到时长。未指定输出时 ffmpeg 以非零码退出属预期，忽略退出码；
/// `-t 0.001` 使 ffmpeg 读够输入信息后立即退出，避免大文件全量解码。
fn probe_duration_via_ffmpeg(path: &Path) -> Option<f64> {
    let ffmpeg = resolve_ffmpeg()?;
    let mut cmd = crate::util::hidden_command(ffmpeg);
    cmd.arg("-hide_banner")
        .arg("-i")
        .arg(path)
        .arg("-t")
        .arg("0.001")
        .arg("-f")
        .arg("null")
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = cmd.output().ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    parse_duration_line(&stderr)
}

/// 从 `ffmpeg -i` 的 stderr 中解析 `Duration: HH:MM:SS.ss`。
/// 行格式：`  Duration: 00:02:00.65, start: 0.000000, bitrate: ...`；
/// 无 Duration 行、值为 N/A 或段数异常时返回 None。
fn parse_duration_line(stderr: &str) -> Option<f64> {
    for line in stderr.lines() {
        let Some(rest) = line.trim().strip_prefix("Duration:") else {
            continue;
        };
        // 取逗号前的时间值（"00:02:00.65"）
        let value = rest.trim().split(',').next()?.trim();
        let mut parts = value.split(':');
        let hours: f64 = parts.next()?.trim().parse().ok()?;
        let minutes: f64 = parts.next()?.trim().parse().ok()?;
        let seconds: f64 = parts.next()?.trim().parse().ok()?;
        if parts.next().is_some() {
            return None; // 段数异常，防御
        }
        let secs = hours * 3600.0 + minutes * 60.0 + seconds;
        return (secs > 0.0).then_some(secs);
    }
    None
}

/// ffmpeg 解码输出的后端支持格式清单（供 capabilities 使用）
pub fn ffmpeg_formats() -> Vec<String> {
    FFMPEG_EXT.iter().map(|s| s.to_string()).collect()
}

/// 播放器能力声明
#[derive(Debug, Clone, Serialize)]
pub struct EngineCapabilities {
    pub seek: bool,
    #[serde(rename = "volumeControl")]
    pub volume_control: bool,
    #[serde(rename = "rateControl")]
    pub rate_control: bool,
    #[serde(rename = "supportedFormats")]
    pub supported_formats: Vec<String>,
}

/// 发往引擎线程的命令
enum EngineCommand {
    /// 播放（附回执通道：打开/解码是否成功同步回传，失败可转为 error 事件）
    /// 末参为可选 CUE 分轨区间 (start_sec, duration_sec)：非 None 时按偏移定位播放
    Play(PathBuf, Option<(f32, f32)>, Option<(f64, f64)>, Option<u32>, mpsc::Sender<AppResult<()>>),
    /// 播放并定位到指定毫秒（断点续播专用：等混音线程起流后再 seek，规避启动竞态）
    PlayAt(
        PathBuf,
        u64,
        Option<(f32, f32)>,
        Option<(f64, f64)>,
        mpsc::Sender<AppResult<()>>,
    ),
    Pause,
    Resume,
    Stop,
    Seek(u64),
    SetVolume(f32),
    SetMuted(bool),
    /// 当前 sink 是否已播完（无音源在播）：供状态机兜底时长未知（0）时的结束检测
    IsEnded(mpsc::Sender<bool>),
    /// 更新交叉淡化配置（启用 + 时长 ms + 曲线编号 0等功率/1等幅/2快速）
    SetCrossfade(bool, u64, u8),
    /// 自动连播本次切换是否为无间隙（同专辑连续曲目）：下一 tick 立即把淡变增益拉满
    SetGapless(bool),
    /// 预解码下一曲到待命链路（不发声；切歌时 SwapToNext 无缝接管）
    /// 末参为可选 CUE 分轨区间 (start_sec, duration_sec)
    Preload(PathBuf, Option<(f32, f32)>, Option<(f64, f64)>, Option<u32>, mpsc::Sender<AppResult<()>>),
    /// 把预加载链路提升为当前曲目（旧曲目转入淡出）
    SwapToNext(mpsc::Sender<AppResult<()>>),
    /// 更新音量归一化开关与目标 LUFS（立即重算当前曲目的样本级响度增益）
    SetReplayGain(bool, f32),
    /// 更新播放倍速（1.0 = 原速）；立即作用于当前曲目与待命预加载链路
    SetRate(f32),
    /// 更新实验室均衡器配置（频段增益 + 总开关）；新建/接管链路时应用，已在播的链路
    /// 通过 EqProcessor::set_config 热更新（下一帧即生效）。
    SetEq(EqConfig),
    /// 更新真峰值限制器配置（在播立即生效）
    SetLimiter(LimiterConfig),
    /// 音频输出设备变化后重建输出流，并从给定位置恢复当前曲目
    /// （Android 耳机插拔 / 蓝牙 A2DP 连接与断开）
    ReopenStream(u64, mpsc::Sender<AppResult<()>>),
    /// 切换输出设备（桌面用户选择）。None = 恢复系统默认设备。
    SetOutputDevice(Option<String>, u64, mpsc::Sender<AppResult<Option<String>>>),
    /// 切换输出模式（共享 / 独占）并按给定位置重建当前链路
    SetOutputMode(OutputMode, u64, mpsc::Sender<AppResult<()>>),
    /// 切换 DSD 输出模式（PCM / DoP）；DSD 源下次起播时生效
    SetDsdMode(DsdMode),
}

/// 引擎命令回执等待上限。
///
/// 引擎是**单线程命令循环**：任一命令内部卡住（网络 SMB 打开、ffmpeg 探测、
/// SACD 导出等），后续所有命令的回执都会排队。旧代码在 `recv()` 上无界等待，
/// 而调用方（进度时钟 tick / UI 命令）往往正持有 player 锁——于是引擎卡一条，
/// 整个播放器连同界面一起卡死。有界等待把"永久无响应"降级为"本次操作超时返回"，
/// 让上层能跳过坏曲 / 给前端报错，而不是停摆。
const ENGINE_ACK_TIMEOUT: Duration = Duration::from_secs(20);

/// 预加载专用短超时：预加载在持 player 锁的进度时钟 tick 内调用，纯属优化
/// （拿不到就下一首走普通播放），绝不能像通用命令那样等 20s。车机弱存储上
/// 解码源初始化偶发慢，20s × 一个 tick 内最多 5 个候选 = 7 分钟持锁的元凶。
/// 1.5s 足够覆盖健康引擎的毫秒级回执，又不会把 UI 命令拖到超时。
const ENGINE_PRELOAD_ACK_TIMEOUT: Duration = Duration::from_millis(1500);

fn recv_engine_ack<T>(rx: mpsc::Receiver<T>) -> AppResult<T> {
    recv_engine_ack_timeout(rx, ENGINE_ACK_TIMEOUT)
}

fn recv_engine_ack_timeout<T>(rx: mpsc::Receiver<T>, timeout: Duration) -> AppResult<T> {
    rx.recv_timeout(timeout)
        .map_err(|_| AppError::Player("引擎响应超时（卡死保护）".into()))
}

/// 引擎句柄（Send）：PlayerHandle 通过它控制播放
#[derive(Clone)]
pub struct EngineHandle {
    tx: mpsc::Sender<EngineCommand>,
}

impl EngineHandle {
    /// 引擎命令入口的网络门禁：引擎是单线程命令循环，一条对 `\\NAS\...` 的
    /// 同步 `File::open` 就能把整个引擎卡死数分钟，之后所有命令的回执都在
    /// `recv_engine_ack` 上排队 20s（UI 仍持 player 锁 → 界面无响应）。
    /// 因此这里在 send 之前拒绝"最近探测不可达 / 已拉黑"的网络路径，让坏曲
    /// 根本不进引擎队列；本地路径与其它共享零成本直通。
    /// 返回 `NetworkUnreachable` 让上层走既有的静默跳过逻辑，不弹错误提示。
    fn guard_network_path(path: &Path) -> AppResult<()> {
        let text = path.to_string_lossy();
        if !crate::player::net_guard::is_network_path(&text) {
            return Ok(());
        }
        match crate::player::net_guard::preflight(&text) {
            Ok(()) => Ok(()),
            Err(reason) => Err(AppError::NetworkUnreachable(reason)),
        }
    }

    pub fn play(
        &self,
        path: PathBuf,
        gain: Option<(f32, f32)>,
        range: Option<(f64, f64)>,
        sacd_track_index: Option<u32>,
    ) -> AppResult<()> {
        self.play_timeout(path, gain, range, sacd_track_index, ENGINE_ACK_TIMEOUT)
    }
    /// 可自定义回执超时的起播：自动连播重试链在持 player 锁的进度时钟 tick 内
    /// 调用，引擎卡死时必须用短超时快速失败，否则「20s × 20 首 = 400s 持锁」
    /// 会让整个界面无响应（实测 playback.log 曾持锁 300s+）。
    pub fn play_timeout(
        &self,
        path: PathBuf,
        gain: Option<(f32, f32)>,
        range: Option<(f64, f64)>,
        sacd_track_index: Option<u32>,
        timeout: Duration,
    ) -> AppResult<()> {
        Self::guard_network_path(&path)?;
        let (ack_tx, ack_rx) = mpsc::channel();
        self.tx
            .send(EngineCommand::Play(path, gain, range, sacd_track_index, ack_tx))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))?;
        recv_engine_ack_timeout(ack_rx, timeout)?
    }
    pub fn play_at(
        &self,
        path: PathBuf,
        position_ms: u64,
        gain: Option<(f32, f32)>,
        range: Option<(f64, f64)>,
    ) -> AppResult<()> {
        self.play_at_timeout(path, position_ms, gain, range, ENGINE_ACK_TIMEOUT)
    }
    /// 同 play_timeout，供带断点位置的起播使用。
    pub fn play_at_timeout(
        &self,
        path: PathBuf,
        position_ms: u64,
        gain: Option<(f32, f32)>,
        range: Option<(f64, f64)>,
        timeout: Duration,
    ) -> AppResult<()> {
        Self::guard_network_path(&path)?;
        let (ack_tx, ack_rx) = mpsc::channel();
        self.tx
            .send(EngineCommand::PlayAt(path, position_ms, gain, range, ack_tx))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))?;
        recv_engine_ack_timeout(ack_rx, timeout)?
    }
    pub fn pause(&self) -> AppResult<()> {
        self.tx
            .send(EngineCommand::Pause)
            .map_err(|_| AppError::Player("引擎线程已退出".into()))
    }
    pub fn resume(&self) -> AppResult<()> {
        self.tx
            .send(EngineCommand::Resume)
            .map_err(|_| AppError::Player("引擎线程已退出".into()))
    }
    pub fn stop(&self) -> AppResult<()> {
        self.tx
            .send(EngineCommand::Stop)
            .map_err(|_| AppError::Player("引擎线程已退出".into()))
    }
    pub fn seek(&self, ms: u64) -> AppResult<()> {
        self.tx
            .send(EngineCommand::Seek(ms))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))
    }
    pub fn set_volume(&self, v: f32) -> AppResult<()> {
        self.tx
            .send(EngineCommand::SetVolume(v))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))
    }
    pub fn set_muted(&self, m: bool) -> AppResult<()> {
        self.tx
            .send(EngineCommand::SetMuted(m))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))
    }

    /// 输出设备变化后重建流并从指定位置恢复当前曲目（带同步回执）
    pub fn reopen_stream(&self, position_ms: u64) -> AppResult<()> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.tx
            .send(EngineCommand::ReopenStream(position_ms, ack_tx))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))?;
        recv_engine_ack(ack_rx)?
    }

    /// 切换输出设备（带同步回执，返回实际生效的设备名）
    pub fn set_output_device(&self, device: Option<String>, position_ms: u64) -> AppResult<Option<String>> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.tx
            .send(EngineCommand::SetOutputDevice(device, position_ms, ack_tx))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))?;
        recv_engine_ack(ack_rx)?
    }

    /// 切换输出模式（共享 / 独占），并从给定位置重建当前曲目（带同步回执）
    pub fn set_output_mode(&self, mode: OutputMode, position_ms: u64) -> AppResult<()> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.tx
            .send(EngineCommand::SetOutputMode(mode, position_ms, ack_tx))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))?;
        recv_engine_ack(ack_rx)?
    }

    /// 下发 DSD 输出模式。DoP 从下一条 DSD 起播生效，不打断当前播放。
    pub fn set_dsd_mode(&self, mode: DsdMode) {
        let _ = self.tx.send(EngineCommand::SetDsdMode(mode));
    }

    /// 当前曲目是否已在引擎侧播完（sink 无音源）
    ///
    /// 进度时钟每 tick 都调用本方法且在持 player 锁时——绝不能同步等引擎回执：
    /// 引擎是单线程命令循环，一条重型命令（解码源初始化 / seek 重建）就能让
    /// IsEnded 回执排队，持锁等回执会把 UI 命令一起拖到超时（界面"未响应"）。
    /// 改为读引擎线程每轮循环更新的原子快照：零回执等待、零阻塞。
    /// `ENGINE_CURRENT_ENDED` 在播放切换时由引擎线程立即刷新，最坏滞后一个循环
    /// 周期（空闲 250ms / 播放 20ms），且曲末另有墙钟硬上限兜底，不会误切。
    pub fn is_current_ended(&self) -> bool {
        ENGINE_CURRENT_ENDED.load(Ordering::Relaxed)
    }

    /// 输出流是否已被判定为停摆（音频回调不再运行），见 `ENGINE_STREAM_STALLED`。
    pub fn is_stream_stalled(&self) -> bool {
        ENGINE_STREAM_STALLED.load(Ordering::Relaxed)
    }

    /// 更新交叉淡化参数（启用 + 时长 ms + 曲线编号）
    pub fn set_crossfade(&self, enabled: bool, duration_ms: u64, curve: u8) {
        let _ = self.tx.send(EngineCommand::SetCrossfade(enabled, duration_ms, curve));
    }

    /// 本次自动连播是否跳过淡化（gapless）。引擎 tick 消费一次后自动复位。
    pub fn set_gapless(&self, enabled: bool) {
        let _ = self.tx.send(EngineCommand::SetGapless(enabled));
    }

    /// 预解码下一曲到待命链路（不发声；切歌时 swap_to_next 无缝接管）
    pub fn preload(
        &self,
        path: std::path::PathBuf,
        gain: Option<(f32, f32)>,
        range: Option<(f64, f64)>,
        sacd_track_index: Option<u32>,
    ) -> AppResult<()> {
        Self::guard_network_path(&path)?;
        let (ack_tx, ack_rx) = mpsc::channel();
        self.tx
            .send(EngineCommand::Preload(path, gain, range, sacd_track_index, ack_tx))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))?;
        // 短超时：持 player 锁调用，超时即放弃本次预加载（下一首仍可普通播放），
        // 避免把界面拖进"引擎忙→持锁等待→UI 全卡"的恶性循环。
        recv_engine_ack_timeout(ack_rx, ENGINE_PRELOAD_ACK_TIMEOUT)?
    }

    /// 更新音量归一化开关与目标 LUFS（开启时当前曲目立即重算响度 DSP 增益）
    pub fn set_replaygain(&self, enabled: bool, target_lufs: f32) {
        let _ = self.tx.send(EngineCommand::SetReplayGain(enabled, target_lufs));
    }

    /// 更新播放倍速（1.0 = 原速）；新曲目装载时也会自动沿用该速率
    pub fn set_rate(&self, rate: f32) {
        let _ = self.tx.send(EngineCommand::SetRate(rate));
    }

    /// 更新实验室均衡器配置（频段增益 + 总开关）；新曲目装载时沿用新配置。
    pub fn set_eq(&self, cfg: EqConfig) {
        let _ = self.tx.send(EngineCommand::SetEq(cfg));
    }

    /// 更新真峰值限制器配置。
    pub fn set_limiter(&self, cfg: LimiterConfig) {
        let _ = self.tx.send(EngineCommand::SetLimiter(cfg));
    }

    /// 把预加载链路提升为当前曲目（旧曲目转入淡出）
    pub fn swap_to_next(&self) -> AppResult<()> {
        self.swap_to_next_timeout(ENGINE_ACK_TIMEOUT)
    }

    /// 同上，但可自定义回执超时。用于持 player 锁的进度时钟 tick 内调用，
    /// 避免引擎卡住时把 player 锁长期占用导致 UI 全卡。
    pub fn swap_to_next_timeout(&self, timeout: Duration) -> AppResult<()> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.tx
            .send(EngineCommand::SwapToNext(ack_tx))
            .map_err(|_| AppError::Player("引擎线程已退出".into()))?;
        recv_engine_ack_timeout(ack_rx, timeout)?
    }
}

/// 记录引擎线程的诊断 / panic 信息。
///
/// 走 `paths::append_log`（应用可写目录的 decode.log + Android logcat / stderr）：
/// 过去写 `std::env::temp_dir()`，而 Android 上 temp_dir 固定为无权写入的
/// `/data/local/tmp`，panic 记录（含各命令 catch_unwind 补记）全部静默丢失。
fn append_engine_log(line: &str) {
    crate::paths::append_log(&format!("[engine] {line}"));
}

/// 提取 panic payload 的可读文本。
fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic>".to_string()
    }
}

/// 安装一次性 panic hook：记录 `文件:行` + 消息后转交默认 hook（开发构建仍打印）。
fn install_panic_hook() {
    static SET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if SET.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "?".to_string());
        append_engine_log(&format!(
            "PANIC {} :: {}",
            loc,
            panic_payload_message(info.payload())
        ));
        default_hook(info);
    }));
}

/// 启动引擎线程，返回可发送命令的句柄
pub fn spawn_engine() -> EngineHandle {
    let (tx, rx) = mpsc::channel::<EngineCommand>();
    std::thread::Builder::new()
    .name("audio-engine".into())
    .spawn(move || {
        let mut engine = RodioEngine::new();
        install_panic_hook();
            // 引擎级交叉淡化配置：是否启用 + 时长（ms）
            // 初始值与 `RodioEngine::fade_ms` 及 config 默认一致（1000ms），
            // 避免 set_crossfade 下发前两者不同步导致淡出起点按错误时长计算。
            let mut fade_enabled = true;
            let mut fade_duration_ms: u64 = 1000;
            let mut last_limiter_emit = Instant::now() - Duration::from_millis(500);
            let mut last_limiter_status: (u32, bool) = (0, false);
            // 性能档位提交：每 ~1s 重算一次，档位变化才推送事件（全平台通用）
            let mut last_perf_commit = Instant::now();
            // 带超时轮询：无命令期间也能步进驱动淡入淡出。
            // 淡变进行中用 5ms 步进（与 rodio `periodic_access` 同频，音量阶跃
            // 足够细，听感不再有 20ms 阶梯造成的"沙沙"调制噪声）；
            // 播放中退回 20ms；**完全空闲（无链路、无淡变）时降到 250ms**——
            // 停止后 50Hz 唤醒纯属空转，会持续阻止移动端 CPU 进入低功耗状态。
            // 所有命令仍由 rx 立即唤醒，降频不影响任何播放响应。
            loop {
                // 淡变期 10ms 足够覆盖 smoothstep 的人耳感知，唤醒较 5ms 减半。
                let tick_ms = if engine.fading_active() {
                    10
                } else if engine.is_idle() {
                    250
                } else {
                    20
                };
                match rx.recv_timeout(Duration::from_millis(tick_ms)) {
                    Ok(cmd) => {
                        // 单条命令 panic 不得杀死整个引擎线程（否则后续命令全部卡死）：
                        // 每条命令各自包一层 catch_unwind，且 ack 发送端留在 match 臂作用域，
                        // 因此即便某条命令处理 panic，也能向调用方补发一个失败/兜底回执，
                        // 避免前端命令永久空等；同时所有臂都被 catch_unwind 包裹，
                        // 任一条命令 panic 都不会让引擎线程退出。
                        match cmd {
                            EngineCommand::Play(path, gain, range, sacd, ack) => {
                                let started = Instant::now();
                                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    engine.play(&path, gain, range, sacd)
                                }));
                                let r = r.unwrap_or_else(|p| {
                                    append_engine_log(&format!(
                                        "engine command Play panicked: {}",
                                        panic_payload_message(&*p)
                                    ));
                                    Err(AppError::not_implemented("engine command panicked"))
                                });
                                match &r {
                                    Ok(()) => crate::player::trace::log(format!(
                                        "[engine] Play ok {}ms {}",
                                        started.elapsed().as_millis(),
                                        path.display()
                                    )),
                                    Err(e) => crate::player::trace::log(format!(
                                        "[engine] Play 失败 {}ms {}: {e}",
                                        started.elapsed().as_millis(),
                                        path.display()
                                    )),
                                }
                                let _ = ack.send(r);
                            }
                            EngineCommand::PlayAt(path, pos_ms, gain, range, ack) => {
                                let started = Instant::now();
                                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    engine.play_at(&path, pos_ms, gain, range)
                                }));
                                let r = r.unwrap_or_else(|p| {
                                    append_engine_log(&format!(
                                        "engine command PlayAt panicked: {}",
                                        panic_payload_message(&*p)
                                    ));
                                    Err(AppError::not_implemented("engine command panicked"))
                                });
                                match &r {
                                    Ok(()) => crate::player::trace::log(format!(
                                        "[engine] PlayAt ok {}ms pos={}ms {}",
                                        started.elapsed().as_millis(),
                                        pos_ms,
                                        path.display()
                                    )),
                                    Err(e) => crate::player::trace::log(format!(
                                        "[engine] PlayAt 失败 {}ms pos={}ms {}: {e}",
                                        started.elapsed().as_millis(),
                                        pos_ms,
                                        path.display()
                                    )),
                                }
                                let _ = ack.send(r);
                            }
                            EngineCommand::Pause => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.pause()));
                            }
                            EngineCommand::Resume => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.resume()));
                            }
                            EngineCommand::Stop => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.stop()));
                            }
                            EngineCommand::Seek(ms) => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.seek(ms)));
                            }
                            EngineCommand::SetVolume(v) => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.set_volume(v)));
                            }
                            EngineCommand::SetMuted(m) => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.set_muted(m)));
                            }
                            EngineCommand::IsEnded(ack) => {
                                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    engine.current_ended()
                                }));
                                let r = r.unwrap_or_else(|p| {
                                    append_engine_log(&format!(
                                        "engine command IsEnded panicked: {}",
                                        panic_payload_message(&*p)
                                    ));
                                    false
                                });
                                let _ = ack.send(r);
                            }
                            EngineCommand::SetCrossfade(enabled, duration_ms, curve) => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    fade_enabled = enabled;
                                    fade_duration_ms = duration_ms;
                                    engine.fade_ms = duration_ms;
                                    engine.fade_curve = curve;
                                }));
                            }
                            EngineCommand::SetGapless(enabled) => {
                                engine.gapless_active = enabled;
                            }
                            EngineCommand::Preload(path, gain, range, sacd, ack) => {
                                let started = Instant::now();
                                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    engine.preload(&path, gain, range, sacd)
                                }));
                                let r = r.unwrap_or_else(|p| {
                                    append_engine_log(&format!(
                                        "engine command Preload panicked: {}",
                                        panic_payload_message(&*p)
                                    ));
                                    Err(AppError::not_implemented("engine command panicked"))
                                });
                                match &r {
                                    Ok(()) => crate::player::trace::log(format!(
                                        "[engine] Preload ok {}ms {}",
                                        started.elapsed().as_millis(),
                                        path.display()
                                    )),
                                    Err(e) => crate::player::trace::log(format!(
                                        "[engine] Preload 失败 {}ms {}: {e}",
                                        started.elapsed().as_millis(),
                                        path.display()
                                    )),
                                }
                                let _ = ack.send(r);
                            }
                            EngineCommand::SwapToNext(ack) => {
                                let started = Instant::now();
                                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    engine.swap_to_next()
                                }));
                                let r = r.unwrap_or_else(|p| {
                                    append_engine_log(&format!(
                                        "engine command SwapToNext panicked: {}",
                                        panic_payload_message(&*p)
                                    ));
                                    Err(AppError::not_implemented("engine command panicked"))
                                });
                                match &r {
                                    Ok(()) => crate::player::trace::log(format!(
                                        "[engine] SwapToNext ok {}ms path={:?}",
                                        started.elapsed().as_millis(),
                                        engine.current_path.as_ref().map(|p| p.display().to_string())
                                    )),
                                    Err(e) => crate::player::trace::log(format!(
                                        "[engine] SwapToNext 失败 {}ms: {e}",
                                        started.elapsed().as_millis()
                                    )),
                                }
                                let _ = ack.send(r);
                            }
                            EngineCommand::SetReplayGain(enabled, target_lufs) => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    engine.replaygain_enabled = enabled;
                                    engine.target_lufs = target_lufs.clamp(-40.0, 0.0);
                                    // 目标 LUFS 变化时立即重算样本级响度 DSP，无需重扫曲库
                                    engine.apply_loudness_gain();
                                    engine.apply_volume();
                                }));
                            }
                            EngineCommand::SetRate(rate) => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.set_rate(rate)));
                            }
                            EngineCommand::SetEq(cfg) => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.set_eq(cfg)));
                            }
                            EngineCommand::SetLimiter(cfg) => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.set_limiter(cfg)));
                            }
                            EngineCommand::ReopenStream(position_ms, ack) => {
                                let started = Instant::now();
                                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    engine.reopen_stream(position_ms)
                                }));
                                let r = r.unwrap_or_else(|p| {
                                    append_engine_log(&format!(
                                        "engine command ReopenStream panicked: {}",
                                        panic_payload_message(&*p)
                                    ));
                                    Err(AppError::not_implemented("engine command panicked"))
                                });
                                match &r {
                                    Ok(()) => crate::player::trace::log(format!(
                                        "[engine] ReopenStream ok {}ms pos={position_ms}ms",
                                        started.elapsed().as_millis()
                                    )),
                                    Err(e) => crate::player::trace::log(format!(
                                        "[engine] ReopenStream 失败 {}ms pos={position_ms}ms: {e}",
                                        started.elapsed().as_millis()
                                    )),
                                }
                                let _ = ack.send(r);
                            }
                            EngineCommand::SetOutputDevice(device, position_ms, ack) => {
                                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    engine.set_output_device(device, position_ms)
                                }));
                                let r = r.unwrap_or_else(|p| {
                                    append_engine_log(&format!(
                                        "engine command SetOutputDevice panicked: {}",
                                        panic_payload_message(&*p)
                                    ));
                                    Err(AppError::not_implemented("engine command panicked"))
                                });
                                let _ = ack.send(r);
                            }
                            EngineCommand::SetOutputMode(mode, position_ms, ack) => {
                                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    engine.set_output_mode(mode, position_ms)
                                }));
                                let r = r.unwrap_or_else(|p| {
                                    append_engine_log(&format!(
                                        "engine command SetOutputMode panicked: {}",
                                        panic_payload_message(&*p)
                                    ));
                                    Err(AppError::not_implemented("engine command panicked"))
                                });
                                let _ = ack.send(r);
                            }
                            EngineCommand::SetDsdMode(mode) => {
                                engine.set_dsd_mode(mode);
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                // tick_fades 内 panic 若逃出本线程，"audio-engine" 会永久退出，
                // 之后所有 play/next/seek 的 ack 全部超时（表现为"引擎下班"）。
                // 兜住并记录后继续循环，保持引擎线程存活。
                let fade_tick = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if fade_enabled {
                        engine.tick_fades(fade_duration_ms);
                    } else {
                        engine.tick_fades(0);
                    }
                }));
                if let Err(p) = fade_tick {
                    append_engine_log(&format!(
                        "engine tick_fades panicked: {}",
                        panic_payload_message(&*p)
                    ));
                }
                // 每轮循环把"当前曲目是否已排空"写到原子量，供持 player 锁的
                // 进度时钟零阻塞读取（见 ENGINE_CURRENT_ENDED 说明）。必须在引擎
                // 线程内读 current，避免跨线程访问非 Send 的 Sink 句柄。
                ENGINE_CURRENT_ENDED.store(engine.current_ended(), Ordering::Relaxed);
                // Android：输出流健康检测（见 ENGINE_STREAM_STALLED 说明）。
                // 播放态但音频回调已停摆 >1.5s，判定输出流死亡并交给进度时钟重建。
                #[cfg(all(target_os = "android", feature = "ffmpeg-decode"))]
                {
                    let age = crate::player::performance::audio_call_age_ms();
                    let stalled = !engine.paused
                        && engine.current.is_some()
                        && !engine.current_ended()
                        && age.map_or(false, |ms| ms > 2000);
                    let prev = ENGINE_STREAM_STALLED.swap(stalled, Ordering::Relaxed);
                    if stalled && !prev {
                        crate::player::trace::log(format!(
                            "[stream] 音频回调停摆 {}ms（判定播放中却无回调），输出流可能已断开",
                            age.unwrap_or(0)
                        ));
                    } else if !stalled && prev {
                        crate::player::trace::log("[stream] 音频回调恢复");
                    }
                }
                if last_limiter_emit.elapsed() >= Duration::from_millis(500) {
                    last_limiter_emit = Instant::now();
                    // 每条播放链各有独立的限制器状态；聚合所有实例后推前端。
                    let mut reduction = 0f32;
                    let mut clipping = false;
                    for_each_eq_instance(|eq| {
                        let mut eq = eq.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(status) = eq.take_limiter_status() {
                            reduction = reduction.max(status.reduction_db);
                            clipping |= status.clipping;
                        }
                    });
                    LIMITER_REDUCTION_BITS.store(reduction.to_bits(), Ordering::Relaxed);
                    LIMITER_CLIPPING.store(clipping, Ordering::Relaxed);
                    if let Some(app) = ENGINE_APP.get() {
                        let reduction = f32::from_bits(
                            LIMITER_REDUCTION_BITS.load(Ordering::Relaxed),
                        );
                        let clipping = LIMITER_CLIPPING.load(Ordering::Relaxed);
                        let bits = reduction.to_bits();
                        // 未启用或数值未变化时不再推送：避免每 500ms 一次无意义的
                        // JSON 序列化 + 跨进程事件（削波指示是状态而非日志流）。
                        if (bits, clipping) != last_limiter_status {
                            last_limiter_status = (bits, clipping);
                            let _ = app.emit(
                                "dsp-limiter",
                                serde_json::json!({ "reductionDb": reduction, "clipping": clipping }),
                            );
                        }
                    }
                }
                // 性能自适应地基：每秒提交观测窗口，档位变化时推事件给前端。
                if last_perf_commit.elapsed() >= Duration::from_secs(1) {
                    let elapsed = last_perf_commit.elapsed();
                    last_perf_commit = Instant::now();
                    let tier = crate::player::performance::commit_window(elapsed);
                    // 自适应学习：累计本曲观测到的最低档位，切歌时结算进规则表
                    crate::player::performance::note_track_tier(tier);
                    if let Some(app) = ENGINE_APP.get() {
                        let _ = app.emit(
                            "performance-tier",
                            serde_json::json!({
                                "tier": tier.as_str(),
                                "label": tier.label(),
                                "starvations": crate::player::performance::starvation_count(),
                                "bypassed": crate::player::performance::bypassed_features(),
                            }),
                        );
                    }
                }
            }
        })
        .expect("failed to spawn audio engine thread");
    EngineHandle { tx }
}

/// 一条播放链路：sink + 其专属 ffmpeg 子进程（非原生格式）。
/// 交叉淡化期间新旧两条链路同时存活。
struct Playback {
    /// 统一播放端：共享（rodio::Sink）或独占（WASAPI 环形缓冲 + 渲染线程）。
    /// 用 Arc 持有：拖动进度时可在旧 Playback 被回收后继续复用同一独占设备。
    sink: Arc<OutputSink>,
    /// 逐样本淡变增益句柄：与播放链里的 GainSource 共享。
    /// 淡入淡出通过更新它实现，绕开 rodio set_volume 的 5ms 阶跃。
    fade_gain: FadeGain,
    /// 逐样本响度归一化增益句柄（LUFS → dB → linear），与淡变包络正交。
    loudness_gain: LoudnessGain,
    ffmpeg_child: Option<Child>,
    /// SACD 解码导出的临时 DSF 路径；seek 时直接对该 DSF 重启 ffmpeg 进程定位
    temp_file: Option<PathBuf>,
    /// CUE 分轨范围 (起始毫秒, 时长毫秒)；seek 时用于叠加基址并以剩余时长限长，
    /// 避免越界到下一轨
    range: Option<(u64, u64)>,
    /// SACD 虚拟轨索引；输出设备重建后按 ISO + 轨号重新装载（不能把 ISO 当音频打开）
    sacd_idx: Option<u32>,
    /// 本链路对应曲目的 ReplayGain 参数；swap/reopen 时按曲目取用，避免沿用上一首。
    gain: Option<(f32, f32)>,
    /// 曲目原生采样率（独占 / Bit-Perfect 判定用；未知为 None）。
    track_rate: Option<u32>,
    /// 源 DSD 1-bit 采样率（0 表示 PCM 源；输出状态展示用）。
    dsd_rate: u32,
    /// DoP 直通源（路径 + 容器信息）；Some 表示当前链路输出 DoP 而不是 PCM。
    dop_source: Option<(PathBuf, super::dsd::DsdInfo)>,
}

impl Playback {
    /// 立即终止播放（sink 停止拉流，ffmpeg 子进程随后退出；Drop 再 kill 兜底）
    fn halt(mut self) {
        self.sink.stop();
        if let Some(child) = self.ffmpeg_child.take() {
            reap_child(child);
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        if let Some(child) = self.ffmpeg_child.take() {
            reap_child(child);
        }
    }
}

/// 结束 ffmpeg 子进程并对回收动作设上限。
///
/// 旧实现 kill 后直接 `wait()`：若 ffmpeg 正卡在磁盘 I/O（大文件/网络盘），
/// 引擎线程会被无限期挂住，期间所有播放命令（暂停/音量/seek/连播判定）
/// 全部排队，前端表现为界面无响应。此处改为最多轮询 50ms，超时即放手
/// 交给 `Drop`/系统回收。
fn reap_child(mut child: Child) {
    let _ = child.kill();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => break,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }
}

/// 把一条已构造好的播放链套上逐样本增益后挂到 sink。
///
/// 增益包装放在最外层（Visualizer/EQ 之后），由 [`FadeGain`] 句柄驱动：
/// 引擎线程更新句柄即可逐样本改变音量，绕开 rodio `set_volume` 的 5ms 阶跃。
fn append_gain<S>(
    sink: &OutputSink,
    chain: S,
    fade_gain: &FadeGain,
    loudness_gain: &LoudnessGain,
) where
    S: rodio::Source<Item = i16> + Send + 'static,
{
    // 内层：响度归一化（常量/低频更新）；外层：淡变包络（逐样本连续）。
    // 两者都是 Source 层 DSP，不经 Sink::set_volume 的 5ms 批处理。
    sink.append(GainSource::new(
        LoudnessGainSource::new(chain, loudness_gain.clone()),
        fade_gain.clone(),
    ));
}

/// 正在淡出的旧曲目
struct FadingOut {
    playback: Playback,
    started: Instant,
    from: f32,
}

/// rodio 引擎本体（非 Send，仅在引擎线程内使用）
struct RodioEngine {
    /// 输出设备流：整个引擎生命周期复用一条（多个 sink 可挂在同一 handle 上），
    /// 避免每次切歌重建输出设备造成的爆音
    stream: Option<rodio::OutputStream>,
    handle: Option<rodio::OutputStreamHandle>,
    /// 用户指定的输出设备名（cpal 0.15 无稳定跨会话 id，用 name 匹配）；
    /// None = 跟随系统默认设备。仅桌面端设置；Android 始终用默认设备。
    output_device: Option<String>,
    /// 输出模式（共享 / 独占）；启动时由 lib.rs 用 player_config.json 覆盖
    output_mode: OutputMode,
    /// DSD 输出模式（PCM / DoP）；启动时由 lib.rs 用 player_config.json 覆盖
    dsd_mode: DsdMode,
    /// DSP 状态镜像（Bit-Perfect 判定用）：EQ / 限制器 / 交叉馈送是否实际参与
    dsp_eq_active: bool,
    dsp_limiter_active: bool,
    dsp_crossfeed_active: bool,
    /// 下一次 play 是否跳过淡入（拖动进度重建链路时使用）
    suppress_fade_in_once: bool,
    /// 下一次 play 是否复用当前独占 sink（拖动进度换源，不重开 WASAPI 客户端）
    reuse_sink_for_seek: bool,
    /// 下一次 play 的显式起播偏移（毫秒）。
    ///
    /// 独占模式不支持原地 seek，只能"重建解码源 + 偏移"。过去借用 `range`
    /// （CUE 分轨的起点/时长）传偏移，起播位置会被写进 `Playback.range`，
    /// 下一次 seek 再按 `range.base + position` 计算 → 偏移翻倍、越界成静音。
    /// 这里用独立字段传一次性偏移，`range` 只承载 CUE 语义。
    pending_start_ms: Option<u64>,
    /// 当前曲目
    current: Option<Playback>,
    /// 切歌时正在淡出的上一曲目
    fading_out: Option<FadingOut>,
    /// 当前曲目淡入起点（播放 / seek 后短暂存在）
    fade_in_started: Option<Instant>,
    volume: f32,
    muted: bool,
    /// 当前曲目路径（ffmpeg 后端 seek 需带 -ss 重启进程）
    current_path: Option<PathBuf>,
    /// 当前曲目的 ReplayGain 参数（输出设备重建后重新装载时复用）
    current_gain: Option<(f32, f32)>,
    /// 当前曲目是否走 ffmpeg 管道（决定 seek 方式）
    current_is_ffmpeg: bool,
    /// 预加载的下一曲链路（sink 暂停待命；SwapToNext 时接管）
    next: Option<Playback>,
    /// 预加载链路对应的路径（play 时据此判断是否复用）
    next_path: Option<PathBuf>,
    /// 当前交叉淡化时长（ms）；SetCrossfade 更新，切歌淡出起点计算使用
    fade_ms: u64,
    /// 当前交叉淡化曲线编号（0 等功率 / 1 等幅 / 2 快速）
    fade_curve: u8,
    /// 自动连播本次切换是否为无间隙（曲末置位，tick 后自动清除）
    gapless_active: bool,
    /// 音量归一化 ReplayGain 开关（默认开启，与设置默认一致）
    replaygain_enabled: bool,
    /// 目标综合响度（LUFS）；扫描结果以 -14 LUFS 为参考存储，播放时按差值换算
    target_lufs: f32,
    /// 当前播放倍速（1.0 = 原速；新建/接管链路时下发到 sink）
    rate: f32,
    /// 是否处于用户暂停态（seek 时据此决定是否恢复出声，避免"暂停中拖进度条却开始播放"）
    paused: bool,
    /// 实验室均衡器处理器（**与所有音源共享**）。
    ///
    /// `PcmStreamSource` / `EqSource` 各持一份 `Arc` 引用，故 `set_eq` 更新它即可
    /// 让**正在播放**的曲目立即生效；滤波器状态不重置、系数走插值，不会爆音。
    /// 旧实现是每轨独占一份 `EqProcessor`，改动只能等下一首装载时生效。
    eq: Arc<Mutex<EqProcessor>>,
    /// 实验室·音频可视化处理器（与所有音源共享，按帧算频谱）。仅在可视化开启时
    /// 由 `AnalyserSource` 喂样，关闭时为空转 pass-through，对输出零影响。
    viz_proc: Arc<Mutex<AnalyserProcessor>>,
    /// 当前曲目的自适应签名（切歌时结算学习用）
    current_signature: Option<crate::player::adaptive::TrackSignature>,
}

impl RodioEngine {
    fn new() -> Self {
        // 尽早打开输出设备；失败（如无音频设备）则延迟到首次 play 重试
        let (stream, handle) = match rodio::OutputStream::try_default() {
            Ok((stream, handle)) => (Some(stream), Some(handle)),
            Err(_) => (None, None),
        };
        Self {
            stream,
            handle,
            output_device: None,
            output_mode: OutputMode::Shared,
            dsd_mode: DsdMode::Pcm,
            dsp_eq_active: false,
            // 限制器默认开启（与 LimiterConfig::default().enabled 一致）
            dsp_limiter_active: true,
            dsp_crossfeed_active: false,
            suppress_fade_in_once: false,
            reuse_sink_for_seek: false,
            pending_start_ms: None,
            current: None,
            fading_out: None,
            fade_in_started: None,
            volume: 1.0,
            muted: false,
            current_path: None,
            current_gain: None,
            current_is_ffmpeg: false,
            next: None,
            next_path: None,
            fade_ms: 1000,
            fade_curve: 0,
            gapless_active: false,
            replaygain_enabled: true,
            target_lufs: crate::replaygain::TARGET_LUFS,
            rate: 1.0,
            paused: false,
            // 配置源：初始为默认（关闭）配置，启动时由 lib.rs 用 config.json 覆盖。
            // 实际逐样本处理由每条播放链自己的 EqProcessor 完成，这里仅作配置入口。
            eq: {
                let eq = Arc::new(Mutex::new(EqProcessor::new(
                    44100,
                    2,
                    &EqConfig::default(),
                )));
                register_eq_instance(&eq);
                eq
            },
            // 可视化处理器：关闭时不被喂样，为空转 pass-through
            viz_proc: Arc::new(Mutex::new(AnalyserProcessor::new())),
            current_signature: None,
        }
    }

    /// 由 ReplayGain 标签/LUFS 分析结果计算本曲目响度 DSP 倍率（用户音量之外）。
    ///
    /// 曲库持久化的 gain_db 以 `TARGET_LUFS` 为参考；用户改目标响度时无需重扫，
    /// 直接按 `target_lufs - TARGET_LUFS` 平移即可。
    ///
    /// **峰值保护不在这里做**：音乐采样峰值普遍在 -0.1 ~ -1 dBFS，若按
    /// `1/peak` 硬压，+6dB 级别的归一化增益会被压回 +0.1 ~ +1dB，归一化形同失效
    /// （车机上表现为"某些曲目几乎听不到"）。削波改由 `LoudnessGainSource`
    /// 的逐样本峰值限幅承担：先给足响度增益，只在真正越界的那几个采样上瞬时压低。
    fn gain_scale_for(&self, gain: Option<(f32, f32)>) -> f32 {
        if !self.replaygain_enabled {
            return 1.0;
        }
        // 峰值（第二项）不再参与增益计算，仅保留在数据结构中供展示/调试
        let Some((base_gain_db, _peak)) = gain else {
            return 1.0;
        };
        let db = (base_gain_db + (self.target_lufs - crate::replaygain::TARGET_LUFS))
            .clamp(MIN_LOUDNESS_GAIN_DB, MAX_LOUDNESS_GAIN_DB);
        10.0_f32.powf(db / 20.0)
    }

    /// 用户音量 / 静音常量层；响度 DSP 已在 Source 层逐样本应用，二者正交。
    fn target_volume(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    /// 立即把当前 sink 设到目标音量（音量 / 静音变更时调用）
    fn apply_volume(&self) {
        if let Some(playback) = &self.current {
            playback.sink.set_volume(self.target_volume());
        }
    }

    /// 目标 LUFS 或归一化开关变化后，实时更新当前曲目的样本级响度增益。
    fn apply_loudness_gain(&self) {
        let Some(playback) = &self.current else { return };
        // 目标 LUFS / 归一化开关变化不要瞬间跳音量（车机上尤其明显），
        // 用 Source 层 200ms 斜坡平滑到新增益；峰值限幅仍在 LoudnessGainSource 内。
        playback
            .loudness_gain
            .ramp_to(self.gain_scale_for(self.current_gain));
    }

    /// 是否有淡入 / 淡出正在进行（引擎线程据此在 5ms / 20ms 步进间切换）
    fn fading_active(&self) -> bool {
        self.fade_in_started.is_some() || self.fading_out.is_some()
    }

    /// 完全空闲：没有播放链路、没有淡变、没有待命的连播预加载。
    /// 此时 tick_fades 无副作用，引擎线程可安全降频。
    fn is_idle(&self) -> bool {
        // 暂停时 current 仍在（供恢复播放），但 sink 已暂停、tick_fades 无副作用；
        // 若不算空闲，引擎线程在整段待机里仍以 20ms/次（50Hz）空转唤醒，
        // 是移动端待机耗电的主要来源。恢复播放由 EngineCommand 立即唤醒 rx。
        (self.current.is_none() || self.paused) && !self.fading_active()
    }

    /// smoothstep 缓动，避免线性渐变在端点处可闻的台阶感
    fn ease(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// 渐变驱动（每 ~10ms）：新旧曲目**同时发声、重叠交叉淡化**。
    ///
    /// 切歌时旧曲转入 `fading_out`（fade_gain 从当前值 from 平滑降到 0），
    /// 新曲 `current` 的 fade_gain 同时从 0 升到 1，两条链在同一段时间里叠加。
    /// 采用等功率曲线（cos/sin）：old=from·cos(t·π/2)，new=sin(t·π/2)，
    /// 使重叠中段的合成响度与两端一致（等幅 ease 叠加会有约 -3dB 凹陷）。
    ///
    /// 关键：渐变不通过 `sink.set_volume()`——后者经 rodio `periodic_access(5ms)`
    /// 批处理，音量以 5ms 台阶跳变，在车机上表现为"刺啦刺啦"噪声。这里改为更新
    /// 播放链最外层 `GainSource` 的 `FadeGain` 句柄：音频回调逐样本读取并相乘，
    /// 包络是样本级连续的。多 Sink 混音本身不产生白噪（白噪只来自解码错位），
    /// 每条链都经 `convert_to_device_rate()` 在**生产者线程**内对齐设备采样率/声道，
    /// 环形里始终是设备采样率的立体声 i16，rodio 不再做实时重采样，可安全叠加。
    /// `fade_duration_ms` 为当前生效的淡化时长；0 时关闭淡化。
    fn tick_fades(&mut self, fade_duration_ms: u64) {
        // gapless 切换：本次自动连播跳过淡化，下一 tick 立即拉满新曲增益。
        // 置位只消费一次，手动切歌不受影响。
        if self.gapless_active {
            self.gapless_active = false;
            self.tick_fades(0);
            return;
        }
        let fade_ms = if fade_duration_ms > 0 {
            fade_duration_ms
        } else {
            // 关闭淡入淡出：旧曲立即回收，新曲 fade_gain 直接拉满
            if let Some(done) = self.fading_out.take() {
                done.playback.halt();
            }
            if self.fade_in_started.take().is_some() || self.current.is_some() {
                if let Some(playback) = &self.current {
                    playback.fade_gain.set(1.0);
                }
            }
            return;
        };

        // 重叠交叉淡化：旧曲淡出与新曲淡入共用同一个 t，同时进行。
        if let Some(fading) = &self.fading_out {
            let t = (fading.started.elapsed().as_millis() as f32 / fade_ms as f32).clamp(0.0, 1.0);
            let (out_gain, in_gain) =
                crate::player::fade_gain::crossfade_gains_curve(t, fading.from, self.fade_curve);
            // 目标值每 10ms 更新一次；ramp_to 让音频回调在两次 tick 之间逐样本插值，
            // 消除 10ms 台阶（车机上的 100Hz 增益调制噪声）。
            fading.playback.fade_gain.ramp_to(out_gain, 14);
            if let Some(playback) = &self.current {
                playback.fade_gain.ramp_to(in_gain, 14);
            }
            if t >= 1.0 {
                if let Some(done) = self.fading_out.take() {
                    done.playback.halt();
                }
                // 不调用 set(1.0)：上面 ramp_to(in_gain=1) 已在收尾，
                // 立即 set 会取消斜坡并从 ~0.95 跳到 1.0，产生可闻的爆音。
                // 让斜坡自然走完；下一个非淡变 tick 的 set(1.0) 已是幂等。
                // 淡变已完整覆盖新曲淡入，清除独立的纯淡入状态
                self.fade_in_started = None;
            }
            return;
        }

        // 无旧曲时的纯淡入（首次播放 / seek 后重建源）：0 -> 1。
        // 不沿用交叉淡化时长（用户可设 3~5s）：否则启动续播听起来就是「等了几秒才出声」。
        if let Some(started) = self.fade_in_started {
            let fade_in_ms = fade_ms.min(FIRST_PLAY_FADE_IN_MS);
            let t = (started.elapsed().as_millis() as f32 / fade_in_ms as f32).clamp(0.0, 1.0);
            if let Some(playback) = &self.current {
                playback.fade_gain.ramp_to(Self::ease(t), 14);
            }
            if t >= 1.0 {
                // 同上：让 ramp_to 的斜坡走完，不用 set 打断。
                self.fade_in_started = None;
            }
        }
    }

    /// 按用户指定设备名打开输出流；找不到 / 打开失败时回退系统默认设备。
    /// 返回 (流, 句柄, 实际打开的设备名)——名字供切设备命令回传真实生效设备。
    /// cpal 0.15 没有跨会话稳定的设备 id，因此以设备名匹配（重名取第一个）。
    ///
    /// Android 友好重试（AAudio 启动延迟）：
    /// 车机冷启动后 AAudio 输出路由可能需要几百 ms 甚至数秒才就绪。
    /// 硬编码 10 次 × 300ms 重试窗口覆盖绝大多数车载系统；桌面平台走单次快检。
    /// 不在 Android 上无限轮询——怕无限重试让启动卡住，但 3s 足够。
    const STREAM_OPEN_MAX_RETRIES: u32 = 10;
    const STREAM_OPEN_RETRY_MS: u64 = 300;

    fn open_stream_for_device(device_name: Option<&str>) -> AppResult<(rodio::OutputStream, rodio::OutputStreamHandle, Option<String>)> {
        if let Some(name) = device_name {
            if let Ok(devices) = rodio::cpal::default_host().output_devices() {
                for device in devices {
                    if device.name().map(|n| n == name).unwrap_or(false) {
                        // 指定设备也加重试（Android 蓝牙/USB 路由切换时也需要）
                        if let Ok(pair) = Self::open_stream_with_retry(
                            || rodio::OutputStream::try_from_device(&device).map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>),
                        ) {
                            return Ok((pair.0, pair.1, Some(name.to_string())));
                        }
                    }
                }
            }
            // 指定设备不可用（被拔掉 / 改名 / 驱动重置）→ 回退默认设备，并回报真实名字
        }
        let pair = Self::open_stream_with_retry(
            || rodio::OutputStream::try_default().map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>),
        )
        .map_err(|e| AppError::Player(format!("无法创建音频输出设备（已重试 {} 次）: {}", Self::STREAM_OPEN_MAX_RETRIES, e)))?;
        let actual = rodio::cpal::default_host()
            .default_output_device()
            .and_then(|d| d.name().ok());
        Ok((pair.0, pair.1, actual))
    }

    /// Android 友好的 OutputStream 打开重试包装。
    /// 桌面平台只试一次（快失败）；Android 平台做有界重试（车机 AAudio 启动延迟）。
    fn open_stream_with_retry<F>(open: F) -> Result<(rodio::OutputStream, rodio::OutputStreamHandle), Box<dyn std::error::Error + Send + Sync>>
    where
        F: Fn() -> Result<(rodio::OutputStream, rodio::OutputStreamHandle), Box<dyn std::error::Error + Send + Sync>>,
    {
        let mut last_err: Option<Box<dyn std::error::Error + Send + Sync>> = None;
        let is_android = cfg!(target_os = "android");
        let max_attempts = if is_android { Self::STREAM_OPEN_MAX_RETRIES } else { 1 };
        for attempt in 1..=max_attempts {
            match open() {
                Ok(pair) => {
                    if is_android && attempt > 1 {
                        crate::player::trace::log(format!(
                            "[stream] OutputStream opened on attempt {} of {}",
                            attempt, max_attempts,
                        ));
                    }
                    return Ok(pair);
                }
                Err(e) => {
                    last_err = Some(e);
                    if is_android && attempt < max_attempts {
                        crate::player::trace::log(format!(
                            "[stream] OutputStream open failed (attempt {}/{}), retrying in {}ms",
                            attempt, max_attempts, Self::STREAM_OPEN_RETRY_MS,
                        ));
                        std::thread::sleep(std::time::Duration::from_millis(Self::STREAM_OPEN_RETRY_MS));
                    }
                }
            }
        }
        Err(last_err.expect("max_attempts >= 1"))
    }

    /// 确保输出设备可用（首次播放或启动时无设备的延迟重试）
    fn ensure_stream(&mut self) -> AppResult<&rodio::OutputStreamHandle> {
        if self.handle.is_none() {
            // 重建输出流后设备默认配置可能变化：清缓存让下一次查询重新读取
            crate::player::decode_ring::invalidate_device_rate_cache();
            let (stream, handle, actual) =
                match Self::open_stream_for_device(self.output_device.as_deref()) {
                    Ok(opened) => opened,
                    Err(e) => {
                        crate::player::trace::log(format!("[stream] 打开输出流失败: {e}"));
                        return Err(e);
                    }
                };
            crate::player::trace::log(format!(
                "[stream] 输出流已打开（device={}）",
                actual.as_deref().unwrap_or("default")
            ));
            self.stream = Some(stream);
            self.handle = Some(handle);
            // 指定设备打不开而回退默认时，同步修正记忆的设备名，
            // 避免 UI 显示已失效名字、下次切换再报「输出设备不存在」
            if self.output_device.is_some() {
                self.output_device = actual;
            }
        }
        self.handle
            .as_ref()
            .ok_or_else(|| AppError::Player("音频输出设备不可用".into()))
    }

    /// 设置输出设备并重建输出流（沿用 reopen_stream 的完整停/建/恢复流程）。
    /// 返回实际生效的设备名（指定设备不可用时为回退后的默认设备名）。
    fn set_output_device(&mut self, device: Option<String>, position_ms: u64) -> AppResult<Option<String>> {
        self.output_device = device;
        // 不在这里提前丢弃流：reopen_stream 会先 halt 所有 Sink 再丢流并重建，
        // 顺序颠倒会让旧混音器持有悬空句柄（见 reopen_stream 的注释）。
        self.reopen_stream(position_ms)?;
        let effective = self.output_device.clone().or_else(|| {
            rodio::cpal::default_host()
                .default_output_device()
                .and_then(|d| d.name().ok())
        });
        Ok(effective)
    }

    /// 结算上一首的自适应学习：本曲播放期间若观测到降级（档位 < High），
    /// 把「签名 → 实际档位」写回规则表；否则累计 clean_streak 供恢复试探。
    fn settle_adaptive_learning(&mut self) {
        use crate::player::adaptive as adaptive;
        use crate::player::performance as perf;
        if let Some(sig) = self.current_signature.take() {
            let observed = perf::take_track_min_tier();
            if observed != crate::player::performance::PerformanceTier::High {
                adaptive::observe_degradation(&sig, observed);
                adaptive::save();
            } else {
                adaptive::observe_clean(&sig);
                // 试探中的曲目若全程无降级，确认升档
                adaptive::confirm_probe(&sig);
            }
        }
    }

    /// 读取曲目原生采样率（独占输出据此协商，保证不做重采样）。
    ///
    /// CUE 分轨与 SACD 虚拟轨的采样率来自镜像文件，lofty 读不到时返回 None，
    /// 由独占初始化按设备原生采样率协商（此时不宣称 bit-perfect）。
    fn track_sample_rate(path: &Path) -> Option<u32> {
        use lofty::file::AudioFile;
        let file = lofty::read_from_path(path).ok()?;
        file.properties().sample_rate().filter(|r| *r > 0)
    }

    /// DoP 需要可直接读取字节的 DSD 容器。SACD 虚拟轨先导出单轨 DSF/DFF，
    /// DSF/DFF 文件本身则直接使用原路径。非双声道 / 无法探测时返回 None（回退 PCM）。
    fn dop_source(path: &Path, sacd_idx: Option<u32>) -> Option<(PathBuf, super::dsd::DsdInfo)> {
        let source = if let Some(idx) = sacd_idx {
            export_sacd_dsf_native(path, idx).ok()?
        } else {
            path.to_path_buf()
        };
        let info = super::dsd::probe(&source)?;
        if info.channels != 2 || info.pcm_rate() == 0 {
            return None;
        }
        Some((source, info))
    }

    /// 创建一个播放端：独占模式优先 WASAPI 独占，失败回退共享。
    ///
    /// 独占只在「无变速」时使用（变速需要动态重采样，会破坏 bit-perfect）。
    fn make_sink(&mut self, track_rate: Option<u32>) -> AppResult<OutputSink> {
        if self.output_mode.is_exclusive() && (self.rate - 1.0).abs() < f32::EPSILON {
            // 刚释放共享流时端点可能尚未完全交还，立即抢独占会拿到
            // AUDCLNT_E_DEVICE_IN_USE；留一点时间给驱动回收。
            if self.stream.is_some() || self.handle.is_some() {
                self.handle = None;
                self.stream = None;
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            // 启动期已预打开的独占客户端（暂停态）：直接接管，省去设备初始化等待。
            // 采样率不匹配 / 已失效时 take 会丢弃并返回 None，走下面的正常打开流程。
            if let Some(pre) = super::exclusive_sink::take_prewarmed(track_rate.unwrap_or(0)) {
                let sink = OutputSink::exclusive(pre);
                sink.play();
                return Ok(sink);
            }
            match ExclusiveSink::open(track_rate.unwrap_or(0)) {
                Ok(sink) => return Ok(OutputSink::exclusive(Arc::new(sink))),
                Err(e) => {
                    append_engine_log(&format!("独占输出初始化失败，回退共享输出: {e}"));
                    output_status_mod::set(OutputStatus {
                        requested_mode: OutputMode::Exclusive.as_str().to_string(),
                        active_mode: OutputMode::Shared.as_str().to_string(),
                        sample_rate: 0,
                        bits_per_sample: 0,
                        channels: 0,
                        bit_perfect: false,
                        reason: format!("独占初始化失败，已回退共享：{e}"),
                        frames_written: 0,
                        dsd_supported: crate::player::platform_backend::dop_supported(),
                        device: String::new(),
                        dsd_rate: 0,
                        dop: false,
                    });
                }
            }
        }
        let handle = self.ensure_stream()?.clone();
        let sink = rodio::Sink::try_new(&handle)
            .map_err(|e| AppError::Player(format!("无法创建音频 sink: {}", e)))?;
        Ok(OutputSink::shared(sink))
    }

    /// 为 DoP 打开 WASAPI 独占端：不复用预热端点（那是一条 16-bit PCM 链），
    /// 且必须按 DSD 对应的 DoP 采样率协商，避免静默重采样破坏标记字节。
    fn make_dop_sink(&mut self, dop_rate: u32) -> Result<OutputSink, String> {
        if self.stream.is_some() || self.handle.is_some() {
            self.handle = None;
            self.stream = None;
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        super::exclusive_sink::discard_prewarmed();
        let sink = ExclusiveSink::open_dop(dop_rate)?;
        Ok(OutputSink::exclusive(Arc::new(sink)))
    }

    /// 重建输出链路（切换输出模式用）：先停当前链路，再按新模式重载当前位置。
    fn set_output_mode(&mut self, mode: OutputMode, position_ms: u64) -> AppResult<()> {
        if self.output_mode == mode {
            return Ok(());
        }
        self.output_mode = mode;
        if !mode.is_exclusive() {
            // 回到共享：清除独占采样率覆盖，否则环形仍按旧独占率重采样。
            crate::player::decode_ring::set_output_rate_override(None);
            // 释放启动期预热的独占端点，立即把设备交还系统混音器。
            super::exclusive_sink::discard_prewarmed();
        }
        self.reopen_stream(position_ms)?;
        Ok(())
    }

    fn set_dsd_mode(&mut self, mode: DsdMode) {
        self.dsd_mode = mode;
    }

    /// 把本次播放链路的实际输出参数写入全局快照（供前端展示 / Bit-Perfect 判定）。
    fn publish_output_status(
        &self,
        sink: &OutputSink,
        gain_scale: f32,
        track_rate: Option<u32>,
        dsd_rate: u32,
        dop: bool,
    ) {
        let requested = if dop {
            OutputMode::Exclusive
        } else {
            self.output_mode
        };

        let (rate, bits, channels) = match sink.exclusive_format() {
            Some(f) => (f.sample_rate, f.bits_per_sample, f.channels),
            None => match crate::player::decode_ring::device_output_format() {
                Some((rate, bits, channels)) => (rate, bits, channels),
                None => (0, 0, 0),
            },
        };

        // Bit-Perfect：独占生效 + 全链路无 DSP + 音量 100% + 无重采样。
        // DoP 不经过样本级 DSP / 音量 / 重采样，按「DSD 数据原样送达」判定。
        let mut reason = String::new();
        let mut bit_perfect = true;
        if dop {
            bit_perfect = (self.rate - 1.0).abs() <= f32::EPSILON;
        } else if !sink.is_exclusive() {
            bit_perfect = false;
            reason = "共享混音输出（系统混音器会重采样/混合）".to_string();
        } else if self.dsp_eq_active {
            bit_perfect = false;
            reason = "均衡器已启用".to_string();
        } else if self.dsp_crossfeed_active {
            bit_perfect = false;
            reason = "交叉馈送已启用".to_string();
        } else if self.dsp_limiter_active {
            bit_perfect = false;
            reason = "真峰值限制器已启用".to_string();
        } else if (gain_scale - 1.0).abs() > 1e-6 {
            bit_perfect = false;
            reason = "音量归一化改变了增益".to_string();
        } else if (self.volume - 1.0).abs() > 1e-6 || self.muted {
            bit_perfect = false;
            reason = "用户音量不是 100%".to_string();
        } else if (self.rate - 1.0).abs() > 1e-6 {
            bit_perfect = false;
            reason = "播放倍速不是 1.0".to_string();
        } else if let Some(track) = track_rate {
            if track > 0 && track != rate {
                bit_perfect = false;
                reason = format!("采样率被重采样：{track} → {rate} Hz");
            }
        }

        output_status_mod::set(OutputStatus {
            requested_mode: requested.as_str().to_string(),
            active_mode: if sink.is_exclusive() {
                OutputMode::Exclusive.as_str().to_string()
            } else {
                OutputMode::Shared.as_str().to_string()
            },
            sample_rate: rate,
            bits_per_sample: bits,
            channels,
            bit_perfect,
            reason,
            frames_written: 0,
            dsd_supported: crate::player::platform_backend::dop_supported(),
            device: String::new(),
            dsd_rate,
            dop,
        });
    }

    fn play(
        &mut self,
        path: &std::path::Path,
        gain: Option<(f32, f32)>,
        range: Option<(f64, f64)>,
        sacd_track_index: Option<u32>,
    ) -> AppResult<()> {
        // 新曲目起播即脱离暂停态（避免上首暂停态残留导致 seek 不出声）
        self.paused = false;
        // 显式起播偏移（独占拖动进度 / ffmpeg 断点续播）：一次性消费，
        // 只影响本次解码源的起点，不写入 Playback.range。
        let explicit_start_ms = self.pending_start_ms.take().unwrap_or(0);

        // 自适应降级：先结算上一首（把观测到的最低档位写回规则），
        // 再按本曲目参数预判起始档位——避免每次启动都「效果优先→降级」试错。
        self.settle_adaptive_learning();
        let sig = adaptive_signature_for_path(path);
        let predicted = crate::player::adaptive::predict_tier(&sig);
        crate::player::performance::set_predicted_floor(predicted);
        self.current_signature = Some(sig);
        // Linux：还原非 UTF-8 文件名的容错编码路径（合法路径零成本直连），
        // 保证 NTFS 上的这类曲目可被打开、解码、播放（含后续 ffmpeg 管道）。
        #[cfg(target_os = "linux")]
        let resolved = crate::library::scan_linux::resolve_path_str(&path.to_string_lossy());
        #[cfg(target_os = "linux")]
        let path: &std::path::Path = &resolved;
        let track_rate = Self::track_sample_rate(path);
        let dsd_rate = super::dsd::probe(path)
            .map(|info| info.dsd_rate)
            .or_else(|| track_rate.filter(|rate| *rate >= 2_822_400))
            .unwrap_or(0);
        let mut dop_source = if self.dsd_mode.is_dop() && (self.rate - 1.0).abs() < f32::EPSILON {
            Self::dop_source(path, sacd_track_index)
        } else {
            None
        };
        let want_dop = dop_source.is_some();
        let gain_scale = self.gain_scale_for(gain);
        let loudness_gain = LoudnessGain::new(gain_scale);

        // 预加载链路与本曲目一致时直接无缝接管（复用已解码的下一曲）
        // DoP 不做预加载（同一时刻只有一条独占设备），独占模式下也没有预加载链路。
        // 必须同时判 next.is_some()：此前只比 next_path，一旦预加载链路已被
        // swap/stop 取走而 next_path 残留，这里会误判为"可接管"而 swap 失败。
        if !want_dop && self.next.is_some() && self.next_path.as_deref() == Some(path) {
            return self.swap_to_next();
        }
        // 路径不一致：预加载链路已无用，立即回收
        if let Some(stale) = self.next.take() {
            stale.halt();
        }
        self.next_path = None;

        // 独占模式：同一时刻只能有一条链路持有设备，且不能做交叉淡化，
        // 否则新旧两条独占客户端会争抢设备（后者打开失败会被误判为回退共享）。
        // 拖动进度 / 同专辑切歌：复用已打开的独占设备，只换解码源——新解码源先预热，
        // 攒够数据后原子换环，旧曲一直出声到切换点（渲染线程再做 30ms 等功率淡化）。
        // 旧 Playback 在此 drop（只回收 ffmpeg 子进程），sink 由 Arc 持有继续存活。
        let reuse_sink = std::mem::take(&mut self.reuse_sink_for_seek);
        let mut reused_sink: Option<Arc<OutputSink>> = None;
        if want_dop {
            // DoP 必须独占设备：不能复用 PCM 独占端，也不能让旧链路继续重叠出声。
            if let Some(older) = self.fading_out.take() {
                older.playback.halt();
            }
            if let Some(old) = self.current.take() {
                old.halt();
            }
        } else if self.output_mode.is_exclusive() {
            if let Some(older) = self.fading_out.take() {
                older.playback.halt();
            }
            if let Some(old) = self.current.take() {
                // 拖动进度必然同曲同率；切歌只有新曲采样率与设备协商值一致时才复用，
                // 否则重开客户端按新采样率独占（静默重采样会破坏 bit-perfect）。
                let rate_ok = old
                    .sink
                    .exclusive_format()
                    .map_or(false, |f| match track_rate {
                        Some(r) if r > 0 => r == f.sample_rate,
                        _ => true,
                    });
                if reuse_sink || rate_ok {
                    reused_sink = Some(old.sink.clone());
                } else {
                    old.halt();
                }
            }
        } else if let Some(old) = self.current.take() {
            // 旧曲目转入淡出链路：起点取其 fade_gain 当前包络值（0..1），
            // 之后由 tick_fades 逐样本平滑降到 0；淡入中途切歌也不会音量跳变。
            let from = old.fade_gain.get();
            // 同一时刻只保留一条淡出链路：更早的旧链路立即回收
            if let Some(older) = self.fading_out.take() {
                older.playback.halt();
            }
            self.fading_out = Some(FadingOut {
                playback: old,
                started: Instant::now(),
                from,
            });
        }
        self.fade_in_started = None;

        let reused_device = reused_sink.is_some();
        let mut dop_active = false;
        let sink = match reused_sink {
            Some(existing) => {
                // 预热换源：旧环继续出声，等新解码源攒够缓冲再原子切换
                existing.request_seamless_swap();
                existing
            }
            None => {
                if let Some((_, info)) = dop_source.as_ref() {
                    match self.make_dop_sink(info.pcm_rate()) {
                        Ok(sink) => {
                            dop_active = true;
                            Arc::new(sink)
                        }
                        Err(e) => {
                            append_engine_log(&format!("DoP 输出初始化失败，回退 PCM: {e}"));
                            dop_source = None;
                            Arc::new(self.make_sink(track_rate)?)
                        }
                    }
                } else {
                    Arc::new(self.make_sink(track_rate)?)
                }
            }
        };
        // 逐样本淡变增益：新链路从静默开始，由 tick_fades 平滑推到目标音量。
        // 增益下移到 Source 层（GainSource 逐样本读取），避免 rodio set_volume 的 5ms 阶跃。
        // 复用设备（拖动 / 同率切歌）：音频本已连续输出，接缝由"预热换环 + 渲染端等功率
        // 淡化"保证，这里必须直接满增益——否则 1s 淡入会被听成"静音后慢慢恢复"。
        // 复用旧设备时清掉其上可能残留的暂停态：暂停中直接切歌，新曲应当立即播放
        // （play_once 成功后状态机就是 Playing；否则会出现"界面在播、实际无声"）。
        if reused_device {
            self.suppress_fade_in_once = true;
            sink.play();
        }
        let fade_gain = FadeGain::new(0.0);
        // 拖动进度 / 重建独占链路后直接满音量起播：此时音频本就在中途，
        // 再做淡入会表现为"静音后慢慢恢复"，听感不连续。
        if self.suppress_fade_in_once {
            fade_gain.set(1.0);
            self.suppress_fade_in_once = false;
        }

        let start_ms = range.map(|(s, _)| (s * 1000.0) as u64).unwrap_or(0) + explicit_start_ms;
        let stored_range = range
            .map(|(s, d)| ((s * 1000.0) as u64, if d > 0.0 { (d * 1000.0) as u64 } else { 0 }));
        let duration_ms = range
            .and_then(|(_, d)| if d > 0.0 { Some((d * 1000.0) as u64) } else { None });

        // 解码源路由：
        // - SACD 轨：导出临时 DSF 后走 ffmpeg 管道（每轨独立 DSF，无需 seek）；
        // - 非原生格式，或 CUE 分轨（range 有值，需从偏移处起播并限定时长）：走 ffmpeg
        //   的输入 seek（-ss 位于 -i 前）——起点/时长确定，规避 rodio try_seek 的竞态/卡死；
        // - 其余整曲（无区间）：rodio 原生解码，低延迟直连。
        //
        // Android：整条链路改由内置 symphonia 解码器提供（player::builtin），
        // 无子进程、无外部可执行文件，桌面分支完全不参与编译。
        #[cfg(all(target_os = "android", feature = "ffmpeg-decode"))]
        let (ffmpeg_child, temp_file): (Option<Child>, Option<PathBuf>) = {
            // SACD 虚拟轨解包为单轨 DSF（temp_file 供 seek 直接定位），
            // CUE 分轨用容器级偏移 + 限长；详见 resolve_native_source。
            let (source_path, temp, seek_ms, limit_ms) =
                resolve_native_source(path, start_ms, duration_ms, sacd_track_index)?;
            let source = open_android_source(
                &source_path,
                seek_ms,
                limit_ms,
                sacd_track_index.is_some(),
            )?;
            // 解码/播放解耦：ffmpeg 解码移到独立生产者线程，音频线程只从环形取样本，
            // 避免 APE / DSD 等重解码在音频回调内同步执行造成欠载卡顿（车机核心问题）。
            let rate = rodio::Source::sample_rate(&source);
            let channels = rodio::Source::channels(&source);
            let dur = rodio::Source::total_duration(&source);
            crate::player::trace::log(format!(
                "[decode] play 打开 {} (seek={}ms limit={:?}ms) rate={} ch={} dur={:?}ms",
                source_path.display(),
                seek_ms,
                limit_ms,
                rate,
                channels,
                dur.map(|d| d.as_millis())
            ));
            note_decoded_source(&source, rate != 44_100 && rate != 48_000);
            let bridged = crate::player::decode_ring::RingBridgeSource::spawn(
                source, channels, rate, dur,
            );
            append_gain(&sink, AnalyserSource::new(EqSource::new(bridged, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
            (None, temp)
        };

        #[cfg(all(target_os = "android", not(feature = "ffmpeg-decode")))]
        let (ffmpeg_child, temp_file): (Option<Child>, Option<PathBuf>) = {
            if let Some(idx) = sacd_track_index {
                return Err(crate::player::builtin::sacd_error(
                    crate::player::builtin::SACD_DECODER_UNAVAILABLE,
                    format!("SACD 分轨 {idx} 需要进程内 FFmpeg，当前构建未启用 ffmpeg-decode"),
                ));
            }
            // 纵深防御：正常路径由 handle::track_needs_compat 改道前端兼容层，
            // 但播放 / seek 重建等入口若绕过该判定，也绝不能把压缩流按 PCM 播放成白噪。
            if crate::player::builtin::needs_compat_container(path) {
                return Err(AppError::Player(
                    crate::player::builtin::DECODE_UNSUPPORTED.into(),
                ));
            }
            let source = crate::player::builtin::BuiltinSource::open(path, start_ms, duration_ms)?;
            note_decoded_source(&source, false);
            append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
            (None, None)
        };

        #[cfg(all(not(target_os = "android"), feature = "ffmpeg-decode"))]
        let (ffmpeg_child, temp_file): (Option<Child>, Option<PathBuf>) =
            if let Some(idx) = sacd_track_index {
                let (child, source, temp) = spawn_sacd_decoder(path, idx, &self.eq)?;
                note_decoded_source(&source, true);
                // SACD/DSD 的 FfmpegSource 链路此前漏挂 EQSource：同一设置对 FLAC 生效、对 DSF 无效。
                append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                (child, Some(temp))
            } else if !is_native_format(path) || range.is_some() || explicit_start_ms > 0 {
                // 屏蔽外部 ffmpeg CLI：非原生格式改走进程内自编译 ffmpeg（FfmpegSource）
                let source = crate::player::ffmpeg_decoder::FfmpegSource::open(&path, start_ms, duration_ms)?;
                // 与 Android 分支一致：解码放独立生产者线程，避免阻塞音频回调。
                let rate = rodio::Source::sample_rate(&source);
                let channels = rodio::Source::channels(&source);
                let dur = rodio::Source::total_duration(&source);
                // 独占泵线程本身就是独立生产者，**不能再套 RingBridgeSource**：
                // 桥接源在自身环形暂时为空时会补 0（对实时回调是静音兜底），而独占泵
                // 消费速度远超实时，会在几毫秒内把补零写满整个环形 —— 拖动进度 / 切歌
                // 后听到的长达数秒"静音"正是这样产生的。直连解码源后，泵只搬运真实
                // 样本，换源预热（pre_decode_ready）也只在真实音频就绪时才返回。
                if sink.is_exclusive() {
                    append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                } else {
                    let bridged = crate::player::decode_ring::RingBridgeSource::spawn(
                        source, channels, rate, dur,
                    );
                    // 进程内 ffmpeg 链路与主链一致挂 EQSource：限制器挂在 EQ 处理器末尾，
                    // 漏挂会让 APE / 多声道 / CUE 分轨绕过整套 DSP（含真峰值保护）。
                    append_gain(&sink, AnalyserSource::new(EqSource::new(bridged, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                }
                (None, None)
            } else {
                // 原生格式整曲也走 FfmpegSource + RingBridgeSource 独立生产者线程。
                // 绝不在音频回调里用 rodio::Decoder 同步解码：病态文件在回调线程内
                // 卡住会冻结整个音频线程，进而拖死引擎主循环（sink.empty / tick_fades
                // 都依赖音频线程），表现为所有命令 20s 超时、界面无响应（日志中
                // swap_to_next 后卡死即此模式）。解码卡住只影响可丢弃的生产线程。
                let source = crate::player::ffmpeg_decoder::FfmpegSource::open(
                    &path, start_ms, duration_ms,
                )?;
                let rate = rodio::Source::sample_rate(&source);
                let channels = rodio::Source::channels(&source);
                let dur = rodio::Source::total_duration(&source);
                if sink.is_exclusive() {
                    append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                } else {
                    let bridged = crate::player::decode_ring::RingBridgeSource::spawn(
                        source, channels, rate, dur,
                    );
                    append_gain(&sink, AnalyserSource::new(EqSource::new(bridged, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                }
                (None, None)
            };

        #[cfg(all(not(target_os = "android"), not(feature = "ffmpeg-decode")))]
        let (ffmpeg_child, temp_file): (Option<Child>, Option<PathBuf>) =
            if let Some(idx) = sacd_track_index {
                let (child, source, temp) = spawn_sacd_decoder(path, idx, &self.eq)?;
                note_decoded_source(&source, true);
                // SACD/DSD 的 FfmpegSource 链路此前漏挂 EQSource：同一设置对 FLAC 生效、对 DSF 无效。
                append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                (child, Some(temp))
            } else if !is_native_format(path) || range.is_some() || explicit_start_ms > 0 {
                let (child, source) =
                    spawn_ffmpeg_decoder(path, start_ms, duration_ms, &self.eq)?;
                note_decoded_source(&source, true);
                append_gain(&sink, AnalyserSource::new(source, &self.viz_proc), &fade_gain, &loudness_gain);
                (Some(child), None)
            } else {
                let file = std::fs::File::open(path).map_err(|e| {
                    AppError::Player(format!("无法打开音频文件 {}: {}", path.display(), e))
                })?;
                let decoder = rodio::Decoder::new(BufReader::with_capacity(256 * 1024, file))
                    .map_err(|e| AppError::Player(format!("不支持的音频格式或文件损坏: {}", e)))?;
                note_decoded_source(&decoder, false);
                append_gain(&sink, AnalyserSource::new(EqSource::new(decoder, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                (None, None)
            };

        // DoP：上面的 PCM 解码链仅用于兼容兜底，真正出声由独占渲染线程直接读取 DSD 源。
        // start_dop 会先中止 PCM 环形，再把 DoP 环形挂到同一渲染线程。
        let mut ffmpeg_child = ffmpeg_child;
        let mut temp_file = temp_file;
        if dop_active {
            if let Some((dop_path, info)) = dop_source.as_ref() {
                sink.start_dop(dop_path, info, start_ms)
                    .map_err(|e| AppError::Player(format!("启动 DoP 输出失败: {e}")))?;
                if let Some(child) = ffmpeg_child.take() {
                    reap_child(child);
                }
                temp_file = None;
            } else {
                dop_active = false;
            }
        }

        // 新曲目从静默开始淡入；淡入淡出与响度归一化都在 Source 层逐样本处理，
        // 不再用 rodio set_volume 做渐变（其 5ms 批处理是车机"刺啦"声的根源）。
        // sink 音量只保留用户音量/静音常量层。DoP 不经过音量层。
        let base_volume = if self.muted { 0.0 } else { self.volume };
        sink.set_volume(base_volume);
        // 继承当前倍速（切歌/seek 重启后避免倍速丢失）
        sink.set_speed(self.rate);
        // 记录实际输出参数（独占是否生效 / Bit-Perfect 判定）
        self.publish_output_status(&sink, gain_scale, track_rate, dsd_rate, dop_active);
        self.current = Some(Playback {
            sink,
            fade_gain,
            loudness_gain,
            ffmpeg_child,
            temp_file,
            range: stored_range,
            sacd_idx: sacd_track_index,
            gain,
            track_rate,
            dsd_rate,
            dop_source: if dop_active { dop_source.clone() } else { None },
        });
        self.fade_in_started = if reused_device { None } else { Some(Instant::now()) };
        self.current_path = Some(path.to_path_buf());
        self.current_gain = gain;
        // FfmpegSource 播放时 ffmpeg_child 为 None；若只按它判断，非原生/CUE/SACD 会被误判为
        // “非 ffmpeg”，seek 落到 rodio 的 Sink::try_seek（对不可 seek 源会永久等待、拖死引擎线程）。
        // Windows + ffmpeg-decode 构建下所有非 DoP 源（含原生整曲）都已走
        // FfmpegSource + RingBridge 独立生产线程，seek 必须走重建源路径，
        // 绝不能落到 rodio 的 Sink::try_seek（对 RingBridge 这类不可 seek 源会卡死引擎）。
        #[cfg(all(not(target_os = "android"), feature = "ffmpeg-decode"))]
        {
            self.current_is_ffmpeg = !dop_active;
        }
        #[cfg(not(all(not(target_os = "android"), feature = "ffmpeg-decode")))]
        {
            self.current_is_ffmpeg = !dop_active
                && (self.current.as_ref().map_or(false, |p| {
                    p.ffmpeg_child.is_some() || p.temp_file.is_some() || p.range.is_some()
                })
                || explicit_start_ms > 0
                || !is_native_format(path));
        }

        // CUE 分轨的起点/时长已由上面的 ffmpeg 输入 seek（-ss/-t）精确定位，无需再 seek；
        // rodio 原生分支仅在无区间（整曲）时进入，天然从 0 播放。
        Ok(())
    }

    /// 预解码下一曲到待命链路：创建 sink + 解码器/ffmpeg 子进程，
    /// 但 sink 立即暂停不发声，等待 SwapToNext 或 play 路径一致时复用。
    fn preload(
        &mut self,
        path: &std::path::Path,
        gain: Option<(f32, f32)>,
        range: Option<(f64, f64)>,
        sacd_track_index: Option<u32>,
    ) -> AppResult<()> {
        // Linux：还原非 UTF-8 文件名的容错编码路径（同 play）
        #[cfg(target_os = "linux")]
        let resolved = crate::library::scan_linux::resolve_path_str(&path.to_string_lossy());
        #[cfg(target_os = "linux")]
        let path: &std::path::Path = &resolved;
        // 独占模式不做预加载：无法同时持有两个独占客户端。
        // 返回 Ok 而不是错误——预加载只是优化，跳过不影响播放正确性。
        if self.output_mode.is_exclusive() {
            if let Some(stale) = self.next.take() {
                stale.halt();
            }
            self.next_path = None;
            return Ok(());
        }
        // 新预加载前先回收旧预加载链路，并立即清掉旧路径，防止残留路径命中
        // play() 的「可接管」判定。
        if let Some(stale) = self.next.take() {
            stale.halt();
        }
        self.next_path = None;
        // 预加载总是从曲首开始，没有显式起播偏移（与 play 保持同一套路由表达式）。
        let explicit_start_ms = 0u64;
        let dsd_rate = super::dsd::probe(path)
            .map(|info| info.dsd_rate)
            .unwrap_or(0);

        let gain_scale = self.gain_scale_for(gain);
        let loudness_gain = LoudnessGain::new(gain_scale);
        let sink = Arc::new(self.make_sink(None)?);
        // 预加载链路同样从静默开始：SwapToNext 接管后由 tick_fades 逐样本淡入。
        let fade_gain = FadeGain::new(0.0);
        // 拖动进度 / 重建独占链路后直接满音量起播：此时音频本就在中途，
        // 再做淡入会表现为"静音后慢慢恢复"，听感不连续。
        if self.suppress_fade_in_once {
            fade_gain.set(1.0);
            self.suppress_fade_in_once = false;
        }

        let start_ms = range.map(|(s, _)| (s * 1000.0) as u64).unwrap_or(0);
        let stored_range = range
            .map(|(s, d)| ((s * 1000.0) as u64, if d > 0.0 { (d * 1000.0) as u64 } else { 0 }));
        let duration_ms = range
            .and_then(|(_, d)| if d > 0.0 { Some((d * 1000.0) as u64) } else { None });

        // 解码源路由（同 play）：CUE 分轨/非原生走 ffmpeg 输入 seek，确保起点/时长可靠
        #[cfg(all(target_os = "android", feature = "ffmpeg-decode"))]
        let (ffmpeg_child, temp_file): (Option<Child>, Option<PathBuf>) = {
            // 与 play 分支共用同一套 SACD / CUE 决策。
            let (source_path, temp, seek_ms, limit_ms) =
                resolve_native_source(path, start_ms, duration_ms, sacd_track_index)?;
            let source = open_android_source(
                &source_path,
                seek_ms,
                limit_ms,
                sacd_track_index.is_some(),
            )?;
            // 解码/播放解耦：ffmpeg 解码移到独立生产者线程，音频线程只从环形取样本，
            // 避免 APE / DSD 等重解码在音频回调内同步执行造成欠载卡顿（车机核心问题）。
            let rate = rodio::Source::sample_rate(&source);
            let channels = rodio::Source::channels(&source);
            let dur = rodio::Source::total_duration(&source);
            crate::player::trace::log(format!(
                "[decode] preload 打开 {} (seek={}ms limit={:?}ms) rate={} ch={} dur={:?}ms",
                source_path.display(),
                seek_ms,
                limit_ms,
                rate,
                channels,
                dur.map(|d| d.as_millis())
            ));
            note_decoded_source(&source, rate != 44_100 && rate != 48_000);
            let bridged = crate::player::decode_ring::RingBridgeSource::spawn(
                source, channels, rate, dur,
            );
            append_gain(&sink, AnalyserSource::new(EqSource::new(bridged, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
            (None, temp)
        };

        #[cfg(all(target_os = "android", not(feature = "ffmpeg-decode")))]
        let (ffmpeg_child, temp_file): (Option<Child>, Option<PathBuf>) = {
            if let Some(idx) = sacd_track_index {
                return Err(crate::player::builtin::sacd_error(
                    crate::player::builtin::SACD_DECODER_UNAVAILABLE,
                    format!("SACD 分轨 {idx} 需要进程内 FFmpeg，当前构建未启用 ffmpeg-decode"),
                ));
            }
            // 纵深防御：正常路径由 handle::track_needs_compat 改道前端兼容层，
            // 但播放 / seek 重建等入口若绕过该判定，也绝不能把压缩流按 PCM 播放成白噪。
            if crate::player::builtin::needs_compat_container(path) {
                return Err(AppError::Player(
                    crate::player::builtin::DECODE_UNSUPPORTED.into(),
                ));
            }
            let source = crate::player::builtin::BuiltinSource::open(path, start_ms, duration_ms)?;
            note_decoded_source(&source, false);
            append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
            (None, None)
        };

        #[cfg(all(not(target_os = "android"), feature = "ffmpeg-decode"))]
        let (ffmpeg_child, temp_file): (Option<Child>, Option<PathBuf>) =
            if let Some(idx) = sacd_track_index {
                let (child, source, temp) = spawn_sacd_decoder(path, idx, &self.eq)?;
                note_decoded_source(&source, true);
                // SACD/DSD 的 FfmpegSource 链路此前漏挂 EQSource：同一设置对 FLAC 生效、对 DSF 无效。
                append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                (child, Some(temp))
            } else if !is_native_format(path) || range.is_some() || explicit_start_ms > 0 {
                // 屏蔽外部 ffmpeg CLI：非原生格式改走进程内自编译 ffmpeg（FfmpegSource）
                let source = crate::player::ffmpeg_decoder::FfmpegSource::open(&path, start_ms, duration_ms)?;
                // 与 Android 分支一致：解码放独立生产者线程，避免阻塞音频回调。
                let rate = rodio::Source::sample_rate(&source);
                let channels = rodio::Source::channels(&source);
                let dur = rodio::Source::total_duration(&source);
                // 独占泵线程本身就是独立生产者，**不能再套 RingBridgeSource**：
                // 桥接源在自身环形暂时为空时会补 0（对实时回调是静音兜底），而独占泵
                // 消费速度远超实时，会在几毫秒内把补零写满整个环形 —— 拖动进度 / 切歌
                // 后听到的长达数秒"静音"正是这样产生的。直连解码源后，泵只搬运真实
                // 样本，换源预热（pre_decode_ready）也只在真实音频就绪时才返回。
                if sink.is_exclusive() {
                    append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                } else {
                    let bridged = crate::player::decode_ring::RingBridgeSource::spawn(
                        source, channels, rate, dur,
                    );
                    // 进程内 ffmpeg 链路与主链一致挂 EQSource：限制器挂在 EQ 处理器末尾，
                    // 漏挂会让 APE / 多声道 / CUE 分轨绕过整套 DSP（含真峰值保护）。
                    append_gain(&sink, AnalyserSource::new(EqSource::new(bridged, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                }
                (None, None)
            } else {
                // 原生格式整曲也走 FfmpegSource + RingBridgeSource 独立生产者线程。
                // 绝不在音频回调里用 rodio::Decoder 同步解码：病态文件在回调线程内
                // 卡住会冻结整个音频线程，进而拖死引擎主循环（sink.empty / tick_fades
                // 都依赖音频线程），表现为所有命令 20s 超时、界面无响应（日志中
                // swap_to_next 后卡死即此模式）。解码卡住只影响可丢弃的生产线程。
                let source = crate::player::ffmpeg_decoder::FfmpegSource::open(
                    &path, start_ms, duration_ms,
                )?;
                let rate = rodio::Source::sample_rate(&source);
                let channels = rodio::Source::channels(&source);
                let dur = rodio::Source::total_duration(&source);
                if sink.is_exclusive() {
                    append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                } else {
                    let bridged = crate::player::decode_ring::RingBridgeSource::spawn(
                        source, channels, rate, dur,
                    );
                    append_gain(&sink, AnalyserSource::new(EqSource::new(bridged, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                }
                (None, None)
            };

        #[cfg(all(not(target_os = "android"), not(feature = "ffmpeg-decode")))]
        let (ffmpeg_child, temp_file): (Option<Child>, Option<PathBuf>) =
            if let Some(idx) = sacd_track_index {
                let (child, source, temp) = spawn_sacd_decoder(path, idx, &self.eq)?;
                note_decoded_source(&source, true);
                // SACD/DSD 的 FfmpegSource 链路此前漏挂 EQSource：同一设置对 FLAC 生效、对 DSF 无效。
                append_gain(&sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                (child, Some(temp))
            } else if !is_native_format(path) || range.is_some() || explicit_start_ms > 0 {
                let (child, source) =
                    spawn_ffmpeg_decoder(path, start_ms, duration_ms, &self.eq)?;
                note_decoded_source(&source, true);
                append_gain(&sink, AnalyserSource::new(source, &self.viz_proc), &fade_gain, &loudness_gain);
                (Some(child), None)
            } else {
                let file = std::fs::File::open(path).map_err(|e| {
                    AppError::Player(format!("无法打开音频文件 {}: {}", path.display(), e))
                })?;
                let decoder = rodio::Decoder::new(BufReader::with_capacity(256 * 1024, file))
                    .map_err(|e| AppError::Player(format!("不支持的音频格式或文件损坏: {}", e)))?;
                note_decoded_source(&decoder, false);
                append_gain(&sink, AnalyserSource::new(EqSource::new(decoder, &self.eq), &self.viz_proc), &fade_gain, &loudness_gain);
                (None, None)
            };

        // 待命：暂停不发声，避免预加载期间泄漏音频
        sink.pause();
        // 音量常量一次设定；淡入由 GainSource 在 swap 接管后逐样本完成。
        // sink 音量只保留用户音量/静音；响度归一化已由 Source 层 LoudnessGain 逐样本应用。
        let base_volume = if self.muted { 0.0 } else { self.volume };
        sink.set_volume(base_volume);
        // 待命链路也继承倍速（swap 接管后延续）
        sink.set_speed(self.rate);
        self.next = Some(Playback {
            sink,
            fade_gain,
            loudness_gain,
            ffmpeg_child,
            temp_file,
            range: stored_range,
            sacd_idx: sacd_track_index,
            gain,
            track_rate: None,
            dsd_rate,
            dop_source: None,
        });
        self.next_path = Some(path.to_path_buf());
        Ok(())
    }

    /// 无缝接管预加载链路：旧曲目转入淡出，新曲目从静默淡入并开始发声。
    fn swap_to_next(&mut self) -> AppResult<()> {
        self.paused = false;
        let next = match self.next.take() {
            Some(next) => next,
            None => {
                self.next_path = None;
                return Err(AppError::Player("没有预加载的曲目".into()));
            }
        };
        let next_path = self.next_path.take();
        crate::player::trace::log(format!(
            "[engine] swap_to_next path={:?}",
            next_path.as_ref().map(|p| p.display().to_string())
        ));
        // 细粒度卡点定位：切歌死锁排查用，每步都打点，日志会精确指出卡在哪一调用。
        crate::player::trace::log("[engine] swap step 1/6: 取 next_gain");
        // 先取出新曲目的响度参数：preload 时已按该曲计算，不能沿用当前曲。
        let next_gain = next.gain;

        // 旧曲目转入淡出链路：起点取其 fade_gain 的当前值（0..1 的淡变包络），
        // 之后 tick_fades 从这个值逐样本平滑降到 0。用户音量/ReplayGain 由
        // sink 常量音量承担，不再混入淡变包络。
        crate::player::trace::log("[engine] swap step 2/6: 旧曲转 fading_out");
        if let Some(old) = self.current.take() {
            let from = old.fade_gain.get();
            if let Some(older) = self.fading_out.take() {
                crate::player::trace::log("[engine] swap step 2a: halt 旧 fading_out");
                older.playback.halt();
            }
            self.fading_out = Some(FadingOut {
                playback: old,
                started: Instant::now(),
                from,
            });
        }
        self.fade_in_started = None;

        // 接管：恢复播放并从静默淡入（sink 已 pause，此处 play 才开始发声）
        let is_ffmpeg = next.ffmpeg_child.is_some()
            || next.temp_file.is_some()
            || next.range.is_some()
            || next_path
                .as_deref()
                .map_or(false, |p| !is_native_format(p));
        // 新曲 fade_gain 在 preload 时已置 0，接管后由 tick_fades 逐样本淡入；
        // sink 音量保持 preload 时设定的常量，不再用 set_volume(0) 做静默起点。
        crate::player::trace::log("[engine] swap step 3/6: set_speed");
        next.sink.set_speed(self.rate);
        crate::player::trace::log("[engine] swap step 4/6: sink.play()");
        next.sink.play();
        crate::player::trace::log("[engine] swap step 5/6: publish_output_status");
        self.current = Some(next);
        if let Some(current) = &self.current {
            self.publish_output_status(
                &current.sink,
                self.gain_scale_for(next_gain),
                current.track_rate,
                current.dsd_rate,
                current.dop_source.is_some(),
            );
        }
        self.current_is_ffmpeg = is_ffmpeg;
        self.fade_in_started = Some(Instant::now());
        self.current_path = next_path;
        self.current_gain = next_gain;
        // 响度增益跟随新曲目：目标 LUFS 变化或输出重建时不再误用上一曲的增益。
        crate::player::trace::log("[engine] swap step 6/6: apply_loudness_gain");
        self.apply_loudness_gain();
        crate::player::trace::log("[engine] swap_to_next DONE");
        Ok(())
    }

    /// 播放并定位到断点（断点续播专用）
    fn play_at(
        &mut self,
        path: &std::path::Path,
        position_ms: u64,
        gain: Option<(f32, f32)>,
        range: Option<(f64, f64)>,
    ) -> AppResult<()> {
        if position_ms == 0 {
            return self.play(path, gain, range, None);
        }
        // 带位置起播时预加载链路不可复用（swap_to_next 只能从 0 开始），先回收
        if let Some(stale) = self.next.take() {
            stale.halt();
        }
        self.next_path = None;

        self.paused = false;
        // 独占模式：直接用显式偏移重建解码源（ffmpeg 输入定位），不必"先从 0 起播
        // 再 sleep 150ms 后 seek"——那会先出声一段错位音频，还会多一次换源。
        if self.output_mode.is_exclusive() {
            self.pending_start_ms = Some(position_ms);
            return self.play(path, gain, range, None);
        }
        if is_native_format(path) && !cfg!(target_os = "android") {
            self.play(path, gain, range, None)?;
            // sink 新建后混音线程可能还没拉到首帧；此时立即 seek 在个别时序下
            // 会让 Sink::try_seek 永久等待（引擎线程卡死、进度冻结）。
            // 先让出 ~150ms 等输出线程开始消费，再定位（原生解码仅此路径可实现）。
            std::thread::sleep(Duration::from_millis(150));
            self.seek(position_ms)
        } else {
            // FFmpeg 管道：用显式偏移让解码源直接从目标位置起流。
            // CUE 分轨的基址仍由 range 承载，不能把偏移叠进 range（会污染后续 seek 基址）。
            self.pending_start_ms = Some(position_ms);
            self.play(path, gain, range, None)
        }
    }

    fn pause(&mut self) -> AppResult<()> {
        if let Some(playback) = &self.current {
            playback.sink.pause();
        }
        self.paused = true;
        Ok(())
    }

    fn resume(&mut self) -> AppResult<()> {
        if let Some(playback) = &self.current {
            playback.sink.play();
        }
        self.paused = false;
        Ok(())
    }

    fn stop(&mut self) -> AppResult<()> {
        if let Some(playback) = self.current.take() {
            playback.halt();
        }
        if let Some(fading) = self.fading_out.take() {
            fading.playback.halt();
        }
        if let Some(stale) = self.next.take() {
            stale.halt();
        }
        self.next_path = None;
        self.fade_in_started = None;
        self.current_path = None;
        self.current_gain = None;
        self.current_is_ffmpeg = false;
        self.paused = false;
        Ok(())
    }

    /// 音频输出设备变化后重建输出流（Android 耳机插拔 / 蓝牙 A2DP 连接或断开）。
    ///
    /// cpal/Oboe 的流绑定在创建时的设备上；路由切换后旧流继续消费样本却写不进
    /// 有效输出，表现为「进度还在走但没声音」，且 pause/resume 只操作 Sink 无法恢复，
    /// 只有重启进程才会重新 `try_default()`。这里按依赖顺序重建：
    ///  1. 先 halt 掉所有挂在旧 handle 混音器上的播放链路；
    ///  2. 丢弃 `OutputStream` + `OutputStreamHandle`（旧设备句柄随之释放）；
    ///  3. `ensure_stream()` 重新打开默认输出（此时系统已切到新设备）；
    ///  4. 用缓存的曲目路径 / ReplayGain 从当前位置重新装载，并还原暂停态。
    ///
    /// 注：CUE 分轨按「整文件 + 绝对位置」重装载（分轨区间不参与复原）；
    /// SACD 虚拟轨则按 ISO + 轨号复原，避免把整盘镜像当音频文件打开。
    fn reopen_stream(&mut self, position_ms: u64) -> AppResult<()> {
        crate::player::trace::log(format!(
            "[engine] reopen_stream 开始 pos={position_ms}ms path={:?} paused={} mode={:?}",
            self.current_path.as_ref().map(|p| p.display().to_string()),
            self.paused,
            self.output_mode
        ));
        // 输出重建可能切换端点：旧预热客户端绑定的是之前的设备，一律丢弃。
        super::exclusive_sink::discard_prewarmed();
        let path = self.current_path.clone();
        let gain = self.current_gain;
        let was_paused = self.paused;
        let sacd_idx = self.current.as_ref().and_then(|p| p.sacd_idx);
        // CUE 分轨区间必须在 take() 之前取出：take 后 self.current 已置空，
        // 原代码在重建时才读 range 永远为 None，导致切设备后从整文件头续播。
        let cue_range = self.current.as_ref().and_then(|p| p.range)
            .map(|(base, dur)| (base as f64 / 1000.0, dur as f64 / 1000.0));

        if let Some(playback) = self.current.take() {
            playback.halt();
        }
        if let Some(fading) = self.fading_out.take() {
            fading.playback.halt();
        }
        if let Some(stale) = self.next.take() {
            stale.halt();
        }
        self.next_path = None;
        self.fade_in_started = None;

        // Sink 全部释放后才能安全丢弃流；顺序颠倒会让旧混音器持有悬空句柄
        self.handle = None;
        self.stream = None;
        // 独占模式下不创建共享流：播放链路会由 play()/play_at() 重新打开独占客户端。
        if !self.output_mode.is_exclusive() {
            self.ensure_stream()?;
        } else {
            // 刚释放的共享端点需要一点时间交还驱动，否则马上抢独占可能拿到
            // AUDCLNT_E_DEVICE_IN_USE（表现为回退共享或无声）。
            std::thread::sleep(std::time::Duration::from_millis(80));
        }

        if let Some(path) = path {
            if let Some(idx) = sacd_idx {
                // SACD：按 ISO + 轨号重新解包（命中缓存 DSF），再在单轨 DSF 内定位；
                // 若走 play_at 会把 ISO 整盘交给解码器，重建后依旧无声。
                self.play(&path, gain, None, Some(idx))?;
                if position_ms > 0 {
                    self.seek(position_ms)?;
                }
            } else {
                self.play_at(&path, position_ms, gain, cue_range)?;
            }
            if was_paused {
                self.pause()?;
            }
        }
        Ok(())
    }

    fn seek(&mut self, position_ms: u64) -> AppResult<()> {
        // DoP：DSD 字节流按块重新定位，不需要 PCM 解码链；同一独占设备直接换 DopRing。
        let dop_source = self
            .current
            .as_ref()
            .and_then(|p| p.dop_source.clone());
        if let Some((source, info)) = dop_source {
            let abs_ms = self
                .current
                .as_ref()
                .and_then(|p| p.range.map(|(base, _)| base.saturating_add(position_ms)))
                .unwrap_or(position_ms);
            let was_paused = self.paused;
            let gain_scale = self
                .current
                .as_ref()
                .map_or(1.0, |p| self.gain_scale_for(p.gain));
            let (sink, track_rate, dsd_rate) = match self.current.as_ref() {
                Some(p) => (p.sink.clone(), p.track_rate, p.dsd_rate),
                None => return Ok(()),
            };
            {
                let playback = self.current.as_mut().expect("current 刚检查过");
                playback
                    .sink
                    .start_dop(&source, &info, abs_ms)
                    .map_err(|e| AppError::Player(format!("DoP 定位失败: {e}")))?;
                playback.dop_source = Some((source, info));
                playback.fade_gain.set(1.0);
                if was_paused {
                    playback.sink.pause();
                } else {
                    playback.sink.play();
                }
            }
            self.publish_output_status(&sink, gain_scale, track_rate, dsd_rate, true);
            return Ok(());
        }

        // 独占端不支持原地 seek（环形不可回退）：原生直连曲目改为
        // 「按 -ss 重建解码源」，复用 play 的 ffmpeg 输入定位分支。
        // SACD 临时 DSF / CUE / 非原生格式本来就走重建分支，无需在此处理。
        let exclusive_native = self.current.as_ref().map_or(false, |p| {
            p.sink.is_exclusive() && p.temp_file.is_none()
        }) && !self.current_is_ffmpeg
            && !cfg!(target_os = "android");
        if exclusive_native {
            let path = self
                .current_path
                .clone()
                .ok_or_else(|| AppError::Player("没有正在播放的曲目".into()))?;
            let gain = self.current_gain;
            let was_paused = self.paused;
            // 复用当前独占设备：play() 内部保留 sink，仅替换解码源，不重开 WASAPI。
            // 起播位置用独立的 pending_start_ms 传递（不能借 range：range 会写进
            // Playback.range，下一次拖动再按 range.base + position 计算，偏移翻倍）。
            self.suppress_fade_in_once = true;
            self.reuse_sink_for_seek = true;
            self.pending_start_ms = Some(position_ms);
            let result = self.play(&path, gain, None, None);
            if result.is_err() {
                // 复用失败（设备已失效等）：清标志后重建整条链路兜底
                self.suppress_fade_in_once = true;
                self.reuse_sink_for_seek = false;
                self.pending_start_ms = Some(position_ms);
                self.play(&path, gain, None, None)?;
            }
            if was_paused {
                self.pause()?;
            }
            // 不再重置 fade_in_started：起播已是满增益，重新武装淡入会让增益先掉到 0
            // 再花 1s 爬升——正是用户听到的"静音后慢慢恢复"。
            return Ok(());
        }

        let Some(playback) = self.current.as_mut() else {
            return Ok(());
        };

        // SACD：临时 DSF 已在磁盘，直接带 -ss 重启 ffmpeg 进程定位到轨内偏移
        // （整轨 DSF，无需叠加基址；音频自然终止于该轨末尾）。
        if let Some(dsf) = playback.temp_file.clone() {
            if let Some(old) = playback.ffmpeg_child.take() {
                reap_child(old);
            }
            // 独占端：预热换源（旧环继续出声，等新源就绪再原子切换）；其余端原地清空。
            let seamless = playback.sink.is_exclusive() && !self.paused;
            if seamless {
                playback.sink.request_seamless_swap();
            } else {
                playback.sink.clear();
                playback.fade_gain.set(0.0);
            }
            #[cfg(feature = "ffmpeg-decode")]
            {
                // 屏蔽外部 ffmpeg CLI：续播 SACD 临时 DSF 也走进程内自编译 ffmpeg
                let source = crate::player::ffmpeg_decoder::FfmpegSource::open(&dsf, position_ms, None)?;
                playback.ffmpeg_child = None;
                let gain = playback.fade_gain.clone();
                let loudness_gain = playback.loudness_gain.clone();
                append_gain(&playback.sink, AnalyserSource::new(
                    EqSource::new(source, &self.eq),
                    &self.viz_proc,
                ), &gain, &loudness_gain);
            }
            #[cfg(not(feature = "ffmpeg-decode"))]
            {
                let (child, source) =
                    spawn_ffmpeg_decoder(&dsf, position_ms, None, &self.eq)?;
                playback.ffmpeg_child = Some(child);
                let gain = playback.fade_gain.clone();
                let loudness_gain = playback.loudness_gain.clone();
                append_gain(&playback.sink, AnalyserSource::new(source, &self.viz_proc), &gain, &loudness_gain);
            }
            // 暂停态 seek 只重定位不出声（恢复播放由 resume 负责）
            if !self.paused {
                playback.sink.play();
            }
            playback.sink.set_speed(self.rate);
            if !seamless {
                self.fade_in_started = Some(Instant::now());
            }
            return Ok(());
        }

        // 独占端本次 seek 是否走了"预热换源"（决定尾部的淡入是否需要重新武装）
        let mut seamless_swap = false;
        if self.current_is_ffmpeg || cfg!(target_os = "android") {
            // ffmpeg 后端：PCM 管道不可 seek，带 -ss 重启解码进程。
            // Android 内置解码器同样以「重建源」实现 seek（容器级精确 seek），
            // 复用同一套 CUE 基址 / 剩余时长计算，避免改写桌面链路。
            let path = self
                .current_path
                .clone()
                .ok_or_else(|| AppError::Player("没有正在播放的曲目".into()))?;
            let (abs_ms, dur_ms) = match playback.range {
                Some((base, dur)) => {
                    let abs = base + position_ms;
                    let rem = if dur > position_ms {
                        Some(dur - position_ms)
                    } else {
                        None
                    };
                    (abs, rem)
                }
                None => (position_ms, None),
            };

            #[cfg(all(target_os = "android", feature = "ffmpeg-decode"))]
            {
                let source = crate::player::ffmpeg_decoder::FfmpegSource::open(&path, abs_ms, dur_ms)?;
                // 与 preload 分支一致：解码移到独立生产者线程，音频回调只从环形缓冲取样本。
                // seek 后若直接在音频线程解码（尤其 32kHz 非标准率还要重采样），
                // 车机弱 CPU 上会欠载，表现为断续/起播噪音。
                let rate = rodio::Source::sample_rate(&source);
                let channels = rodio::Source::channels(&source);
                let dur = rodio::Source::total_duration(&source);
                let bridged = crate::player::decode_ring::RingBridgeSource::spawn(
                    source, channels, rate, dur,
                );
                playback.sink.clear();
                playback.fade_gain.set(0.0);
                let gain = playback.fade_gain.clone();
                let loudness_gain = playback.loudness_gain.clone();
                append_gain(&playback.sink, AnalyserSource::new(
                    EqSource::new(bridged, &self.eq),
                    &self.viz_proc,
                ), &gain, &loudness_gain);
                if !self.paused {
                    playback.sink.play();
                }
                playback.sink.set_speed(self.rate);
                self.fade_in_started = Some(Instant::now());
                return Ok(());
            }

            #[cfg(all(target_os = "android", not(feature = "ffmpeg-decode")))]
            {
                let source = crate::player::builtin::BuiltinSource::open(&path, abs_ms, dur_ms)?;
                playback.sink.clear();
                playback.fade_gain.set(0.0);
                let gain = playback.fade_gain.clone();
                let loudness_gain = playback.loudness_gain.clone();
                append_gain(&playback.sink, AnalyserSource::new(
                    EqSource::new(source, &self.eq),
                    &self.viz_proc,
                ), &gain, &loudness_gain);
                if !self.paused {
                    playback.sink.play();
                }
                playback.sink.set_speed(self.rate);
                self.fade_in_started = Some(Instant::now());
                return Ok(());
            }

            #[cfg(all(not(target_os = "android"), feature = "ffmpeg-decode"))]
            {
                // 屏蔽外部 ffmpeg CLI：seek 重建也走进程内自编译 ffmpeg
                let source = crate::player::ffmpeg_decoder::FfmpegSource::open(&path, abs_ms, dur_ms)?;
                if let Some(old) = playback.ffmpeg_child.take() {
                    reap_child(old);
                }
                playback.ffmpeg_child = None;
                // 独占：预热换源（旧环继续出声，新源就绪后原子切换），设备完全不断流。
                seamless_swap = playback.sink.is_exclusive() && !self.paused;
                if seamless_swap {
                    playback.sink.request_seamless_swap();
                } else {
                    playback.sink.clear();
                    // seek 重建前把淡变包络归零：否则新源首帧会以旧的满增益输出，
                    // 下一次 tick 又拉回淡入起点，形成可闻的音量跳变/爆音。
                    playback.fade_gain.set(0.0);
                }
                let gain = playback.fade_gain.clone();
                let loudness_gain = playback.loudness_gain.clone();
                append_gain(&playback.sink, AnalyserSource::new(EqSource::new(source, &self.eq), &self.viz_proc), &gain, &loudness_gain);
                if !self.paused {
                    playback.sink.play();
                }
                playback.sink.set_speed(self.rate);
            }

            #[cfg(all(not(target_os = "android"), not(feature = "ffmpeg-decode")))]
            {
                let (child, source) = spawn_ffmpeg_decoder(&path, abs_ms, dur_ms, &self.eq)?;
                if let Some(old) = playback.ffmpeg_child.take() {
                    reap_child(old);
                }
                playback.ffmpeg_child = Some(child);
                // 独占：预热换源；其余端原地清空并从 0 淡入。
                seamless_swap = playback.sink.is_exclusive() && !self.paused;
                if seamless_swap {
                    playback.sink.request_seamless_swap();
                } else {
                    playback.sink.clear();
                    playback.fade_gain.set(0.0);
                }
                let gain = playback.fade_gain.clone();
                let loudness_gain = playback.loudness_gain.clone();
                append_gain(&playback.sink, AnalyserSource::new(source, &self.viz_proc), &gain, &loudness_gain);
                // 暂停态 seek 只重定位不出声（恢复播放由 resume 负责）
                if !self.paused {
                    playback.sink.play();
                }
                playback.sink.set_speed(self.rate);
            }
        } else {
            playback
                .sink
                .try_seek(std::time::Duration::from_millis(position_ms))
                .map_err(|e| AppError::Player(format!("seek 失败: {}", e)))?;
        }

        // seek 后做一次快速淡入，消除解码重启 / 定位点的爆音。
        // 独占预热换源已由渲染端等功率淡化处理接缝，再从 0 淡入会被听成"静音后慢慢恢复"。
        if !seamless_swap {
            self.fade_in_started = Some(Instant::now());
        }
        Ok(())
    }

    fn set_volume(&mut self, volume: f32) -> AppResult<()> {
        self.volume = volume.clamp(0.0, 1.0);
        // 用户音量是 sink 常量音量层，与 GainSource 淡变包络正交，始终立即生效。
        self.apply_volume();
        self.refresh_output_status();
        Ok(())
    }

    fn set_muted(&mut self, muted: bool) -> AppResult<()> {
        self.muted = muted;
        self.apply_volume();
        self.refresh_output_status();
        Ok(())
    }

    /// 设置播放倍速并立即作用于当前曲目与待命预加载链路。
    /// 速率记录在引擎内，后续新建 sink（切歌 / seek 重启后端）会自动沿用。
    fn set_rate(&mut self, rate: f32) -> AppResult<()> {
        let r = rate.clamp(0.25, 4.0);
        self.rate = r;
        if let Some(playback) = &self.current {
            playback.sink.set_speed(r);
        }
        if let Some(playback) = &self.next {
            playback.sink.set_speed(r);
        }
        Ok(())
    }

    /// 更新实验室均衡器配置，**正在播放的曲目立即生效**。
    ///
    /// 每条播放链有独立的 `EqProcessor` 状态，这里把新配置下发给所有存活实例；
    /// 配合 `Biquad` 的系数插值，拖动滑块时连续无爆音，且不会让淡出中的旧轨
    /// 与新轨共用滤波器状态。
    fn set_eq(&mut self, cfg: EqConfig) {
        // 记录 DSP 是否实际参与（Bit-Perfect 判定）；bypass 视同未启用。
        self.dsp_eq_active = cfg.enabled && !cfg.bypass;
        self.dsp_crossfeed_active = cfg.enabled && !cfg.bypass && cfg.crossfeed.enabled;
        for_each_eq_instance(|eq| {
            eq.lock().unwrap_or_else(|e| e.into_inner()).set_config(&cfg);
        });
        self.refresh_output_status();
    }

    /// 更新真峰值限制器配置，所有播放链在播立即生效。
    fn set_limiter(&mut self, cfg: LimiterConfig) {
        self.dsp_limiter_active = cfg.enabled;
        for_each_eq_instance(|eq| {
            eq.lock().unwrap_or_else(|e| e.into_inner()).set_limiter(&cfg);
        });
        self.refresh_output_status();
    }

    /// DSP / 音量变化后刷新输出状态快照（复用当前链路的实际参数）。
    fn refresh_output_status(&self) {
        let Some(playback) = &self.current else {
            return;
        };
        let gain_scale = self.gain_scale_for(self.current_gain);
        self.publish_output_status(
            &playback.sink,
            gain_scale,
            playback.track_rate,
            playback.dsd_rate,
            playback.dop_source.is_some(),
        );
    }

    /// 当前曲目是否已在引擎侧播完（sink 中无音源）。
    /// 用途：ffmpeg 缺失/秒退、时长探测为 0 等无法靠时间判定结束的场景。
    fn current_ended(&self) -> bool {
        self.current
            .as_ref()
            .map(|playback| playback.sink.empty())
            .unwrap_or(false)
    }
}

impl Drop for RodioEngine {
    fn drop(&mut self) {
        if let Some(playback) = self.current.take() {
            playback.halt();
        }
        if let Some(fading) = self.fading_out.take() {
            fading.playback.halt();
        }
        if let Some(stale) = self.next.take() {
            stale.halt();
        }
    }
}

/// SACD ISO → 临时 DSF → ffmpeg 管道。
///
/// 打开 ISO 取出指定音轨，用 ffmpeg 把 DSD 位流（DSF）转成 PCM 送进 rodio；
/// 临时 DSF 缓存在系统临时目录（按 ISO 路径哈希），重复播放不重复导出。
/// 返回（ffmpeg 子进程, PCM 音源, 临时 DSF 路径）。临时 DSF 在 Playback 生命周期
/// 内保留（seek 时用于识别 SACD 链路），缓存本身跨播放持久以加速后续重播。
/// 防白噪兜底：导出 DSF 后解码其头部约 0.5s，确认 ffmpeg 确实把 DSD 解成了 PCM、
/// 且解码结果不是宽带白噪（DST 压缩被误当原始 DSD、或去交错/位序参数错误都会产出白噪）。
///
/// 判据（无需 FFT，廉价可靠）：
/// - ffmpeg 解码失败或无足够输出 → DSD 未被正确解码（DST/格式不支持）→ 拒绝；
/// - `hf = Σ(x_i-x_{i-1})² / Σx_i²`：白噪≈2（相邻样本不相关），音乐远低于 2（相邻相关）；
/// - 配合 `rms > 0.2` 过滤静音前导，避免误伤；两者同时成立才判定为异常音频。
// SACD ISO 分轨依赖 sacd_extract / ffmpeg 外部进程，Android 完全不提供该路径。
#[cfg(not(target_os = "android"))]
fn guard_sacd_dsf(dsf_path: &Path) -> AppResult<()> {
    // 屏蔽外部 ffmpeg CLI：启用自编译 ffmpeg 时，DSF 由进程内 FfmpegSource 直接解码，
    // 不再用外部 ffmpeg 做白噪预检（同款解码器，行为一致，校验交由解码本身）。
    #[cfg(feature = "ffmpeg-decode")]
    {
        let _ = dsf_path;
        return Ok(());
    }
    let ffmpeg = resolve_ffmpeg().ok_or_else(|| {
        AppError::DependencyMissing(
            "SACD 解码校验需要 FFmpeg。请在「设置 → 解码组件」中安装 FFmpeg 后重试".into(),
        )
    })?;
    let out = crate::util::hidden_command(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(dsf_path)
        .args([
            "-t", "0.5", "-af", "aresample=44100", "-f", "f32le", "-acodec", "pcm_f32le", "-",
        ])
        .output()
        .map_err(|e| AppError::Player(format!("SACD 解码校验进程启动失败: {e}")))?;
    // 0.5s @44.1k*2ch*4B(f32le) ≈ 176400 字节；至少要有 ~0.25s 才作数
    if !out.status.success() || out.stdout.len() < 88_200 {
        return Err(AppError::Player(
            "SACD 解码失败：该音轨可能是 DST 压缩或区域格式不支持，已阻止播放".into(),
        ));
    }
    let samples: Vec<f32> = out
        .stdout
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if samples.len() < 2000 {
        return Err(AppError::Player("SACD 解码输出异常（样本不足）".into()));
    }
    let mut sum_sq = 0.0f64;
    let mut diff_sq = 0.0f64;
    for i in 0..samples.len() {
        let x = samples[i] as f64;
        sum_sq += x * x;
        if i > 0 {
            let prev = samples[i - 1] as f64;
            let d = x - prev;
            diff_sq += d * d;
        }
    }
    let n = samples.len() as f64;
    let rms = (sum_sq / n).sqrt();
    let hf = diff_sq / sum_sq.max(1e-9);
    if rms > 0.2 && hf > 1.3 {
        return Err(AppError::Player(format!(
            "SACD 解码异常（疑似 DST/参数错误导致白噪），已阻止播放以免输出白噪 [rms={:.2} hf={:.2}]",
            rms, hf
        )));
    }
    Ok(())
}

/// SACD ISO 解包为临时 DSF（保留原逻辑：内置裸 DSD 导出 + 外部 sacd_extract 兜底，
/// 含缓存版本校验与防白噪 guard）。DSF→PCM 的解码在 `spawn_sacd_decoder` 按
/// `ffmpeg-decode` feature 分流（进程内自编译 ffmpeg / 外部 ffmpeg 子进程）。
/// Android 端 SACD 解包：纯 Rust 读取 ISO → 按区 TOC 参数导出单轨到缓存目录。
///
/// 未压缩立体声区导出 DSF；DST 压缩区（含多声道）导出标准 DFF，交给内置
/// FFmpeg 的 `dst` 解码器。参数解析与桌面共用同一份 Master/Area TOC 代码，
/// 不依赖 sacd_extract，避免分轨数 / 时长 / 命名在平台间不一致；也绝不把
/// DST 压缩比特流当裸 DSD 去交错成白噪。
///
/// 刻意不加平台 cfg：桌面构建同样编译本函数，便于在 CI 里做类型 / 语法校验。
#[allow(dead_code)]
fn export_sacd_dsf_native(iso_path: &Path, track_index: u32) -> AppResult<PathBuf> {
    use crate::player::builtin::{
        sacd_error, SACD_CACHE_WRITE_FAILED, SACD_DST_UNSUPPORTED, SACD_ISO_UNREADABLE,
        SACD_TRACK_EXPORT_FAILED,
    };

    // 缓存命中快路径：非 DST 轨的有效 DSF 无需解析 ISO 头/轨表即可直接返回。
    // SacdDisc::open 会扫描 4MB+1.25MB 头并尝试 6 个 TOC 偏移，切歌/续播每轨都付；
    // 缓存有效时先返回，避免这部分重复开销。DST 轨的缓存是 .dff（文件名不同），
    // 这里 DSF 校验必然失败，会安全落到下面的常规解析路径。
    let idx = track_index as usize;
    if let Some(dsf_hit) = cached_dsf_path(iso_path, idx) {
        if let Some(dir) = dsf_hit.parent() {
            ensure_sacd_cache_fresh(dir);
        }
        let hit_valid = crate::library::sacd::dsf_declared_file_size(&dsf_hit)
            .and_then(|declared| {
                dsf_hit.metadata().ok().map(|m| {
                    m.len() == declared && m.len() > crate::library::sacd::DSF_HEADER_BYTES
                })
            })
            .unwrap_or(false);
        if hit_valid {
            crate::paths::append_log(&format!(
                "[sacd] 分轨 {idx} 命中有效 DSF 缓存，跳过 ISO 解析：{}",
                dsf_hit.display()
            ));
            return Ok(dsf_hit);
        }
    }

    let disc = SacdDisc::open(iso_path).ok_or_else(|| {
        sacd_error(
            SACD_ISO_UNREADABLE,
            format!("无法解析 SACD ISO: {}", iso_path.display()),
        )
    })?;
    let stereo_len = disc.tracks.len();
    if idx >= stereo_len.saturating_add(disc.multich_track_count) {
        return Err(sacd_error(
            SACD_TRACK_EXPORT_FAILED,
            format!(
                "分轨索引 {idx} 越界（立体声 {stereo_len} + 多声道 {}）",
                disc.multich_track_count
            ),
        ));
    }

    let is_dst = if idx < stereo_len {
        disc.tracks[idx].is_dst
    } else {
        disc.multich_tracks
            .get(idx - stereo_len)
            .is_some_and(|t| t.is_dst)
    };
    if is_dst {
        let dff_path = cached_dff_path(iso_path, idx).ok_or_else(|| {
            sacd_error(
                SACD_CACHE_WRITE_FAILED,
                format!("无法创建分轨 DFF 缓存目录：{}", iso_path.display()),
            )
        })?;
        if let Some(dir) = dff_path.parent() {
            ensure_sacd_cache_fresh(dir);
        }
        let cache_valid = dff_path
            .metadata()
            .map(|m| m.len() > 64)
            .unwrap_or(false);
        if !cache_valid {
            let _ = std::fs::remove_file(&dff_path);
            disc.export_track_to_dff(idx, &dff_path).map_err(|e| {
                sacd_error(
                    SACD_DST_UNSUPPORTED,
                    format!("DST 分轨 {idx} 导出 DFF 失败（{}）：{e}", iso_path.display()),
                )
            })?;
        }
        crate::paths::append_log(&format!(
            "[sacd] 分轨 {idx} 导出成功（DST/DFF）：{}",
            dff_path.display()
        ));
        return Ok(dff_path);
    }

    // 非 DST：Android 上同样允许导出多声道/未压缩区 DSF（无 sacd_extract 依赖），
    // 与桌面内置导出路径一致。多声道区复用对应立体声元数据（export_track_to_dsf
    // 支持两区合并索引）；立体声区被标记 unsupported 时仍尝试导出，失败再明确报错，
    // 避免“上一版可播”的回归。
    let dsf_path = cached_dsf_path(iso_path, idx).ok_or_else(|| {
        sacd_error(
            SACD_CACHE_WRITE_FAILED,
            format!("无法创建分轨 DSF 缓存目录：{}", iso_path.display()),
        )
    })?;
    if let Some(dir) = dsf_path.parent() {
        ensure_sacd_cache_fresh(dir);
    }
    // 与桌面一致：用 DSF 头自校验，避免复用旧版本 / 截断的导出文件（白噪来源）。
    let cache_valid = crate::library::sacd::dsf_declared_file_size(&dsf_path)
        .and_then(|declared| {
            dsf_path.metadata().ok().map(|m| {
                m.len() == declared && m.len() > crate::library::sacd::DSF_HEADER_BYTES
            })
        })
        .unwrap_or(false);
    if !cache_valid {
        let _ = std::fs::remove_file(&dsf_path);
        disc.export_track_to_dsf(idx, &dsf_path).map_err(|e| {
            let code = if disc.unsupported {
                SACD_DST_UNSUPPORTED
            } else {
                SACD_TRACK_EXPORT_FAILED
            };
            sacd_error(
                code,
                format!(
                    "导出分轨 DSF 失败（{} 轨 {idx}，unsupported={}）：{e}",
                    iso_path.display(),
                    disc.unsupported
                ),
            )
        })?;
    }
    crate::paths::append_log(&format!(
        "[sacd] 分轨 {idx} 导出成功：{}",
        dsf_path.display()
    ));
    Ok(dsf_path)
}

/// 进程内 FFmpeg 源的入参决策（Android 的 play / preload 共用）。
///
/// 返回 (实际打开的文件, 临时 DSF, 起播偏移 ms, 播放限长 ms)：
/// SACD 虚拟轨先解包为单轨 DSF（不带区间），CUE 分轨用容器级偏移 + 限长。
/// 刻意不加平台 cfg：桌面构建同样编译，便于在 CI 中做类型 / 语法校验。
#[allow(dead_code)]
fn resolve_native_source(
    path: &Path,
    start_ms: u64,
    duration_ms: Option<u64>,
    sacd_track_index: Option<u32>,
) -> AppResult<(PathBuf, Option<PathBuf>, u64, Option<u64>)> {
    if let Some(idx) = sacd_track_index {
        let dsf = export_sacd_dsf_native(path, idx)?;
        Ok((dsf.clone(), Some(dsf), 0, None))
    } else {
        Ok((path.to_path_buf(), None, start_ms, duration_ms))
    }
}

/// Android 播放 / 预加载共用：SACD 分轨已经导出成 DSF/DFF 后仍打不开时，
/// 返回可定位的稳定错误码（而不是笼统的「内置解码器无法打开」）；普通文件
/// 保持原有错误，避免把非 SACD 的失败也误报成 SACD 文案。
#[cfg(all(target_os = "android", feature = "ffmpeg-decode"))]
fn open_android_source(
    path: &Path,
    seek_ms: u64,
    limit_ms: Option<u64>,
    is_sacd: bool,
) -> AppResult<crate::player::ffmpeg_decoder::FfmpegSource> {
    use crate::player::builtin::{sacd_error, SACD_STREAM_OPEN_FAILED};

    match crate::player::ffmpeg_decoder::FfmpegSource::open(path, seek_ms, limit_ms) {
        Ok(source) => Ok(source),
        Err(err) if is_sacd => Err(sacd_error(
            SACD_STREAM_OPEN_FAILED,
            format!("{}: {err}", path.display()),
        )),
        Err(err) => Err(err),
    }
}

#[cfg(not(target_os = "android"))]
#[allow(dead_code)] // ffmpeg-decode 桌面版改用 export_sacd_dsf_native；非该 feature 的构建仍使用
fn extract_sacd_dsf(iso_path: &Path, track_index: u32) -> AppResult<PathBuf> {
    let disc = SacdDisc::open(iso_path).ok_or_else(|| {
        AppError::Player(format!("无法解析 SACD ISO: {}", iso_path.display()))
    })?;
    // 曲库中的 sacd_track_index 是**两区合并索引**：前 n 条为立体声区
    // （n = disc.tracks.len()），其后为多声道区（disc.multich_track_count 条）。
    // disc.tracks 只含立体声区；多声道区曲目与立体声区一一对应（同曲目号/帧数），
    // 元数据直接复用对应立体声轨。
    let stereo_len = disc.tracks.len();
    let idx = track_index as usize;
    let (meta, multich) = if idx < stereo_len {
        (&disc.tracks[idx], false)
    } else {
        let m = idx - stereo_len;
        if m >= disc.multich_track_count {
            return Err(AppError::Player(format!(
                "SACD 曲目索引越界：{}/{}",
                track_index,
                stereo_len + disc.multich_track_count
            )));
        }
        (&disc.tracks[m], true)
    };
    let multich = multich || meta.channels > 2;
    // 导出策略：未压缩立体声区走内置裸 DSD 导出（快、无外部依赖）；
    // DST 压缩区与多声道（5.1）区交给随包分发的 sacd_extract 解码。
    let use_external = multich || disc.unsupported;

    let dsf_path = cached_dsf_path(iso_path, idx).ok_or_else(|| {
        AppError::Player("无法创建 SACD 临时缓存目录".into())
    })?;

    // 解包前确保缓存为当前导出逻辑版本：版本变化则整体清空旧解包文件，
    // 杜绝读取到早期（错误参数）导出的 DSD 噪声数据。
    if let Some(dir) = dsf_path.parent() {
        ensure_sacd_cache_fresh(dir);
    }
    // 缓存校验：按真实音频包抽取后载荷长度无法预先精确预测，改为与文件**自身 DSF 头**
    // 声明的 file_size 比对（自校验，读 20 字节即可，避免每次播放都按估算值误判重导）；
    // 外部解码同样无法预知产出大小，用「大于 DSF 头」判定存在性。
    // 导出前清理可能残留的历史文件。
    let cache_valid = if use_external {
        dsf_path
            .metadata()
            .map(|m| m.len() > crate::library::sacd::DSF_HEADER_BYTES)
            .unwrap_or(false)
    } else {
        crate::library::sacd::dsf_declared_file_size(&dsf_path)
            .and_then(|declared| {
                dsf_path
                    .metadata()
                    .ok()
                    .map(|m| m.len() == declared && m.len() > crate::library::sacd::DSF_HEADER_BYTES)
            })
            .unwrap_or(false)
    };
    if !cache_valid {
        let _ = std::fs::remove_file(&dsf_path);
        if use_external {
            // 外部 sacd_extract 可能因环境缺依赖而不可用（典型：Linux 缺 libxml2.so.2，
            // 进程以退出码 127 报 "error while loading shared libraries"）。此时回退内置
            // 裸 DSD 导出——v11 起内置导出按权威扇区/数据包结构抽取（已与 sacd_extract
            // 在同 ISO 上验证逐字节一致），多数立体声区可直接正确解码；仅当内置也拒绝
            // （真正的 DST 压缩区）才报错。
            if let Err(e) = disc.extract_track_via_external(meta.track_number, multich, &dsf_path) {
                let _ = std::fs::remove_file(&dsf_path);
                disc.export_track_to_dsf(idx, &dsf_path).map_err(|inner| {
                    AppError::Player(format!(
                        "解码 SACD 音轨失败: sacd_extract 不可用（{e}）；内置导出亦失败（{inner}）。\
                         若为 Linux 请安装 libxml2：sudo apt-get install -y libxml2"
                    ))
                })?;
            }
        } else {
            disc.export_track_to_dsf(idx, &dsf_path)
                .map_err(|e| AppError::Player(format!("导出 SACD 分轨为 DSF 失败: {}", e)))?;
        }
    }

    // 防白噪兜底：校验导出 DSF 确为可正常解码的 PCM（非 DST/参数错误导致的白噪），
    // 一旦检出异常立即拒绝播放，绝不把白噪轰到声卡（对应"运行期自检 & 防白噪兜底"）。
    //
    // 内置导出校验失败时不能直接报错：Area TOC 不携带可靠的「该区是否 DST」标志
    // （Energy 的 2ch 区就是被误判为未压缩的 DST 数据），此时改由 sacd_extract 重解，
    // 这是一次性的兜底（成功后会命中缓存），正常碟片零成本。
    if let Err(err) = guard_sacd_dsf(&dsf_path) {
        if use_external {
            return Err(err);
        }
        let _ = std::fs::remove_file(&dsf_path);
        disc.extract_track_via_external(meta.track_number, multich, &dsf_path)
            .map_err(|e| AppError::Player(format!("解码 SACD 音轨失败: {}", e)))?;
        guard_sacd_dsf(&dsf_path)?;
    }
    Ok(dsf_path)
}

/// SACD ISO 播放入口（默认构建）：用外部 ffmpeg 子进程把 DSF 解码为 PCM 管道。
#[cfg(all(not(target_os = "android"), not(feature = "ffmpeg-decode")))]
fn spawn_sacd_decoder(
    iso_path: &Path,
    track_index: u32,
    eq: &Arc<Mutex<EqProcessor>>,
) -> AppResult<(Option<Child>, PcmStreamSource, PathBuf)> {
    let dsf_path = extract_sacd_dsf(iso_path, track_index)?;
    let (child, source) = spawn_ffmpeg_decoder(&dsf_path, 0, None, eq)?;
    Ok((Some(child), source, dsf_path))
}

/// SACD ISO 播放入口（ffmpeg-decode feature）：ISO→DSF/DFF 由纯 Rust SACD 解码库
/// 完成，DSF/DFF→PCM 由进程内自编译 ffmpeg 完成，整条链路不派生任何外部 CLI、
/// 不依赖 sacd_extract.exe（MSIX/Store 包内不含该第三方二进制）。
/// DST 压缩区导出 DFF 交给自编译 libavcodec 的 dst 解码器；未压缩区导出 DSF。
#[cfg(all(not(target_os = "android"), feature = "ffmpeg-decode"))]
fn spawn_sacd_decoder(
    iso_path: &Path,
    track_index: u32,
    _eq: &Arc<Mutex<EqProcessor>>,
) -> AppResult<(Option<Child>, crate::player::ffmpeg_decoder::FfmpegSource, PathBuf)> {
    let dsf_path = export_sacd_dsf_native(iso_path, track_index)?;
    let source = crate::player::ffmpeg_decoder::FfmpegSource::open(&dsf_path, 0, None)?;
    Ok((None, source, dsf_path))
}

/// 启动 ffmpeg 将任意格式解码为 PCM s16le（44.1kHz 双声道）并输出到管道，
/// 返回（子进程, rodio 音源）。seek 通过 -ss 在输入端定位实现。
fn spawn_ffmpeg_decoder(
    path: &Path,
    offset_ms: u64,
    duration_ms: Option<u64>,
    eq: &Arc<Mutex<EqProcessor>>,
) -> AppResult<(Child, PcmStreamSource)> {
    let ffmpeg = resolve_ffmpeg().ok_or_else(|| {
        AppError::DependencyMissing(
            "该格式需要 FFmpeg 解码。请在「设置 → 解码组件」中安装 FFmpeg 后重试".into(),
        )
    })?;

    // 动态探测音频流参数，避免写死采样率/声道（不同格式/文件参数各异）。
    let (codec_dsd, src_rate, src_ch) = probe_audio_stream(path).unwrap_or((false, 44100, 2));
    let ext_dsd = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "dsf" | "dff"))
        .unwrap_or(false);
    let is_dsd = codec_dsd || ext_dsd;
    // 输出声道：**按源（文件头）声道数解码**，不强制 2ch——多声道文件（如 5.1 SACD
    // 解出的 6ch DSF）若被硬按 2ch 解释，样本帧会错位成噪声。设备适配（多声道→立体声
    // 下混）由 PcmStreamSource 在输出侧完成，解码链路保持源声道。
    let src_ch = src_ch.clamp(1, 8);
    // 供给 rodio 的声道：rodio 0.19 不做声道转换，设备为立体声（Windows 共享混音常态），
    // 多声道在此下混；单声道复制为双声道，立体声原样。
    let out_ch = 2;
    // 输出采样率：DSD 统一到 44.1kHz 标准率；PCM 透传源速率（探测失败回退 44.1kHz）。
    let out_rate = if is_dsd {
        44100
    } else if src_rate > 0 {
        src_rate
    } else {
        44100
    };
    // DSD：ffmpeg 8.x 对 DSD 直接输出 s16le 存在缺陷（解出的 PCM 为白噪），故先以 f32le 浮点
    // 输出（本机 ffmpeg 此路径正常），再由 Rust 量化回 i16 喂给 rodio。同时先 resample 到 44.1k
    // 再 lowpass，避免"高采样率直接低通后由 -ar 抽取"导致的混叠白噪。
    let audio_filter = if is_dsd {
        Some(format!("aresample=44100,lowpass=f={}", DSD_LOWPASS_HZ))
    } else {
        None
    };

    let mut cmd = crate::util::hidden_command(ffmpeg);
    if offset_ms > 0 {
        cmd.arg("-ss")
            .arg(format!("{:.3}", offset_ms as f64 / 1000.0));
    }
    if let Some(d) = duration_ms {
        if d > 0 {
            cmd.arg("-t")
                .arg(format!("{:.3}", d as f64 / 1000.0));
        }
    }
    cmd.arg("-v")
        .arg("error")
        .arg("-i")
        .arg(path);
    // DSD（dff/dsf）：现代 ffmpeg 的 `dsd_lsbf` 解码器已在解码阶段直接把 DSD 位流转换为
    // PCM（旧版需显式 `-af dsd` 滤镜，该滤镜已在当前 ffmpeg 主线中被移除），因此这里
    // 不再注入 `-af dsd`，交由解码器完成 DSD→PCM；缺 `dff` 解复用器的 DSDIFF 文件
    // 当前无法解码（属格式不支持），SACD 走 .dsf 链路不受影响。
    // DSD 追加 lowpass（见 audio_filter）：抑制抽取过程混叠回可闻段的超声噪声底。
    if let Some(af) = &audio_filter {
        cmd.arg("-af").arg(af);
    }
    if is_dsd {
        // DSD→PCM 经 ffmpeg 解码：ffmpeg 8.x 直接输出 s16le 会解出白噪，必须以 f32le 浮点输出
        // （本机 ffmpeg 此路径正常），再由 PcmStreamSource 量化回 i16 喂给 rodio。
        // 不指定 -ar/-ac：声道数按文件头（源）输出——5.1 DSF 输出 6ch，立体声 2ch，
        // 设备适配（下混到 2ch）由 PcmStreamSource 完成；显式 -ac 2 会让多声道帧错位成噪声。
        cmd.arg("-f")
            .arg("f32le")
            .arg("-acodec")
            .arg("pcm_f32le")
            // 显式与 `PcmStreamSource::src_channels` 对齐：ffprobe 探测失败时会
            // 回退到 2 声道假设，若此时仍让 ffmpeg 按源声道（如 7ch）输出，
            // 取样点会逐帧错位，整轨变成宽带白噪音。显式 `-ac` 让两者永远一致。
            .arg("-ac")
            .arg(src_ch.to_string())
            .arg("-")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
    } else {
        // 非 DSD：同样显式 `-ac src_ch`，与 PcmStreamSource 的 src_channels 对齐
        // （多声道 ape/wv/tta/tak/dts-in-wav 与 7ch PCM WAV 走同一语义）。
        // 设备适配（下混到立体声）仍由 PcmStreamSource 在输出侧完成。
        cmd.arg("-f")
            .arg("s16le")
            .arg("-acodec")
            .arg("pcm_s16le")
            .arg("-ar")
            .arg(out_rate.to_string())
            .arg("-ac")
            .arg(src_ch.to_string())
            .arg("-")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
    }
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW：避免解码期间弹出控制台窗口
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| AppError::Player(format!("无法启动 ffmpeg: {}", e)))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Player("无法获取 ffmpeg 输出管道".into()))?;

    Ok((
        child,
        PcmStreamSource::new(
            BufReader::new(stdout),
            src_ch,
            out_ch,
            out_rate,
            is_dsd,
            eq,
        ),
    ))
}

/// 实验室·均衡器：手写双二阶（Biquad）峰值 EQ，作用于 `PcmStreamSource` 输出帧。
///
/// 不引入新 crate，避免依赖链与体积膨胀；峰值滤波器公式源自
/// Robert Bristow-Johnson 的音频 EQ cookbook，对每个频段独立计算系数，
/// 每声道维护一组滤波器状态（避免声道间串扰）。EQ 仅在 `enabled` 时生效，
/// 关闭时原样透传，零开销。
/// 频段定义。
///
/// 序列化用 camelCase（与前端一致，见 converter.rs 的约定）；`gainDb` 保留
/// `gain_db` 别名以兼容早期写入 config.json 的旧数据——否则旧配置缺 `gainDb`
/// 字段会让整个 `AppConfig` 反序列化失败（config.rs 记录过的历史坑）。
/// 双二阶滤波器类型（RBJ cookbook）。缺省 peaking 保证旧 config.json 兼容。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EqFilterType {
    /// 峰值（原唯一类型）
    #[serde(alias = "peaking")]
    Peaking,
    /// 低频架（提升/衰减截止点以下）
    LowShelf,
    /// 高频架（提升/衰减截止点以上）
    HighShelf,
    /// 低通（滤除截止点以上）
    LowPass,
    /// 高通（滤除截止点以下）
    HighPass,
    /// 陷波（ notch，窄带衰减；gain_db 不参与）
    Notch,
}

impl Default for EqFilterType {
    fn default() -> Self {
        Self::Peaking
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EqBand {
    /// 频段中心频率（Hz）
    pub freq: f32,
    /// 增益（dB，-15 ~ +15）
    #[serde(alias = "gain_db")]
    pub gain_db: f32,
    /// Q 值（带宽，0.1 ~ 10）
    pub q: f32,
    /// 滤波器类型；旧配置缺字段时按 peaking 兼容
    #[serde(default)]
    pub filter: EqFilterType,
}

/// 均衡器配置：频段列表 + 总开关 + 输出增益（make-up gain）
///
/// 历史 bug（与 ReplayGainConfig 同源）：struct 级未加 `#[serde(default)]`，
/// 前端只发 `{"eq": {"enabled": true}}`（缺 `bands` 字段）时 serde 报 missing field，
/// 连带整个 settings_save 反序列化失败，libraryDirs 等所有用户配置一起被清空。
/// 这次补上 struct 级 default，让 `bands` 缺字段时回落 Default 里的 10 段预设。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EqConfig {
    pub enabled: bool,
    pub bands: Vec<EqBand>,
    /// 输出增益（dB，-12 ~ +12）：提升多段时为防削波可由用户压低，默认 0 保持现状
    #[serde(default, alias = "output_gain")]
    pub output_gain_db: f32,
    /// A/B 旁通：保留全部参数，仅临时旁路 EQ（干湿渐变，切换无爆音）
    #[serde(default)]
    pub bypass: bool,
    /// 交叉馈送（Bauer 式）：把对声道经延迟+低通后少量混入，缓解耳机听感"头中效应"
    #[serde(default)]
    pub crossfeed: CrossfeedConfig,
    /// 自动 EQ（LMS 自适应跟踪）：默认关闭，旧配置缺字段时安全回落。
    #[serde(default)]
    pub auto_eq: AutoEqConfig,
}

/// 交叉馈送配置：强度 0-100（0=关闭）。延迟/低通按耳机空间化经验值固定，
/// 仅暴露强度一个旋钮，避免用户调出相位抵消。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CrossfeedConfig {
    pub enabled: bool,
    /// 强度 0-100：混入对声道的比例（0.0 ~ 0.5）
    pub level: u8,
}

impl Default for CrossfeedConfig {
    fn default() -> Self {
        Self { enabled: false, level: 30 }
    }
}

impl Default for EqConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            output_gain_db: 0.0,
            bypass: false,
            crossfeed: CrossfeedConfig::default(),
            auto_eq: AutoEqConfig::default(),
            bands: vec![
                EqBand { freq: 60.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::LowShelf },
                EqBand { freq: 170.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::Peaking },
                EqBand { freq: 310.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::Peaking },
                EqBand { freq: 600.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::Peaking },
                EqBand { freq: 1000.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::Peaking },
                EqBand { freq: 3000.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::Peaking },
                EqBand { freq: 6000.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::Peaking },
                EqBand { freq: 12000.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::Peaking },
                EqBand { freq: 14000.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::Peaking },
                EqBand { freq: 16000.0, gain_db: 0.0, q: 1.0, filter: EqFilterType::HighShelf },
            ],
        }
    }
}

/// 系数插值长度（样本数）：44.1kHz 下约 23ms——足够平滑到听不出爆音，
/// 又短到拖动滑块时反馈即时。
const EQ_RAMP_SAMPLES: u32 = 1024;

/// 双二阶滤波器（峰值 EQ）：每声道每频段一套状态。
///
/// 系数带**斜坡过渡**：`retune` 只更新目标系数并启动插值，**不重置滤波器状态**
/// （x1/x2/y1/y2）。旧实现 `*self = Self::new(...)` 会把状态清零，滤波器输出从
/// 当前值瞬间跳到 0，高频段表现为明显「啪」声——实时拖动 EQ 滑块时每动一次响一次。
/// 改为在 `EQ_RAMP_SAMPLES` 个样本内线性插值，状态与相位连续，听感平滑。
#[derive(Debug, Clone)]
struct Biquad {
    b0: f32, b1: f32, b2: f32,
    a1: f32, a2: f32,
    /// 目标系数（`retune` 后逐步逼近）
    t_b0: f32, t_b1: f32, t_b2: f32, t_a1: f32, t_a2: f32,
    /// 插值起点系数
    s_b0: f32, s_b1: f32, s_b2: f32, s_a1: f32, s_a2: f32,
    /// 插值进度（已处理样本数）与总长度（0 = 无需插值）
    ramp: u32,
    ramp_len: u32,
    x1: f32, x2: f32,
    y1: f32, y2: f32,
}

impl Biquad {
    fn new(sample_rate: u32, band: &EqBand) -> Self {
        let (b0, b1, b2, a1, a2) = biquad_coeffs(sample_rate, band);
        Self {
            b0, b1, b2, a1, a2,
            t_b0: b0, t_b1: b1, t_b2: b2, t_a1: a1, t_a2: a2,
            s_b0: b0, s_b1: b1, s_b2: b2, s_a1: a1, s_a2: a2,
            ramp: 0, ramp_len: 0,
            x1: 0.0, x2: 0.0, y1: 0.0, y2: 0.0,
        }
    }

    /// 更新目标系数并启动插值（保留滤波器状态，避免爆音）
    fn retune(&mut self, sample_rate: u32, band: &EqBand) {
        let (b0, b1, b2, a1, a2) = biquad_coeffs(sample_rate, band);
        self.s_b0 = self.b0;
        self.s_b1 = self.b1;
        self.s_b2 = self.b2;
        self.s_a1 = self.a1;
        self.s_a2 = self.a2;
        self.t_b0 = b0;
        self.t_b1 = b1;
        self.t_b2 = b2;
        self.t_a1 = a1;
        self.t_a2 = a2;
        self.ramp = 0;
        self.ramp_len = EQ_RAMP_SAMPLES;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        if self.ramp < self.ramp_len {
            self.ramp += 1;
            let t = self.ramp as f32 / self.ramp_len as f32;
            self.b0 = self.s_b0 + (self.t_b0 - self.s_b0) * t;
            self.b1 = self.s_b1 + (self.t_b1 - self.s_b1) * t;
            self.b2 = self.s_b2 + (self.t_b2 - self.s_b2) * t;
            self.a1 = self.s_a1 + (self.t_a1 - self.s_a1) * t;
            self.a2 = self.s_a2 + (self.t_a2 - self.s_a2) * t;
        }
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// 各类双二阶滤波器系数（RBJ cookbook），返回按 a0 归一化后的 (b0, b1, b2, a1, a2)。
/// 全部在 f64 下计算再转 f32，避免低采样率/极端 Q 下精度损失。
fn biquad_coeffs(sample_rate: u32, band: &EqBand) -> (f32, f32, f32, f32, f32) {
    // 中心频率必须低于 Nyquist，否则 w0 越过 π 使滤波器反转/失稳
    let nyquist = sample_rate as f64 / 2.0;
    let f0 = (band.freq as f64).clamp(20.0, (nyquist * 0.98).max(21.0)) / sample_rate as f64;
    let gain_db = band.gain_db.clamp(-15.0, 15.0) as f64;
    let q = band.q.clamp(0.1, 10.0) as f64;
    let w0 = 2.0 * PI * f0;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let a = 10.0f64.powf(gain_db / 40.0);

    // (b0,b1,b2,a0,a1,a2)，末尾统一除以 a0
    let (b0, b1, b2, a0, a1, a2) = match band.filter {
        EqFilterType::Peaking => {
            let alpha = sin_w0 / (2.0 * q);
            (
                1.0 + alpha * a,
                -2.0 * cos_w0,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos_w0,
                1.0 - alpha / a,
            )
        }
        EqFilterType::LowShelf => {
            // shelf slope S 用 Q 折算：S=1 最大平坦；alpha = sin(w0)/2 * sqrt((A+1/A)(1/S-1)+2)
            let s = q.clamp(0.1, 1.0);
            let alpha = sin_w0 / 2.0 * (((a + 1.0 / a) * (1.0 / s - 1.0)) + 2.0).sqrt();
            let two_sqrt_a = 2.0 * a.sqrt();
            (
                a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a * alpha),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a * alpha),
                (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a * alpha,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a * alpha,
            )
        }
        EqFilterType::HighShelf => {
            let s = q.clamp(0.1, 1.0);
            let alpha = sin_w0 / 2.0 * (((a + 1.0 / a) * (1.0 / s - 1.0)) + 2.0).sqrt();
            let two_sqrt_a = 2.0 * a.sqrt();
            (
                a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a * alpha),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a * alpha),
                (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a * alpha,
                2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a * alpha,
            )
        }
        EqFilterType::LowPass => {
            let alpha = sin_w0 / (2.0 * q);
            let one_minus_cos = 1.0 - cos_w0;
            (
                one_minus_cos / 2.0,
                one_minus_cos,
                one_minus_cos / 2.0,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            )
        }
        EqFilterType::HighPass => {
            let alpha = sin_w0 / (2.0 * q);
            let one_plus_cos = 1.0 + cos_w0;
            (
                one_plus_cos / 2.0,
                -one_plus_cos,
                one_plus_cos / 2.0,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            )
        }
        EqFilterType::Notch => {
            let alpha = sin_w0 / (2.0 * q);
            (
                1.0,
                -2.0 * cos_w0,
                1.0,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            )
        }
    };

    let coeffs = (
        (b0 / a0) as f32,
        (b1 / a0) as f32,
        (b2 / a0) as f32,
        (a1 / a0) as f32,
        (a2 / a0) as f32,
    );
    // 脏配置 / 极端 Q 可能算出 NaN 或 Inf；一旦进入 IIR 状态会持续污染输出。
    // 出现非有限系数时退化为单位传递（y = x），保证播放静默安全。
    if coeffs.0.is_finite()
        && coeffs.1.is_finite()
        && coeffs.2.is_finite()
        && coeffs.3.is_finite()
        && coeffs.4.is_finite()
    {
        coeffs
    } else {
        (1.0, 0.0, 0.0, 0.0, 0.0)
    }
}

/// 干/湿混合斜坡长度（样本数）：~11ms@44.1k，开关 EQ 时交叉淡化无爆音。
const EQ_MIX_RAMP_SAMPLES: u32 = 512;

/// 温和软限幅：|x|≤1 近似线性；|x|>1 做饱和压缩（渐近线 2.0），取代原先的硬 `clamp`，
/// 消除多段提升时临界削波的方波感——这是「稳定完整」的关键音质兜底。
#[inline]
fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    let v = if a <= 1.0 {
        a
    } else {
        1.0 + (a - 1.0) * 2.0 / (1.0 + 2.0 * (a - 1.0))
    };
    x.signum() * v
}

/// dB → 线性增益（0dB = 1.0），区间夹紧避免极端值。
#[inline]
fn db_to_linear(db: f32) -> f32 {
    10.0f32.powf(db.clamp(-24.0, 24.0) / 20.0)
}

/// 交叉馈送处理器（Bauer 简化式）：把对声道经短延迟 + 一阶低通后少量混入本声道，
/// 缓解耳机听感的"头中效应"。关闭时零开销直通。
///
/// 性能：每帧每声道约 10 次浮点运算；在 `EqSource::refill()` 的批量循环内处理，
/// 与 EQ 共用一次加锁，不额外引入锁或分配。低性能档（车机欠载）自动旁通。
#[derive(Debug, Clone)]
pub struct CrossfeedProcessor {
    enabled: bool,
    /// 混合比例（0 ~ 0.5）
    level: f32,
    /// 每声道的短延迟线（样本），长度按采样率动态分配
    delay: [Vec<f32>; 2],
    delay_pos: [usize; 2],
    /// 一阶低通状态（每声道）
    lp: [f32; 2],
    /// 低通系数（由采样率与截止频率算，截止 ~700Hz 模拟头部遮蔽）
    lp_alpha: f32,
    delay_len: usize,
}

impl CrossfeedProcessor {
    fn new(config: &CrossfeedConfig, sample_rate: u32) -> Self {
        let delay_len = ((sample_rate as f32 * 0.0018) as usize).clamp(32, 256);
        // 一阶 IIR 低通：alpha = 1 - exp(-2π fc / sr)，fc=700Hz
        let lp_alpha = 1.0 - (-2.0 * std::f32::consts::PI * 700.0 / sample_rate as f32).exp();
        Self {
            enabled: config.enabled && config.level > 0,
            level: (config.level as f32 / 100.0).min(0.5),
            delay: [vec![0.0; delay_len], vec![0.0; delay_len]],
            delay_pos: [0, 0],
            lp: [0.0, 0.0],
            lp_alpha,
            delay_len,
        }
    }

    #[inline]
    fn active(&self) -> bool {
        self.enabled
            && crate::player::performance::crossfeed_allowed()
    }

    /// 对一帧交错样本就地应用交叉馈送。`channels` > 2 时只处理前两个声道。
    #[inline]
    fn process_frame(&mut self, frame: &mut [i16]) {
        if !self.active() || frame.len() < 2 {
            return;
        }
        let l = frame[0] as f32 / 32768.0;
        let r = frame[1] as f32 / 32768.0;

        // 取对声道延迟样本（环形）
        let d_r = self.delay[1][self.delay_pos[1]];
        let d_l = self.delay[0][self.delay_pos[0]];
        // 一阶低通（模拟头部对高频的遮蔽）
        self.lp[0] += self.lp_alpha * (d_r - self.lp[0]);
        self.lp[1] += self.lp_alpha * (d_l - self.lp[1]);
        // 写本声道延迟线
        self.delay[0][self.delay_pos[0]] = l;
        self.delay[1][self.delay_pos[1]] = r;
        self.delay_pos[0] = (self.delay_pos[0] + 1) % self.delay_len;
        self.delay_pos[1] = (self.delay_pos[1] + 1) % self.delay_len;

        // 混入对声道（保持总能量：本声道略微衰减）
        let dry = 1.0 - self.level * 0.5;
        let out_l = l * dry + self.lp[0] * self.level;
        let out_r = r * dry + self.lp[1] * self.level;
        frame[0] = (out_l.clamp(-1.0, 1.0) * 32768.0) as i16;
        frame[1] = (out_r.clamp(-1.0, 1.0) * 32768.0) as i16;
    }
}

/// 均衡器处理器：对交错 i16 样本帧逐声道应用 biquad EQ。
///
/// 三重稳定性设计：
///  1. **干/湿交叉淡化**：`mix` 随 `config.enabled` 斜坡（开关无爆音）；
///  2. **输出增益（用户可调 make-up gain）**：提升多段时为防削波可由用户压低，默认 0dB 保持现状；
///  3. **软限幅兜底**：任何残余溢出走 `soft_clip` 而非硬削波，避免方波失真。
#[derive(Debug, Clone)]
pub struct EqProcessor {
    config: EqConfig,
    sample_rate: u32,
    channels: u16,
    /// 每声道每频段一组 biquad 状态
    filters: Vec<Vec<Biquad>>,
    /// 输出增益（线性，由 config.output_gain_db 换算），默认 1.0
    output_gain: f32,
    /// 干/湿混合系数（0=直通，1=完全 EQ）；开关时斜坡过渡
    mix: f32,
    /// 混合目标（随 config.enabled / config.bypass 变化）
    mix_target: f32,
    /// A/B 旁通：为 true 时保留频段与限制器配置，只把 EQ 干湿比降为 0（无缝对比）
    bypass: bool,
    /// 真峰值限制器（EQ 之后最后一级保护）
    limiter: LimiterProcessor,
    /// 交叉馈送（EQ 之后、软限幅之前）
    crossfeed: CrossfeedProcessor,
    /// 自动 EQ 控制器：预分配状态，音频线程只做观测/自适应，不分配内存。
    auto_eq: AdaptiveEq,
}

impl EqProcessor {
    pub fn new(sample_rate: u32, channels: u16, config: &EqConfig) -> Self {
        let mut p = Self {
            config: config.clone(),
            sample_rate,
            channels,
            filters: Vec::new(),
            output_gain: db_to_linear(config.output_gain_db),
            mix: if config.enabled && !config.bypass { 1.0 } else { 0.0 },
            mix_target: if config.enabled && !config.bypass { 1.0 } else { 0.0 },
            bypass: config.bypass,
            limiter: LimiterProcessor::new(&LimiterConfig::default()),
            crossfeed: CrossfeedProcessor::new(&config.crossfeed, sample_rate),
            auto_eq: AdaptiveEq::new(
                &config.auto_eq,
                &config.bands.iter().map(|b| b.freq).collect::<Vec<_>>(),
                sample_rate,
            ),
        };
        // 新建即立即生效（无前值可插值）
        p.rebuild_filters(false);
        p
    }

    /// 用户曲线 + 自动 EQ 偏移后的实际生效频段。
    /// 用户保存的 `config.bands` 不被改写；自动模式只叠加 LMS 学到的相对偏移。
    fn effective_bands(&self) -> Vec<EqBand> {
        if !self.auto_eq.is_enabled() {
            return self.config.bands.clone();
        }
        self.config
            .bands
            .iter()
            .enumerate()
            .map(|(i, band)| {
                let mut effective = band.clone();
                effective.gain_db = (band.gain_db + self.auto_eq.gain_offset_db(i)).clamp(-15.0, 15.0);
                effective
            })
            .collect()
    }

    /// 观测一批样本并在到达自适应周期时更新 EQ 系数（走既有斜坡，不中断音频流）。
    /// 调用点必须在 EQ 处理之前，保证分析的是用户原始信号而非 EQ 输出。
    pub fn observe_and_adapt(&mut self, samples: &[i16], channels: usize) {
        if !self.auto_eq.is_enabled() {
            return;
        }
        self.auto_eq.observe(samples, channels);
        if self.auto_eq.adapt_due() {
            self.rebuild_filters(true);
        }
    }

    /// 按当前 `sample_rate` / `channels` / `config` 重建（或重新调谐）滤波器组。
    ///
    /// `ramp = true` 走系数插值，用于**实时改参数**（在播曲目不中断、无爆音）；
    /// `ramp = false` 立即生效，用于新建与换轨。
    ///
    /// 注意：旧实现在构造时对所有频段一律用 `config.bands[0]` 调谐——10 个滤波器
    /// 全是同一个 60Hz 峰值，等于整段 EQ 失效。此处按下标取各自频段。
    fn rebuild_filters(&mut self, ramp: bool) {
        let effective = self.effective_bands();
        let channels = self.channels as usize;
        let bands = effective.len();
        let shape_ok =
            self.filters.len() == channels && self.filters.iter().all(|c| c.len() == bands);
        if !shape_ok {
            // 结构变化（声道数 / 频段数不同，典型场景：单声道 MP3 → 立体声 FLAC 的
            // 交叉淡化）。旧实现直接 Biquad::new，IIR 延迟状态被清零，正在淡出的
            // 旧轨在每个滤波器上瞬间跳到 0 —— 表现为切歌那几秒的白噪/咔哒。
            // 这里按「同声道同频段」继承旧状态，并把新系数作为斜坡目标。
            let old = std::mem::take(&mut self.filters);
            self.filters = (0..channels)
                .map(|c| {
                    (0..bands)
                        .map(|b| {
                            let mut f = Biquad::new(self.sample_rate, &effective[b]);
                            if let Some(prev) = old.get(c).and_then(|v| v.get(b)) {
                                f.x1 = prev.x1;
                                f.x2 = prev.x2;
                                f.y1 = prev.y1;
                                f.y2 = prev.y2;
                                f.b0 = prev.b0;
                                f.b1 = prev.b1;
                                f.b2 = prev.b2;
                                f.a1 = prev.a1;
                                f.a2 = prev.a2;
                                f.s_b0 = prev.b0;
                                f.s_b1 = prev.b1;
                                f.s_b2 = prev.b2;
                                f.s_a1 = prev.a1;
                                f.s_a2 = prev.a2;
                                f.ramp = 0;
                                f.ramp_len = EQ_RAMP_SAMPLES;
                            }
                            f
                        })
                        .collect()
                })
                .collect();
            return;
        }
        for c in 0..channels {
            for b in 0..bands {
                if ramp {
                    self.filters[c][b].retune(self.sample_rate, &effective[b]);
                } else {
                    self.filters[c][b] = Biquad::new(self.sample_rate, &effective[b]);
                }
            }
        }
    }

    /// 更新配置（频段参数 / 总开关 / 输出增益变化时调用）。走系数插值，正在播放立即生效。
    pub fn set_config(&mut self, config: &EqConfig) {
        let freqs: Vec<f32> = config.bands.iter().map(|b| b.freq).collect();
        self.auto_eq.set_config(&config.auto_eq, &freqs, self.sample_rate);
        self.config = config.clone();
        self.output_gain = db_to_linear(config.output_gain_db);
        self.bypass = config.bypass;
        self.mix_target = if config.enabled && !config.bypass { 1.0 } else { 0.0 };
        self.crossfeed = CrossfeedProcessor::new(&config.crossfeed, self.sample_rate);
        self.rebuild_filters(true);
    }

    /// 实时更新真峰值限制器配置（在播立即生效，不重建播放链）。
    pub fn set_limiter(&mut self, cfg: &LimiterConfig) {
        self.limiter.set_config(cfg);
    }

    /// 当前限制器配置（新建播放链专属 EQ 实例时复制用）。
    pub fn limiter_config(&self) -> LimiterConfig {
        self.limiter.config().clone()
    }

    /// 引擎线程定期取走限制器统计（无样本时返回 None）。
    /// 每条播放链各有实例，由调用方聚合成全局原子量供前端削波指示读取。
    pub fn take_limiter_status(&mut self) -> Option<crate::player::limiter::LimiterStatus> {
        if self.limiter.sample_count() == 0 {
            return None;
        }
        Some(self.limiter.take_status())
    }

    /// 采样率 / 声道数变化时重新调谐。
    ///
    /// 原生解码（`rodio::Decoder`）的采样率与声道数**逐文件不同**（48000 / 96000 /
    /// 单声道 / 5.1 皆可能），而滤波器系数必须由实际速率算出，故换轨时必须重调。
    pub fn reconfigure(&mut self, sample_rate: u32, channels: u16, config: &EqConfig) {
        // 切歌时新旧两轨共享同一个 EqProcessor，且旧轨仍在淡出。任何滤波器状态
        // 清零（Biquad::new）都会让淡出中的旧轨产生不连续 → 白噪声/咔哒。
        // 因此这里**始终走 retune（系数插值 + 保留延迟状态）**，包括采样率变化：
        // 状态虽来自旧采样率，但连续；比零状态重建的爆音好得多。数毫秒后即收敛。
        let rate_changed = sample_rate != self.sample_rate;
        self.sample_rate = sample_rate;
        self.channels = channels;
        let freqs: Vec<f32> = config.bands.iter().map(|b| b.freq).collect();
        self.auto_eq.set_config(&config.auto_eq, &freqs, sample_rate);
        self.config = config.clone();
        self.output_gain = db_to_linear(config.output_gain_db);
        self.bypass = config.bypass;
        self.mix_target = if config.enabled && !config.bypass { 1.0 } else { 0.0 };
        if rate_changed {
            // 交叉馈送的延迟线长度依赖采样率；重建会有一次瞬态，但它只在显式启用时生效，
            // 且混音量很低，不构成白噪音源。
            self.crossfeed = CrossfeedProcessor::new(&config.crossfeed, sample_rate);
        }
        self.rebuild_filters(true);
    }

    /// 干/湿混合系数每样本逼近目标，开关 EQ 时平滑无爆音。
    #[inline]
    fn step_mix(&mut self) {
        let diff = self.mix_target - self.mix;
        if diff.abs() < f32::EPSILON {
            self.mix = self.mix_target;
            return;
        }
        let step = 1.0 / EQ_MIX_RAMP_SAMPLES as f32;
        self.mix += diff.signum() * step;
        if (self.mix_target - self.mix).abs() < step {
            self.mix = self.mix_target;
        }
    }

    /// 处理单个样本：滤波 → 输出增益 → 干/湿交叉淡化 → 软限幅 → i16。
    #[inline]
    fn process_one(&mut self, ch: usize, sample: i16) -> i16 {
        let x = sample as f32 / 32768.0;
        self.step_mix();
        let mut y = x;
        // 旁通 / 关闭时零滤波开销，但限制器仍在最后一级保护（A/B 只对比 EQ）
        if self.mix > 0.0 && ch < self.filters.len() {
            for f in self.filters[ch].iter_mut() {
                y = f.process(y);
            }
            y *= self.output_gain;
            y = x * (1.0 - self.mix) + y * self.mix;
        }
        let out = soft_clip(y);
        let out = self.limiter.process(out, self.sample_rate);
        (out * 32768.0).clamp(-32768.0, 32767.0) as i16
    }

    /// 当前是否完全旁通（EQ 与限制器均不生效）：批量处理时可跳过逐样本运算。
    #[inline]
    pub fn is_passthrough(&self) -> bool {
        self.mix <= 0.0 && self.mix_target <= 0.0 && !self.limiter.is_enabled()
    }

    /// 对交错样本切片就地应用交叉馈送（帧边界由 channels 决定）。
    /// 在 EQ 之后调用；关闭时零开销。
    pub fn process_crossfeed_interleaved(&mut self, samples: &mut [i16]) {
        if !self.crossfeed.active() || self.channels != 2 {
            return;
        }
        for frame in samples.chunks_exact_mut(2) {
            self.crossfeed.process_frame(frame);
        }
    }

    /// 供 `EqSource::refill()` 使用：批次起点声道可能不是 0，
    /// 按交错顺序逐对处理（i 与 i+1 即一帧），保持 L/R 配对正确。
    #[inline]
    pub fn process_crossfeed_batch(&mut self, samples: &mut [i16], start_ch: usize) {
        if !self.crossfeed.active() || self.channels != 2 {
            return;
        }
        // start_ch=0：帧为 (0,1)(2,3)...；start_ch=1：帧为 (1,0)(3,2)...
        let mut i = if start_ch == 0 { 0 } else { 1 };
        while i + 1 < samples.len() {
            let a = samples[i];
            let b = samples[i + 1];
            let mut pair = if start_ch == 0 { [a, b] } else { [b, a] };
            self.crossfeed.process_frame(&mut pair);
            if start_ch == 0 {
                samples[i] = pair[0];
                samples[i + 1] = pair[1];
            } else {
                samples[i] = pair[1];
                samples[i + 1] = pair[0];
            }
            i += 2;
        }
    }

    #[inline]
    /// 处理**单个**交错样本（供 `EqSource` 逐样本调用）；`ch` 为声道索引。
    /// 原生链路逐样本，与 `process_interleaved` 共用滤波器状态。
    #[inline]
    pub fn process_sample(&mut self, ch: usize, sample: i16) -> i16 {
        if self.channels == 0 || ch >= self.filters.len() {
            return sample;
        }
        self.process_one(ch, sample)
    }

    /// 对交错 i16 样本切片（长度 = channels * n_frames）就地应用 EQ。
    /// 返回处理后的样本数（与输入相同）。
    pub fn process_interleaved(&mut self, samples: &mut [i16]) {
        if self.channels == 0 {
            return;
        }
        let ch_count = self.channels as usize;
        // 自适应观测必须在 EQ 改写样本之前，跟踪的是用户原始信号频谱。
        self.observe_and_adapt(samples, ch_count);
        let eq_active = self.mix > 0.0 || self.mix_target > 0.0 || self.limiter.is_enabled();
        if eq_active {
            let ch = self.channels as usize;
            for frame in samples.chunks_mut(ch) {
                for (c, sample) in frame.iter_mut().enumerate() {
                    *sample = self.process_one(c, *sample);
                }
            }
        }
        // 交叉馈送独立于 EQ 开关：即使 EQ 关闭也可单独启用
        self.process_crossfeed_interleaved(samples);
    }
}

/// 每条播放链必须持有**独立**的 EQ 滤波器状态。
///
/// 交叉淡化期间新旧两轨同时发声，若共用同一个 `EqProcessor`，两条链路的样本
/// 会交替更新同一组 IIR 状态：静音轨也会输出另一轨的衰减尾巴，多段 EQ 叠加后
/// 听感就是切歌时的白噪/沙沙声。这里以弱引用登记表管理所有存活实例，
/// `set_eq` / `set_limiter` 会把配置推送给它们，实现「状态隔离、配置统一」。
static EQ_INSTANCES: OnceLock<Mutex<Vec<Weak<Mutex<EqProcessor>>>>> = OnceLock::new();

fn eq_registry() -> &'static Mutex<Vec<Weak<Mutex<EqProcessor>>>> {
    EQ_INSTANCES.get_or_init(|| Mutex::new(Vec::new()))
}

fn register_eq_instance(eq: &Arc<Mutex<EqProcessor>>) {
    if let Ok(mut reg) = eq_registry().lock() {
        reg.retain(|w| w.upgrade().is_some());
        reg.push(Arc::downgrade(eq));
    }
}

/// 按本链路的实际采样率/声道数新建一份 EQ 状态，并从 master 复制当前配置。
fn new_eq_instance(
    master: &Arc<Mutex<EqProcessor>>,
    rate: u32,
    channels: u16,
) -> Arc<Mutex<EqProcessor>> {
    let (cfg, limiter_cfg) = {
        let m = master.lock().unwrap_or_else(|e| e.into_inner());
        (m.config.clone(), m.limiter_config())
    };
    let mut p = EqProcessor::new(rate, channels, &cfg);
    p.set_limiter(&limiter_cfg);
    let instance = Arc::new(Mutex::new(p));
    register_eq_instance(&instance);
    instance
}

/// 遍历所有存活的 EQ 实例（含 master）。回调内会加锁实例，故不要在回调中
/// 再次访问注册表。
fn for_each_eq_instance(mut f: impl FnMut(&Mutex<EqProcessor>)) {
    let Ok(reg) = eq_registry().lock() else { return };
    for weak in reg.iter() {
        if let Some(instance) = weak.upgrade() {
            f(&instance);
        }
    }
}

/// 通用 EQ 包装源：为**任意** `Source<Item = i16>` 套上均衡器。
///
/// 存在的理由：原生解码分支（`rodio::Decoder`，mp3/flac/wav/ogg 等）此前直接进
/// sink，**完全绕过 EQ**——同一份 EQ 设置对 DSF 生效、对 flac 毫无作用，行为不
/// 一致且难以察觉。这里把解码器包一层，在其 `Iterator::next` 里逐样本应用同一组
/// 滤波器，两条链路共用同一个 `EqProcessor`。
///
/// 声道轮换由 `ch_pos` 维护：rodio 的 `Iterator` 产出交错样本，故按 `channels()`
/// 取模决定当前样本属于哪个声道。
pub struct EqSource<S> {
    inner: S,
    /// 本链路专属的 EQ 状态；与正在淡出的旧轨完全隔离。
    eq: Arc<Mutex<EqProcessor>>,
    channels: u16,
    ch_pos: usize,
    /// 批量处理缓冲：每 512 个交错样本只加一次锁，避免 48k 立体声下
    /// 每秒近 10 万次 lock/unlock 挤占音频回调线程预算。
    batch: [i16; 512],
    batch_len: usize,
    batch_pos: usize,
}

const EQ_SOURCE_BATCH: usize = 512;

impl<S> EqSource<S>
where
    S: rodio::Source<Item = i16>,
{
    /// 包装一个音源，并按该音源的**实际**采样率 / 声道数建立独立 EQ 状态。
    ///
    /// 原生解码的速率与声道数逐文件不同（48000 / 96000 / 单声道 / 5.1 皆可能），
    /// 而 biquad 系数必须由真实速率算出，故每条链路都按自身参数构建，绝不在
    /// 旧轨仍在淡出时改动它的滤波器状态。
    pub fn new(inner: S, master: &Arc<Mutex<EqProcessor>>) -> Self {
        let channels = inner.channels();
        let rate = inner.sample_rate();
        let eq = new_eq_instance(master, rate, channels);
        Self {
            inner,
            eq,
            channels,
            ch_pos: 0,
            batch: [0; EQ_SOURCE_BATCH],
            batch_len: 0,
            batch_pos: 0,
        }
    }

    /// 取下一批样本并一次性处理；返回本批有效样本数。
    fn refill(&mut self) -> usize {
        let mut n = 0;
        while n < EQ_SOURCE_BATCH {
            let Some(sample) = self.inner.next() else { break };
            self.batch[n] = sample;
            n += 1;
        }
        if n == 0 {
            return 0;
        }
        let ch_count = self.channels.max(1) as usize;
        let start_ch = self.ch_pos;
        let mut eq = self.eq.lock().unwrap_or_else(|e| e.into_inner());
        // 与 EqProcessor::process_interleaved 同语义：先观测原始样本，再写 EQ。
        eq.observe_and_adapt(&self.batch[..n], ch_count);
        if !eq.is_passthrough() {
            for (i, sample) in self.batch[..n].iter_mut().enumerate() {
                let ch = (start_ch + i) % ch_count;
                *sample = eq.process_sample(ch, *sample);
            }
        }
        // 交叉馈送：与 EQ 共用本次加锁，按批次起始声道正确配对 L/R
        eq.process_crossfeed_batch(&mut self.batch[..n], start_ch);
        drop(eq);
        self.ch_pos = (start_ch + n) % ch_count;
        self.batch_len = n;
        self.batch_pos = 0;
        n
    }
}

impl<S> Iterator for EqSource<S>
where
    S: rodio::Source<Item = i16>,
{
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        if self.batch_pos >= self.batch_len && self.refill() == 0 {
            return None;
        }
        let sample = self.batch[self.batch_pos];
        self.batch_pos += 1;
        Some(sample)
    }
}

impl<S> rodio::Source for EqSource<S>
where
    S: rodio::Source<Item = i16>,
{
    fn current_frame_len(&self) -> Option<usize> {
        self.inner.current_frame_len()
    }
    fn channels(&self) -> u16 {
        self.inner.channels()
    }
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}

/// ffmpeg PCM 管道音源（s16le / f32le 交错样本 → rodio::Source）
///
/// 内部缓冲大块样本（默认 8192 样本），避免逐样本 read 导致的高频 syscall 与混音线程欠载
/// （表现为爆音/杂音）。
///
/// `float_input`：ffmpeg 8.x 对 DSD 直接输出 `s16le` 存在缺陷（解出的 PCM 为白噪），须以
/// `f32le` 浮点输出（本机 ffmpeg 此路径正常），此处再把 f32 量化回 i16 喂给 rodio。
///
/// 声道语义（v2.0.1 修复）：`src_channels` = ffmpeg 实际输出的声道数（来自文件头探测，
/// 5.1 DSF 为 6、立体声为 2）；`channels` = 供给 rodio 的声道数（设备适配后）。
/// 旧实现把多声道流硬按 2ch 解释（帧错位成噪声），现在改为**按源声道解码**，仅在输出侧
/// 按设备声道下混/上混（5.1→立体声走 ITU-R BS.775 系数，单声道复制到双声道）。
struct PcmStreamSource {
    reader: BufReader<ChildStdout>,
    /// ffmpeg 输出（源）声道数
    src_channels: u16,
    /// 供给 rodio 的声道数（设备适配后）
    channels: u16,
    sample_rate: u32,
    /// 解码输出是否为 f32le（DSD 解码走此路径以避免 s16le 白噪缺陷）
    float_input: bool,
    /// 解码输出的样本缓冲（i16，按 src_channels 交错）
    buffer: Vec<i16>,
    /// 当前缓冲读取位置
    pos: usize,
    /// 是否到达流末尾
    eof: bool,
    /// 声道适配 + EQ 后的批缓冲（长度 = channels × n_frames，一次填充约 512 样本）
    /// 由 next() 逐样本消费，攒批后只加一次 EQ 锁。
    out_frame: Vec<i16>,
    /// out_frame 内的读取位置
    out_pos: usize,
    /// 上次 read 不足一个完整样本的残余字节（跨块拼接，保证字节对齐）
    residual: Vec<u8>,
    /// 管道 read 的目标字节缓冲（字段复用，避免热路径每次分配 16~32KB）
    read_bytes: Vec<u8>,
    /// 拼接 residual + read_bytes 的工作缓冲（字段复用，避免每次分配）
    work_bytes: Vec<u8>,
    /// 本链路专属的均衡器状态（未启用时原样透传，零开销）。
    ///
    /// 与 `RodioEngine` 的配置源分离：引擎改 EQ 时经注册表下发给所有存活实例，
    /// 在播立即生效；同时避免交叉淡化时新旧轨共用 IIR 状态产生白噪。
    eq: Arc<Mutex<EqProcessor>>,
}

impl PcmStreamSource {
    const CHUNK_SAMPLES: usize = 8192;
    /// EQ 批缓冲目标样本数（交错样本，须为声道数整数倍，故实际向下取整到帧边界）
    const OUT_BATCH_SAMPLES: usize = 512;

    fn new(
        reader: BufReader<ChildStdout>,
        src_channels: u16,
        channels: u16,
        sample_rate: u32,
        float_input: bool,
        master: &Arc<Mutex<EqProcessor>>,
    ) -> Self {
        // 按本流的实际速率/声道数建立独立 EQ 状态（ffmpeg 链路速率由探测结果决定）。
        let eq = new_eq_instance(master, sample_rate, channels);
        Self {
            reader,
            src_channels: src_channels.max(1),
            channels: channels.max(1),
            sample_rate,
            float_input,
            buffer: Vec::with_capacity(Self::CHUNK_SAMPLES),
            pos: 0,
            eof: false,
            // 预分配批缓冲（channels × ~64 帧），后续 clear+extend 不再扩容
            out_frame: Vec::with_capacity(Self::OUT_BATCH_SAMPLES.max(channels as usize * 2)),
            out_pos: 0,
            residual: Vec::with_capacity(8),
            // f32le 单样本 4 字节是最大 stride，一次性按上限分配，refill 内零分配
            read_bytes: vec![0u8; Self::CHUNK_SAMPLES * 4],
            work_bytes: Vec::with_capacity(Self::CHUNK_SAMPLES * 4 + 8),
            eq,
        }
    }

    /// 从管道填充一块样本到 buffer（追加，不清空——保证跨块帧连续）；
    /// 失败/EOF 时标记 eof。
    ///
    /// 管道 `read` 不保证按样本边界返回（部分读常见于 DSD lowpass 重负载与 EOF 附近），
    /// 尾部不足一个样本的字节缓存到 `residual`，与下次读到的数据拼接后再切样本，
    /// 否则该点之后全部样本字节错位 → 整轨噪声。
    fn refill(&mut self) {
        if self.eof {
            return;
        }
        let stride = if self.float_input { 4 } else { 2 };
        // read_bytes / work_bytes 均为字段复用，热路径不再每次分配大 Vec。
        let n = match self.reader.read(&mut self.read_bytes[..Self::CHUNK_SAMPLES * stride]) {
            Ok(0) => {
                self.eof = true;
                return;
            }
            Ok(n) => n,
            Err(_) => {
                self.eof = true;
                return;
            }
        };
        // 拼接上次残余 → 取整样本 → 残余留给下次（全在复用缓冲内完成）
        self.work_bytes.clear();
        self.work_bytes.extend_from_slice(&self.residual);
        self.work_bytes.extend_from_slice(&self.read_bytes[..n]);
        let usable = self.work_bytes.len() - (self.work_bytes.len() % stride);
        self.residual.clear();
        self.residual
            .extend_from_slice(&self.work_bytes[usable..]);
        if self.float_input {
            // f32le：每个样本 4 字节；读到后量化回 i16（rodio 按 i16 消费）。
            self.buffer.extend(self.work_bytes[..usable].chunks_exact(4).map(|c| {
                let f = f32::from_le_bytes([c[0], c[1], c[2], c[3]]).clamp(-1.0, 1.0);
                (f * 32767.0) as i16
            }));
        } else {
            self.buffer.extend(
                self.work_bytes[..usable]
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]])),
            );
        }
    }

    /// 攒一批输出样本（约 OUT_BATCH_SAMPLES，向下取整到帧边界）并一次应用 EQ。
    ///
    /// 旧实现逐帧（~24000 帧/秒）lock EQ，与 EQ 设置命令争锁；这里攒批后只加一次，
    /// 音频线程锁操作降到 ~1000/秒，且 adapt 直接写入复用缓冲，无逐帧堆分配。
    fn next_frame(&mut self) -> bool {
        let src = self.src_channels as usize;
        let dst = self.channels as usize;
        let target = (Self::OUT_BATCH_SAMPLES / dst).max(1) * dst;
        self.out_frame.clear();
        self.out_pos = 0;
        loop {
            if self.out_frame.len() >= target {
                break;
            }
            if self.pos + src <= self.buffer.len() {
                let frame = &self.buffer[self.pos..self.pos + src];
                self.pos += src;
                adapt_channels_into(frame, dst, &mut self.out_frame);
                continue;
            }
            if self.eof {
                break;
            }
            // 剩余样本不足一帧：压缩已消费部分后续读，保证帧跨块连续
            if self.pos > 0 {
                self.buffer.drain(..self.pos);
                self.pos = 0;
            }
            let before = self.buffer.len();
            self.refill();
            if self.buffer.len() == before && self.eof {
                break;
            }
        }
        if self.out_frame.is_empty() {
            return false;
        }
        // EQ 关闭时 process_interleaved 内部直通、零开销；开启时整批一次加锁处理。
        self.eq
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .process_interleaved(&mut self.out_frame);
        true
    }
}

/// 把一帧 src 声道样本适配为 dst 声道（输出侧设备适配，不改解码链路）。
///
/// - 源 == 目标：原样拷贝；
/// - 单声道 → 立体声：复制；
/// - 5.1（L R C LFE Ls Rs）→ 立体声：ITU-R BS.775 下混
///   （L' = L + 0.707·C + 0.707·Ls，R' = R + 0.707·C + 0.707·Rs，LFE 不计入）；
/// - 其它多声道 → 立体声：按奇偶索引均分（保留全部声道能量，避免只取前两声丢失环绕）。
/// 兼容测试/一次性调用的便捷包装；热路径请用 `adapt_channels_into` 复用缓冲。
#[cfg(test)]
fn adapt_channels(frame: &[i16], dst: usize) -> Vec<i16> {
    let mut out = Vec::with_capacity(dst);
    adapt_channels_into(frame, dst, &mut out);
    out
}

fn adapt_channels_into(frame: &[i16], dst: usize, out: &mut Vec<i16>) {
    let src = frame.len();
    if src == dst {
        out.extend_from_slice(frame);
        return;
    }
    if dst == 2 {
        match src {
            1 => {
                out.push(frame[0]);
                out.push(frame[0]);
                return;
            }
            6 => {
                // 5.1（FL FR FC LFE BL BR）→ 立体声：中置 / 环绕以 1/√2 并入左右，
                // LFE 丢弃（低频能量并入会明显浑浊，且多数设备无独立低频通道）
                const DOWNMIX: f32 = std::f32::consts::FRAC_1_SQRT_2;
                let l = frame[0] as f32 + DOWNMIX * (frame[2] as f32 + frame[4] as f32);
                let r = frame[1] as f32 + DOWNMIX * (frame[2] as f32 + frame[5] as f32);
                out.push(clamp_i16(l));
                out.push(clamp_i16(r));
                return;
            }
            7 => {
                // 6.1（FL FR FC LFE BL BR FLC）→ 立体声：与 5.1 同规则，
                // 前中左（FLC）以 0.5 权重并入左右；LFE 丢弃。
                const DOWNMIX: f32 = std::f32::consts::FRAC_1_SQRT_2;
                let center_l = 0.5 * frame[6] as f32;
                let l = frame[0] as f32 + DOWNMIX * (frame[2] as f32 + frame[4] as f32) + center_l;
                let r = frame[1] as f32 + DOWNMIX * (frame[2] as f32 + frame[5] as f32) + center_l;
                out.push(clamp_i16(l));
                out.push(clamp_i16(r));
                return;
            }
            8 => {
                // 7.1（FL FR FC LFE BL BR SL SR）→ 立体声：侧环绕并入同侧
                const DOWNMIX: f32 = std::f32::consts::FRAC_1_SQRT_2;
                let l = frame[0] as f32
                    + DOWNMIX * (frame[2] as f32 + frame[4] as f32 + frame[6] as f32);
                let r = frame[1] as f32
                    + DOWNMIX * (frame[2] as f32 + frame[5] as f32 + frame[7] as f32);
                out.push(clamp_i16(l));
                out.push(clamp_i16(r));
                return;
            }
            _ => {}
        }
    }
    // 通用：按目标声道数 round-robin 平均。用栈上小数组代替 vec![0f32; dst]，
    // 消除每帧堆分配（dst 通常为 2，极少超过 16）。
    let mut acc = [0f32; 16];
    if dst <= acc.len() {
        for (i, &s) in frame.iter().enumerate() {
            acc[i % dst] += s as f32;
        }
        let scale = 1.0 / (src as f32 / dst as f32);
        out.extend(acc[..dst].iter().map(|&v| clamp_i16(v * scale)));
    } else {
        // 超多声道兜底（实际不会出现），保持正确性的罕见路径
        let mut wide = vec![0f32; dst];
        for (i, &s) in frame.iter().enumerate() {
            wide[i % dst] += s as f32;
        }
        let scale = 1.0 / (src as f32 / dst as f32);
        out.extend(wide.iter().map(|&v| clamp_i16(v * scale)));
    }
}

#[inline]
fn clamp_i16(v: f32) -> i16 {
    if v >= 32767.0 {
        32767
    } else if v <= -32768.0 {
        -32768
    } else {
        v as i16
    }
}

impl Iterator for PcmStreamSource {
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        loop {
            if self.out_pos < self.out_frame.len() {
                let sample = self.out_frame[self.out_pos];
                self.out_pos += 1;
                return Some(sample);
            }
            if !self.next_frame() {
                return None;
            }
        }
    }
}

impl rodio::Source for PcmStreamSource {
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
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// 交叉馈送应把对声道能量混入本声道；关闭时逐样本不变。
    #[test]
    fn crossfeed_mixes_opposite_channel() {
        crate::player::performance::reset();
        let cfg = CrossfeedConfig { enabled: true, level: 50 };
        let mut cf = CrossfeedProcessor::new(&cfg, 48_000);
        // 左声道有信号、右声道静音：延迟后右声道应出现左声道泄漏
        let mut frame = [10_000i16, 0];
        // 先喂几帧让延迟线有数据
        for _ in 0..200 {
            frame = [10_000, 0];
            cf.process_frame(&mut frame);
        }
        assert!(frame[1] != 0, "right channel should receive left leakage");

        // 关闭时完全直通
        let off = CrossfeedProcessor::new(&CrossfeedConfig { enabled: false, level: 50 }, 48_000);
        assert!(!off.active());
    }

    /// 交叉淡化期间两条链路必须各有独立的 EQ 滤波器状态。
    /// 共享同一个 EqProcessor 时，另一条链路的样本会不断更新 IIR 状态，
    /// 使本应静音的链路输出衰减噪声尾巴（听感即切歌白噪）。
    #[test]
    fn crossfade_eq_sources_do_not_share_iir_state() {
        let mut cfg = EqConfig::default();
        cfg.enabled = true;
        cfg.bands[0].gain_db = 12.0;
        cfg.bands[0].q = 2.0;
        let master = std::sync::Arc::new(std::sync::Mutex::new(EqProcessor::new(
            44_100, 1, &cfg,
        )));

        let silence: Vec<i16> = vec![0; 4096];
        let loud: Vec<i16> = (0..4096)
            .map(|i| if i % 2 == 0 { 12_000 } else { -12_000 })
            .collect();
        let mut silent_src = EqSource::new(
            rodio::buffer::SamplesBuffer::new(1, 44_100, silence),
            &master,
        );
        let mut loud_src = EqSource::new(
            rodio::buffer::SamplesBuffer::new(1, 44_100, loud),
            &master,
        );

        let mut peak_silent = 0i16;
        for _ in 0..4096 {
            let _ = loud_src.next();
            if let Some(s) = silent_src.next() {
                peak_silent = peak_silent.max(s.abs());
            }
        }
        assert_eq!(
            peak_silent, 0,
            "静音链路被另一条链路的 EQ 状态污染（峰值 {peak_silent}）"
        );
    }

    /// EQ 状态虽按链路隔离，配置变更仍须实时下发到所有在播链路。
    #[test]
    fn eq_config_changes_reach_live_sources() {
        let master = std::sync::Arc::new(std::sync::Mutex::new(EqProcessor::new(
            44_100,
            2,
            &EqConfig::default(),
        )));
        register_eq_instance(&master);
        let src = EqSource::new(
            rodio::buffer::SamplesBuffer::new(2, 44_100, vec![0i16; 64]),
            &master,
        );

        let mut cfg = EqConfig::default();
        cfg.enabled = true;
        cfg.bands[0].gain_db = 9.0;
        for_each_eq_instance(|eq| {
            eq.lock().unwrap_or_else(|e| e.into_inner()).set_config(&cfg);
        });

        let local = src.eq.lock().unwrap_or_else(|e| e.into_inner());
        assert!(local.config.enabled, "新配置未下发到在播链路");
        assert_eq!(local.config.bands[0].gain_db, 9.0);
        assert_eq!(local.mix_target, 1.0, "EQ 开关未下发到在播链路");
    }

    /// 自动 EQ 在音频批处理中跟踪目标曲线；热更新目标后继续收敛，不重建链路。
    #[test]
    fn auto_eq_tracks_target_curve_and_hot_reloads() {
        let mut cfg = EqConfig::default();
        cfg.enabled = true;
        cfg.auto_eq.enabled = true;
        cfg.auto_eq.strength = 1.0;
        cfg.auto_eq.step_size = 0.06;
        cfg.auto_eq.adapt_interval_ms = 20;
        cfg.auto_eq.max_gain_db = 6.0;
        cfg.auto_eq.min_gain_db = -6.0;
        cfg.auto_eq.target_curve_db = vec![3.0; cfg.bands.len()];
        let mut eq = EqProcessor::new(48_000, 2, &cfg);

        // 60Hz 正弦：确保第 0 段（LowShelf 60Hz）有稳定带内能量可供 LMS 跟踪。
        let tone: Vec<i16> = (0..2048)
            .map(|i| {
                let frame = i / 2;
                (2.0 * std::f32::consts::PI * 60.0 * frame as f32 / 48_000.0)
                    .sin()
                    * 12_000.0
            })
            .map(|v| v as i16)
            .collect();
        let mut block = tone.clone();
        for _ in 0..20 {
            block.copy_from_slice(&tone);
            eq.process_interleaved(&mut block);
        }
        let raised = eq.effective_bands()[0].gain_db;
        assert!(raised > 1.0, "自动 EQ 应抬升目标频段: {raised}");

        // 运行中改为平直目标：仍走 set_config → 系数斜坡，不重建播放链。
        cfg.auto_eq.target_curve_db = vec![0.0; cfg.bands.len()];
        eq.set_config(&cfg);
        for _ in 0..40 {
            block.copy_from_slice(&tone);
            eq.process_interleaved(&mut block);
        }
        let flattened = eq.effective_bands()[0].gain_db;
        assert!(
            flattened.abs() < raised.abs(),
            "热更新目标后应回落: {raised} -> {flattened}"
        );
    }

    /// 交叉淡化中单声道 → 立体声时，滤波器结构变化不得清零 IIR 状态。
    /// 旧实现直接 Biquad::new，淡出中的旧轨会瞬间跳变（白噪/咔哒）。
    #[test]
    fn reconfigure_channel_change_preserves_iir_state() {
        let cfg = EqConfig::default();
        let mut eq = EqProcessor::new(44_100, 1, &cfg);
        // 直接写入延迟状态，避免依赖默认 EQ 频段的开关状态
        eq.filters[0][0].y1 = 0.375;
        eq.filters[0][0].x2 = -0.125;
        let before = eq.filters[0][0].y1;
        eq.reconfigure(44_100, 2, &cfg);
        assert_eq!(eq.filters.len(), 2, "新声道数应生效");
        assert!(
            (eq.filters[0][0].y1 - before).abs() < 1e-6,
            "换轨不应清零滤波器状态: {before} -> {}",
            eq.filters[0][0].y1
        );
    }

    /// CUE 分轨的起播偏移与限长必须原样传给进程内 FFmpeg 源；
    /// 早期 Android 实现把两者丢掉，导致分轨从整碟开头一直播到文件末尾。
    #[test]
    fn native_source_keeps_cue_range() {
        let p = Path::new("album.flac");
        let (path, temp, seek_ms, limit_ms) =
            resolve_native_source(p, 30_000, Some(180_000), None).unwrap();
        assert_eq!(path, p);
        assert!(temp.is_none());
        assert_eq!(seek_ms, 30_000);
        assert_eq!(limit_ms, Some(180_000));
    }

    /// 端到端验证 SACD 播放链路（导出 DSF → ffmpeg 解码 → PcmStreamSource f32→i16）不会解出白噪。
    /// 直接用真实播放代码路径，避免只测导出/只测 ffmpeg 命令导致的盲区。
    /// `SACD_TEST_ISO` 指定镜像；`SACD_TEST_TRACK_INDEX` 指定合并轨索引（默认 0；
    /// 立体声区之后的索引为多声道 5.1 轨，走外部 sacd_extract 解码）。
    #[test]
    fn sacd_playback_pipeline_not_white_noise() {
        let iso = match std::env::var("SACD_TEST_ISO") {
            Ok(v) => v,
            Err(_) => {
                eprintln!("SACD_TEST_ISO unset; skipping");
                return;
            }
        };
        let track_index: u32 = std::env::var("SACD_TEST_TRACK_INDEX")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        // EQ 由引擎与各音源共享（Arc），测试里就地建一份默认（关闭）的
        let eq = std::sync::Arc::new(std::sync::Mutex::new(EqProcessor::new(
            44100,
            2,
            &EqConfig::default(),
        )));
        let (mut child, mut source, _dsf) =
            match spawn_sacd_decoder(Path::new(&iso), track_index, &eq) {
            Ok(x) => x,
            Err(e) => {
                // DST 压缩 / 非标准布局的 ISO 应被明确拒绝（而非输出白噪）——同样算通过
                let msg = e.to_string();
                assert!(
                    msg.contains("DST") || msg.contains("无法解码"),
                    "非预期拒绝播放: {msg}"
                );
                eprintln!("SACD ISO 为 DST 压缩/非标准布局，已按预期明确拒绝（无白噪）");
                return;
            }
        };
        // 跳过开头 1s（前导），取之后约 4s 的 i16 样本
        const SKIP: usize = 44_100 * 2 * 1;
        const TAKE: usize = 44_100 * 2 * 4;
        let mut taken: Vec<i16> = Vec::with_capacity(TAKE);
        let mut skipped = 0usize;
        for s in source.by_ref() {
            if skipped < SKIP {
                skipped += 1;
                continue;
            }
            taken.push(s);
            if taken.len() >= TAKE {
                break;
            }
        }
        // 旧 CLI 管道需要回收子进程；启用进程内 FFmpeg 后没有子进程可 kill。
        #[cfg(not(feature = "ffmpeg-decode"))]
        if let Some(mut child) = child {
            let _ = child.kill();
        }
        #[cfg(feature = "ffmpeg-decode")]
        drop(child);
        let n = taken.len() as f64;
        assert!(n > 1000.0, "解码样本过少（ffmpeg 未产出）: {}", n);
        let mut sum_sq = 0.0f64;
        let mut diff_sq = 0.0f64;
        for i in 0..taken.len() {
            let x = taken[i] as f64 / 32768.0;
            sum_sq += x * x;
            if i > 0 {
                let d = x - taken[i - 1] as f64 / 32768.0;
                diff_sq += d * d;
            }
        }
        let rms = (sum_sq / n).sqrt();
        let hf = diff_sq / sum_sq.max(1e-9);
        eprintln!("SACD PIPELINE rms={:.3} hf={:.3}（白噪≈2，音乐远低于2）", rms, hf);
        assert!(hf < 1.3, "播放链路解出白噪 hf={:.3}", hf);
    }

    /// 端到端验证「多声道 PCM WAV」播放链路（ffprobe 探测 → `ffmpeg -ac` → PcmStreamSource 下混）：
    /// A) 不再解出白噪；B) 供给 rodio 的声道为设备立体声；C) `src_channels` 与探测值一致
    /// —— C 不一致正是"逐帧错位成宽带白噪"的根因，故此断言直接守住回归。
    ///
    /// `TPLAYER_TEST_MULTICH_WAV` 指定样本文件（如 7 声道 6.1 抓轨 WAV）。
    #[test]
    fn multichannel_wav_pipeline_not_white_noise() {
        let file = match std::env::var("TPLAYER_TEST_MULTICH_WAV") {
            Ok(v) => v,
            Err(_) => {
                eprintln!("TPLAYER_TEST_MULTICH_WAV unset; skipping");
                return;
            }
        };
        let path = Path::new(&file);
        let eq = std::sync::Arc::new(std::sync::Mutex::new(EqProcessor::new(
            44100,
            2,
            &EqConfig::default(),
        )));
        // 从 30s 起播，绕开多数抓轨的静音前导
        let (mut child, mut source) =
            spawn_ffmpeg_decoder(path, 30_000, None, &eq).expect("启动 ffmpeg 解码失败");

        // C) 声道对齐（不一致时 PcmStreamSource 会按错误步长切帧）
        if let Some((_, _, ch)) = probe_audio_stream(path) {
            assert_eq!(
                source.src_channels, ch,
                "ffmpeg 输出声道与 PcmStreamSource 假设不一致（会逐帧错位成白噪）"
            );
        }
        // B) 供给 rodio 的声道应为设备立体声
        assert_eq!(source.channels, 2, "输出声道应适配为立体声");

        const TAKE: usize = 44_100 * 2 * 3;
        let mut taken: Vec<i16> = Vec::with_capacity(TAKE);
        for s in source.by_ref() {
            taken.push(s);
            if taken.len() >= TAKE {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();

        assert!(taken.len() > 44_100, "解码样本过少: {}", taken.len());
        // A) 按声道分组统计高频占比（交错数据的跨声道相邻差无意义）
        for ch in 0..2 {
            let mono: Vec<f64> = taken
                .iter()
                .skip(ch)
                .step_by(2)
                .map(|&s| s as f64 / 32768.0)
                .collect();
            let sum_sq: f64 = mono.iter().map(|x| x * x).sum();
            let diff_sq: f64 = mono.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum();
            let hf = diff_sq / sum_sq.max(1e-9);
            eprintln!("MULTICH WAV ch{ch} hf={hf:.3}（白噪≈2，音乐远低于 2）");
            assert!(hf < 1.3, "声道 {ch} 解出白噪 hf={hf:.3}");
        }
    }

    /// 构造 WAV 文件字节：RIFF + WAVE + fmt(16B, PCM 44.1kHz/16bit/stereo) + 可选前置 chunk + data
    fn wav_bytes(data: &[u8], pre_chunk: Option<(&[u8], &[u8])>) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVE");
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes()); // PCM
        body.extend_from_slice(&2u16.to_le_bytes()); // stereo
        body.extend_from_slice(&44100u32.to_le_bytes());
        body.extend_from_slice(&(44100u32 * 4).to_le_bytes());
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(&16u16.to_le_bytes());
        if let Some((id, payload)) = pre_chunk {
            body.extend_from_slice(id);
            body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            body.extend_from_slice(payload);
            if payload.len() % 2 != 0 {
                body.push(0);
            }
        }
        body.extend_from_slice(b"data");
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend_from_slice(&body);
        v
    }

    /// 构造 WAVEFORMATEXTENSIBLE 头（多声道 PCM 必须用此形式声明 channel mask）
    fn wav_bytes_ext(data: &[u8], channels: u16) -> Vec<u8> {
        let block_align = channels * 2;
        let mask: u32 = match channels {
            6 => 0x3F,  // 5.1：FL FR FC LFE BL BR
            7 => 0x70F, // 6.1：FL FR FC LFE BL BR FLC
            8 => 0x63F, // 7.1：FL FR FC LFE BL BR SL SR
            _ => 0x3,   // 立体声
        };
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVE");
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&40u32.to_le_bytes()); // WAVEFORMATEXTENSIBLE
        body.extend_from_slice(&0xFFFEu16.to_le_bytes()); // WAVE_FORMAT_EXTENSIBLE
        body.extend_from_slice(&channels.to_le_bytes());
        body.extend_from_slice(&44100u32.to_le_bytes());
        body.extend_from_slice(&(44100u32 * block_align as u32).to_le_bytes());
        body.extend_from_slice(&block_align.to_le_bytes());
        body.extend_from_slice(&16u16.to_le_bytes()); // wBitsPerSample
        body.extend_from_slice(&22u16.to_le_bytes()); // cbSize
        body.extend_from_slice(&16u16.to_le_bytes()); // wValidBitsPerSample
        body.extend_from_slice(&mask.to_le_bytes());
        // SubFormat：KSDATAFORMAT_SUBTYPE_PCM
        body.extend_from_slice(&[
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38,
            0x9B, 0x71,
        ]);
        body.extend_from_slice(b"data");
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend_from_slice(&body);
        v
    }

    fn write_temp(name: &str, bytes: &[u8]) -> PathBuf {
        // name 含扩展名且置于末尾，保证 extension() 解析正确
        let p = std::env::temp_dir().join(format!(
            "tplayer-engine-{}-{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            name
        ));
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// 均衡器频响：只把第 0 段（60Hz）抬到 +15 dB，其余保持 0 dB。
    ///
    /// 期望：60Hz 正弦显著变响（≈ +15 dB ≈ 5.6 倍），1kHz 正弦基本不变。
    ///
    /// 这条同时是「构造时 10 段一律用 `bands[0]` 调谐」那个 bug 的回归闸：若各频段
    /// 又被误用同一组系数，1kHz 也会被一起放大，第二条断言即失败。
    #[test]
    fn eq_boosts_only_its_own_band() {
        const RATE: u32 = 44100;

        let mut cfg = EqConfig::default();
        cfg.enabled = true;
        for b in cfg.bands.iter_mut() {
            b.gain_db = 0.0;
        }
        cfg.bands[0].gain_db = 15.0;
        // 该用例验证「峰值滤波器」频响：默认首段已改为 lowShelf（在截止点仅给一半增益），
        // 这里显式设回 peaking，保持原测试意图（+15dB ≈ 5.6 倍）。
        cfg.bands[0].filter = EqFilterType::Peaking;

        /// 送 1 秒正弦过 EQ，丢弃前 0.5 秒让滤波器状态收敛，返回后 0.5 秒的 RMS。
        ///
        /// 每次用**全新**的 EqProcessor，避免上一次测量留下的滤波器状态影响本次结果。
        ///
        /// 幅度取 0.05（-26 dBFS）：+15 dB 后为 0.28 满量程，全程不削波——
        /// 削波会产生谐波并污染 RMS，让「其它频段不受影响」的判断失真。
        fn rms_after_eq(cfg: &EqConfig, freq: f32) -> f64 {
            let mut eq = EqProcessor::new(RATE, 2, cfg);
            let n = RATE as usize;
            let mut frame = Vec::with_capacity(n * 2);
            for i in 0..n {
                let s = (2.0 * PI * freq as f64 * i as f64 / RATE as f64).sin();
                let v = (s * 0.05 * 32767.0) as i16;
                frame.push(v); // L
                frame.push(v); // R
            }
            let half = frame.len() / 2;
            let mut tail = frame[half..].to_vec();
            eq.process_interleaved(&mut tail);
            let mut sum = 0.0f64;
            for s in tail.iter() {
                sum += (*s as f64 / 32768.0).powi(2);
            }
            (sum / tail.len() as f64).sqrt()
        }

        // 基线：EQ 关闭（默认）时原样透传
        let default = EqConfig::default();
        let base_60 = rms_after_eq(&default, 60.0);
        let base_1k = rms_after_eq(&default, 1000.0);

        let boost_60 = rms_after_eq(&cfg, 60.0);
        let boost_1k = rms_after_eq(&cfg, 1000.0);

        let ratio_60 = boost_60 / base_60;
        let ratio_1k = boost_1k / base_1k;

        // 60Hz：理论 +15 dB = 5.62 倍；实测约 5.53（i16 量化与收敛误差 ~1.7%）
        assert!(
            ratio_60 > 5.0 && ratio_60 < 6.0,
            "60Hz 段应被抬升约 5.6 倍，实测 {ratio_60:.2} 倍"
        );
        // 1kHz：理论 1.0098 倍（+0.08 dB）。0 dB 的峰值滤波器数学上严格透明
        // （b 系数与 a 系数完全相同），故其它频段不该有明显影响。
        assert!(
            ratio_1k > 0.95 && ratio_1k < 1.05,
            "1kHz 不应被 60Hz 段影响（理论 1.01 倍），实测 {ratio_1k:.4} 倍"
        );
    }

    /// 六类滤波器响应方向校验：lowpass 压高频、highpass 压低频、notch 压中心，
    /// lowshelf 压低频、highshelf 压高频、peaking 只抬中心。
    #[test]
    fn eq_filter_types_have_correct_direction() {
        const RATE: u32 = 44100;

        fn gain_at(filter: EqFilterType, center: f32, gain_db: f32, eval: f32) -> f64 {
            let cfg = EqConfig {
                enabled: true,
                output_gain_db: 0.0,
                bypass: false,
                crossfeed: CrossfeedConfig::default(),
                auto_eq: AutoEqConfig::default(),
                bands: vec![EqBand { freq: center, gain_db, q: 1.0, filter }],
            };
            // 用与 eq_boosts_only_its_own_band 同源的 RMS 探测（这里简写复用系数直接算稳态幅值）
            let (b0, b1, b2, a1, a2) = biquad_coeffs(RATE, &cfg.bands[0]);
            let w = 2.0 * PI * eval as f64 / RATE as f64;
            let c = w.cos();
            let s = w.sin();
            let c2 = 2.0 * c * c - 1.0;
            let s2 = 2.0 * s * c;
            let nr = b0 as f64 + b1 as f64 * c + b2 as f64 * c2;
            let ni = -(b1 as f64 * s + b2 as f64 * s2);
            let dr = 1.0 + a1 as f64 * c + a2 as f64 * c2;
            let di = -(a1 as f64 * s + a2 as f64 * s2);
            ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
        }

        // lowpass @1k：100Hz 通、10kHz 明显衰减
        let lp_lo = gain_at(EqFilterType::LowPass, 1000.0, 0.0, 100.0);
        let lp_hi = gain_at(EqFilterType::LowPass, 1000.0, 0.0, 10000.0);
        assert!(lp_lo > 0.9 && lp_hi < 0.2, "lowpass: lo={lp_lo:.2} hi={lp_hi:.2}");

        // highpass @1k：10kHz 通、100Hz 明显衰减
        let hp_lo = gain_at(EqFilterType::HighPass, 1000.0, 0.0, 100.0);
        let hp_hi = gain_at(EqFilterType::HighPass, 1000.0, 0.0, 10000.0);
        assert!(hp_hi > 0.9 && hp_lo < 0.2, "highpass: lo={hp_lo:.2} hi={hp_hi:.2}");

        // notch @1k：中心深衰，100Hz 基本不变
        let notch_c = gain_at(EqFilterType::Notch, 1000.0, 0.0, 1000.0);
        let notch_lo = gain_at(EqFilterType::Notch, 1000.0, 0.0, 100.0);
        assert!(notch_c < 0.05 && notch_lo > 0.9, "notch: c={notch_c:.3} lo={notch_lo:.2}");

        // lowshelf @200Hz +12dB：100Hz 抬升，5kHz 不变
        let ls_lo = gain_at(EqFilterType::LowShelf, 200.0, 12.0, 100.0);
        let ls_hi = gain_at(EqFilterType::LowShelf, 200.0, 12.0, 5000.0);
        assert!(ls_lo > 3.0 && (ls_hi - 1.0).abs() < 0.1, "lowshelf: lo={ls_lo:.2} hi={ls_hi:.2}");

        // highshelf @5k +12dB：10kHz 抬升，100Hz 不变
        let hs_lo = gain_at(EqFilterType::HighShelf, 5000.0, 12.0, 100.0);
        let hs_hi = gain_at(EqFilterType::HighShelf, 5000.0, 12.0, 10000.0);
        assert!(hs_hi > 2.5 && (hs_lo - 1.0).abs() < 0.1, "highshelf: lo={hs_lo:.2} hi={hs_hi:.2}");
    }

    #[test]
    fn multichannel_pcm_wav_routes_to_ffmpeg() {
        // 6.1 环绕 WAV（7ch 无损抓轨）：rodio 混音器会把交错样本按 2ch 步长重排成
        // 白噪音，必须识别为非原生 → ffmpeg 管道 + PcmStreamSource 下混。
        for ch in [6u16, 7, 8] {
            let p = write_temp(&format!("multi{ch}.wav"), &wav_bytes_ext(&vec![0u8; 64], ch));
            assert!(
                !is_native_format(&p),
                "{ch} 声道 PCM WAV 应路由到 ffmpeg 而非原生解码"
            );
            let _ = std::fs::remove_file(&p);
        }
    }

    #[test]
    fn stereo_extensible_wav_stays_native() {
        // 立体声 WAVEFORMATEXTENSIBLE（common in 48k 母带）仍走原生低延迟链路
        let p = write_temp("stereo-ext.wav", &wav_bytes_ext(&[0x11, 0x22, 0x33, 0x44], 2));
        assert!(is_native_format(&p));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn wav_head_channels_reads_extensible_field() {
        for ch in [2u16, 6, 7, 8] {
            let p = write_temp(&format!("ch{ch}.wav"), &wav_bytes_ext(&[0u8; 16], ch));
            assert_eq!(wav_head_channels(&p), Some(ch));
            let _ = std::fs::remove_file(&p);
        }
    }

    /// 构造最小 FLAC 头（fLaC + STREAMINFO metadata block）
    fn flac_bytes(channels: u16) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"fLaC");
        v.push(0x00); // last-block=0, type=0 (STREAMINFO)
        v.extend_from_slice(&[0x00, 0x00, 0x22]); // 长度 34
        let mut info = vec![0u8; 34];
        // 偏移 12：sample_rate 低 4 位 | (channels-1) << 1 | bps 最高位
        info[12] = (((channels - 1) & 0x07) << 1) as u8;
        v.extend_from_slice(&info);
        v
    }

    #[test]
    fn flac_head_channels_reads_streaminfo() {
        for ch in [1u16, 2, 6, 8] {
            let p = write_temp(&format!("s{ch}.flac"), &flac_bytes(ch));
            assert_eq!(flac_head_channels(&p), Some(ch));
            let _ = std::fs::remove_file(&p);
        }
    }

    #[test]
    fn multichannel_flac_routes_to_ffmpeg_stereo_stays_native() {
        let p6 = write_temp("surround.flac", &flac_bytes(6));
        assert!(!is_native_format(&p6), "5.1 FLAC 应走 ffmpeg 下混");
        let _ = std::fs::remove_file(&p6);

        let p2 = write_temp("stereo.flac", &flac_bytes(2));
        assert!(is_native_format(&p2), "立体声 FLAC 保持原生低延迟链路");
        let _ = std::fs::remove_file(&p2);
    }

    #[test]
    fn six_point_one_downmix_keeps_stereo_image() {
        // 6.1：FL=8000 FR=-8000 FC=2000 LFE=9999 BL=1000 BR=-1000 FLC=1000
        // 期望：左 > 右（前左主导），LFE 不参与（否则左右都会异常抬高）
        let out = adapt_channels(&[8000, -8000, 2000, 9999, 1000, -1000, 1000], 2);
        assert_eq!(out.len(), 2);
        assert!(out[0] > 0 && out[1] < 0, "左右应保持反相（前左/前右主导）");
        assert!(
            out[0] < 32000 && out[1] > -32000,
            "LFE 不应被并入（合并会把左右都拉向正/负饱和）"
        );
    }

    #[test]
    fn true_pcm_wav_stays_native() {
        let p = write_temp("pcm.wav", &wav_bytes(&[0x00, 0x00, 0x12, 0x34, 0xAB, 0xCD], None));
        assert!(is_native_format(&p));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn dts_in_wav_standard_sync_routes_to_ffmpeg() {
        let dts = [0x7F, 0xFE, 0x80, 0x01, 0x11, 0x22, 0x33, 0x44];
        let p = write_temp("dts.wav", &wav_bytes(&dts, None));
        assert!(!is_native_format(&p));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn dts_in_wav_with_list_chunk_detected() {
        // LIST chunk 将 data 起始推到 64B 之后（旧 64B 读头会 miss 的场景）
        let dts = [0x7F, 0xFE, 0x80, 0x01, 0x00, 0x01, 0x02, 0x03];
        let list_payload = b"INFOIART\050\000\000\000TPlayer test artist padding!";
        let p = write_temp("dts-list.wav", &wav_bytes(&dts, Some((b"LIST", list_payload))));
        assert!(!is_native_format(&p));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn dts_in_wav_hd_and_le_syncs_detected() {
        for sync in [
            [0x64u8, 0x58, 0x20, 0x25], // DTS-HD
            [0x01u8, 0x80, 0xFE, 0x7F], // 16-bit LE
            [0xFFu8, 0x1F, 0x00, 0xE8], // 14-bit BE
            [0xE8u8, 0x00, 0x1F, 0xFF], // 14-bit LE
        ] {
            let mut data = sync.to_vec();
            data.extend_from_slice(&[0x55, 0x66, 0x77, 0x88]);
            let p = write_temp("dts-hd.wav", &wav_bytes(&data, None));
            assert!(!is_native_format(&p), "sync {:02X?} 应识别为 DTS", sync);
            let _ = std::fs::remove_file(&p);
        }
    }

    #[test]
    fn non_riff_and_native_exts_unaffected() {
        // 非 WAV 扩展名不做内容深检
        let flac = write_temp("x.flac", b"fLaC\x00\x00\x00\x22");
        assert!(is_native_format(&flac));
        let _ = std::fs::remove_file(&flac);
        // DTS 裸流扩展名直接走 ffmpeg
        let dts = write_temp("x.dts", &[0x7F, 0xFE, 0x80, 0x01]);
        assert!(!is_native_format(&dts));
        let _ = std::fs::remove_file(&dts);
        // RIFF 但 fmt/data 结构损坏（解析不到 data）：按 wav 原生处理，交由解码错误链路兜底
        let broken = write_temp("broken.wav", b"RIFF\x24\x00\x00\x00WAVEfmt ");
        assert!(is_native_format(&broken));
        let _ = std::fs::remove_file(&broken);
    }

    #[test]
    fn riff_data_offset_walks_chunks() {
        let dts = [0x7Fu8, 0xFE, 0x80, 0x01];
        let bytes = wav_bytes(&dts, None);
        let off = riff_data_offset(&bytes).unwrap();
        // 44 = 12(RIFF头) + 8+16(fmt) + 8(data头)
        assert_eq!(off, 44);
        assert_eq!(&bytes[off..off + 4], &[0x7F, 0xFE, 0x80, 0x01]);
        assert!(head_data_has_dts(&bytes));
    }

    /// 引擎回执必须**有界**等待：模拟引擎线程收到命令但不回执，
    /// 有界 recv 应在超时后返回 Err，而不是永久阻塞。
    /// 这是"引擎卡一条命令 → 整台播放器连界面一起卡死"根因的确定性回归。
    #[test]
    fn engine_ack_wait_is_bounded() {
        let (ack_tx, ack_rx) = mpsc::channel::<AppResult<()>>();
        // 持有发送端但不发送回执：ack_rx.recv() 会永久阻塞，recv_timeout 则超时返回。
        let _hold = ack_tx;
        let timeout = Duration::from_millis(60);
        let start = Instant::now();
        let result = recv_engine_ack_timeout(ack_rx, timeout);
        let waited = start.elapsed();
        assert!(result.is_err(), "无回执时必须超时返回错误");
        assert!(
            waited >= timeout && waited < timeout + Duration::from_secs(2),
            "等待时长应在超时点附近，实际 {waited:?}"
        );
    }

    /// 正常回执路径不受有界等待影响：立即返回 Ok。
    #[test]
    fn engine_ack_returns_on_time() {
        let (ack_tx, ack_rx) = mpsc::channel::<AppResult<()>>();
        ack_tx.send(Ok(())).unwrap();
        assert!(recv_engine_ack(ack_rx).is_ok());
    }
}

/// Linux 回退探测的 Duration 行解析测试（仅 Linux 目标编译；
/// parse_duration_line 本身为纯函数，无平台副作用）
#[cfg(test)]
mod probe_tests {
    use super::*;

    #[test]
    fn dsd_extensions_are_routed_to_ffmpeg() {
        // DSD 扩展名需进入 ffmpeg 管道（dsd_lsbf 解码器负责 DSD→PCM）
        assert!(FFMPEG_EXT.contains(&"dsf"));
        assert!(FFMPEG_EXT.contains(&"dff"));
    }

    fn approx(got: Option<f64>, want: f64) {
        let got = got.expect("应解析出时长");
        assert!((got - want).abs() < 1e-6, "got={got} want={want}");
    }

    #[test]
    fn parses_typical_line() {
        let stderr = "ffmpeg version N-127579\nInput #0, flac, from 'x.flac':\n  Duration: 00:02:00.65, start: 0.000000, bitrate: 611 kb/s\n    Stream #0:0: Audio: flac, 44100 Hz\nAt least one output file must be specified\n";
        approx(parse_duration_line(stderr), 2.0 * 60.0 + 0.65);
    }

    #[test]
    fn parses_hours_and_missing_start() {
        // WAV 无 start 字段；跨小时时长
        let stderr = "Input #0, wav, from 'x.wav':\n  Duration: 01:30:05.50, bitrate: 1411 kb/s\n";
        approx(parse_duration_line(stderr), 3600.0 + 30.0 * 60.0 + 5.5);
    }

    #[test]
    fn none_when_missing_or_na_or_malformed() {
        assert_eq!(
            parse_duration_line("Input #0 ...\nAt least one output file must be specified\n"),
            None
        );
        assert_eq!(parse_duration_line("  Duration: N/A, bitrate: N/A\n"), None);
        assert_eq!(parse_duration_line("  Duration: 12:34\n"), None); // 段数不足
        assert_eq!(parse_duration_line("  Duration: 00:00:00.00, start: 0\n"), None); // 零时长
    }

    // ---- 声道适配（多声道解码 → 设备输出）----

    #[test]
    fn stereo_passthrough() {
        assert_eq!(adapt_channels(&[100, -100], 2), vec![100, -100]);
    }

    #[test]
    fn mono_duplicated() {
        assert_eq!(adapt_channels(&[500], 2), vec![500, 500]);
    }

    #[test]
    fn surround_5_1_downmix_bs775() {
        // L R C LFE Ls Rs = 1000 1000 1000 0 1000 1000
        let out = adapt_channels(&[1000, 1000, 1000, 0, 1000, 1000], 2);
        assert_eq!(out.len(), 2);
        let expect = 1000f32 + std::f32::consts::FRAC_1_SQRT_2 * (1000f32 + 1000f32);
        assert!((out[0] as f32 - expect).abs() < 2.0, "L={} expect={}", out[0], expect);
        assert!((out[1] as f32 - expect).abs() < 2.0);
    }

    #[test]
    fn surround_downmix_no_clipping_on_typical_levels() {
        let out = adapt_channels(&[8000, 7000, 5000, 4000, 3000, 2000], 2);
        assert!(out[0] > i16::MIN && out[0] < i16::MAX);
        assert!(out[1] > i16::MIN && out[1] < i16::MAX);
    }

    #[test]
    fn generic_multichannel_round_robin() {
        // 4ch → 2ch：奇偶均分
        assert_eq!(adapt_channels(&[100, 200, 300, 400], 2), vec![200, 300]);
    }

    #[test]
    fn six_channel_frames_not_misread_as_two() {
        // 回归：6ch 帧若被当 2ch 会帧错位成噪声；下混后首帧须等于 BS.775 结果
        let frame: Vec<i16> = vec![10, 20, 30, 40, 50, 60];
        let out = adapt_channels(&frame, 2);
        let expect_l = 10f32 + std::f32::consts::FRAC_1_SQRT_2 * (30f32 + 50f32);
        assert!((out[0] as f32 - expect_l).abs() < 2.0);
    }

    /// 端到端：5.1 解包出的 6ch DSF 走完整播放链路（探测 → ffmpeg 6ch → 下混 2ch）。
    /// 用环境变量 DSF_6CH_TEST 指定文件（本地回归用；CI 无此文件自动跳过）。
    #[test]
    fn six_channel_dsf_downmix_pipeline() {
        let Ok(p) = std::env::var("DSF_6CH_TEST") else {
            eprintln!("DSF_6CH_TEST unset; skipping");
            return;
        };
        let path = Path::new(&p);
        if !path.exists() {
            eprintln!("DSF_6CH_TEST file missing; skipping");
            return;
        }
        // EQ 由引擎与各音源共享（Arc），测试里就地建一份默认（关闭）的
        let eq = std::sync::Arc::new(std::sync::Mutex::new(EqProcessor::new(
            44100,
            2,
            &EqConfig::default(),
        )));
        let (mut child, mut source) =
            spawn_ffmpeg_decoder(path, 0, None, &eq).expect("spawn ffmpeg");
        use rodio::Source as _;
        // 源为 6ch，供给 rodio 的必须是设备声道（2ch），否则 rodio 会帧错位
        assert_eq!(source.channels(), 2, "多声道源须在输出侧适配为设备声道");
        assert_eq!(source.sample_rate(), 44100);
        let skip = 44_100 * 2 * 2;
        let take = 44_100 * 2 * 3;
        let mut taken: Vec<i16> = Vec::with_capacity(take);
        let mut skipped = 0usize;
        for s in source.by_ref() {
            if skipped < skip {
                skipped += 1;
                continue;
            }
            taken.push(s);
            if taken.len() >= take {
                break;
            }
        }
        let _ = child.kill();
        assert!(taken.len() > take / 2, "样本不足: {}", taken.len());
        let rms = (taken.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>()
            / taken.len() as f64)
            .sqrt();
        eprintln!("6ch DSF 下混后 rms={rms:.3}");
        assert!(rms > 0.001, "下混输出近似静音（rms={rms}）");
    }
}
