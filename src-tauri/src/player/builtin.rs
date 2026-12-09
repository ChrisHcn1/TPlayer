//! Android 内置无损音频解码器。
//!
//! 桌面版对 APE / ALAC / WavPack / DSD 等格式依赖外部 `ffmpeg` 子进程，而 Android
//! 沙箱内既无可执行文件、也不允许随包分发桌面 ELF。本模块用纯 Rust 的
//! `symphonia 0.6`（features = `all`）静态链接全部解码器，直接产出交错 i16 样本并
//! 实现 `rodio::Source`，复用既有 Sink / EQ / 可视化 / 淡入淡出 / 进度时钟播放链。
//!
//! 设计要点：
//!  - 无子进程、无 JNI、无额外 `.so`、无 GPL 依赖，静态编入 `libtplayer_next_lib.so`，
//!    因此不存在机型 / ABI / 系统版本差异；
//!  - `all` 覆盖容器 AIFF / CAF / ISO-BMFF(m4a) / OGG / WAV，
//!    编码 FLAC / ALAC / PCM / ADPCM / AAC / MP3 / Vorbis；
//!  - 统一输出立体声 i16（多声道按 ITU 简化下混），与桌面 ffmpeg 链路 `-ac 2` 行为一致；
//!  - 支持按时间起点与时长裁剪（CUE 分轨、断点续播、seek 重建源）。

use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::player::decode_ring::{DecodedRing, elevate_producer_priority, ring_capacity_for};

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Time;

use crate::error::{AppError, AppResult};

/// symphonia `all` 可直接内置解码的扩展名（Android 能力表的事实来源）。
///
/// 覆盖的无损格式与解码器：
///  - FLAC            → symphonia-flac（原生无损，最常用）
///  - WAV / AIFF / CAF → symphonia-wav / -aiff（PCM 容器）
///  - ALAC（.m4a/.caf）→ symphonia-isomp4 + alac 解码器
///  - AAC             → symphonia-aac
///  - MP3             → symphonia-mp3
///  - Vorbis（.ogg/.oga）→ symphonia-vorbis
///  - Opus（.opus/.ogg）→ symphonia-opus
///
/// 只收录音频扩展名：mp4 / mkv / webm 属于视频容器，即使 symphonia 能从中探测出
/// 音频轨，也不纳入白名单、不对外声明支持——产品边界是纯音频播放器。
///
/// **不支持**（无纯 Rust 解码器，且 Android 沙箱无法自带 ffmpeg 子进程）：
///  APE / WavPack(wv) / TTA / TAK / DSD(DSF/DFF) / MQA。这些扩展名不会进入内置解码，
///  交由曲库层标记为「需兼容层」并提示用户转码。
///
/// 性能要求（验收基线）：单核实时解码立体声 16/24-bit PCM：
///  44.1k / 48k 应 < 2% CPU；96k / 192k 因重采样仍可实时；384k 及以上高采样率
///  建议下混/降采样到设备支持区间，避免解码线程长时 100%。多线程 MP3/FLAC 由
///  symphonia 内部并行，无需上层干预。
/// 内置解码器可直接播放的扩展名——权威定义在 `library::formats::PLAYABLE_EXT`
/// （与扫描索引白名单同源，单元测试保证「播放 ⊆ 索引」），此处保留原名作引用别名。
pub const BUILTIN_EXT: &[&str] = crate::library::formats::PLAYABLE_EXT;

/// 判断扩展名是否由内置解码器直接处理。
pub fn is_builtin_format(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| BUILTIN_EXT.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// 稳定错误码：前端据此按 i18n 键展示文案，Rust 侧不硬编码用户可见自然语言。
pub const DECODE_FAILED: &str = "BUILTIN_DECODE_FAILED";
pub const DECODE_UNSUPPORTED: &str = "BUILTIN_DECODE_UNSUPPORTED";
/// SACD 多声道 / DST 压缩区：需要 sacd_extract，Android 沙箱内不可用。
pub const SACD_DST_UNSUPPORTED: &str = "SACD_DST_UNSUPPORTED";

/// SACD ISO 分轨播放链路的稳定错误码。
///
/// 过去从「ISO 打不开」到「导出后的 DSF 没有解码器」全部收敛成
/// BUILTIN_DECODE_FAILED，车机上只显示一句「内置解码问题」，无法定位。
/// 现在按失败阶段细分，前端按 i18n 键展示对应提示，技术细节统一写 decode.log。
pub const SACD_ISO_UNREADABLE: &str = "SACD_ISO_UNREADABLE";
pub const SACD_CACHE_WRITE_FAILED: &str = "SACD_CACHE_WRITE_FAILED";
pub const SACD_TRACK_EXPORT_FAILED: &str = "SACD_TRACK_EXPORT_FAILED";
pub const SACD_STREAM_OPEN_FAILED: &str = "SACD_STREAM_OPEN_FAILED";
pub const SACD_DECODER_UNAVAILABLE: &str = "SACD_DECODER_UNAVAILABLE";

/// 生成 SACD 稳定错误码，并把技术细节写入应用可访问的 decode.log。
pub fn sacd_error(code: &str, reason: impl std::fmt::Display) -> AppError {
    crate::paths::append_log(&format!("[sacd] {code}: {reason}"));
    AppError::Player(code.into())
}

/// 解码失败：技术细节写入日志，对前端只暴露稳定错误码。
fn decode_error(reason: impl std::fmt::Display) -> AppError {
    eprintln!("[builtin-decode] {reason}");
    AppError::Player(DECODE_FAILED.into())
}

/// 内置解码音源：symphonia 容器/解码器 → 交错立体声 i16 → `rodio::Source`。
///
/// 生产者/消费者模型（高性能音频输出 #2）：
///  - 解码在独立「生产者线程」进行，结果写入有界环形缓冲 `DecodedRing`；
///  - `rodio::Source`（消费者，`next()`）只在音频输出线程从环形缓冲取样本，
///    不再同步解码 → 消除解码阻塞造成的卡顿；
///  - 有界环形提供天然背压，预解码缓冲 + 下溢静音兜底防爆音。
pub struct BuiltinSource {
    ring: Arc<DecodedRing>,
    sample_rate: u32,
    total_duration: Option<Duration>,
    emitted_samples: u64,
    max_samples: Option<u64>,
}

/// 解码生产者：拥有 symphonia 解码状态，循环解码并推入环形缓冲，结束置 EOF。
struct BuiltinProducer {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    ring: Arc<DecodedRing>,
    emitted: u64,
    max_samples: Option<u64>,
}

impl BuiltinProducer {
    /// 解码下一个 packet 并推入环形；返回 None 表示流结束或不可恢复错误。
    fn step(&mut self) -> Option<()> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                // symphonia 0.6 用 Ok(None) 表示正常 EOF。
                Ok(None) => return None,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return None;
                }
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(_) => return None,
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(buffer) => {
                    let count = buffer.samples_interleaved();
                    if count == 0 {
                        continue;
                    }
                    let mut raw = vec![0i16; count];
                    buffer.copy_to_slice_interleaved::<i16, _>(&mut raw);
                    // 用解码缓冲区的真实声道数（而非容器声明值）下混，避免 WAV 白噪。
                    let buf_channels = count / buffer.frames().max(1);
                    let mut stereo = Vec::with_capacity(count / buf_channels * 2);
                    downmix_to_stereo(&raw, buf_channels, &mut stereo);
                    self.ring.push_slice(&stereo);
                    self.emitted += stereo.len() as u64;
                    if let Some(max) = self.max_samples {
                        if self.emitted >= max {
                            return None;
                        }
                    }
                    return Some(());
                }
                // 单包损坏不应中断整曲（与桌面 ffmpeg 管道行为一致）。
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(_) => return None,
            }
        }
    }

    fn run(mut self) {
        elevate_producer_priority();
        while self.step().is_some() {}
        self.ring.set_done();
    }
}

impl BuiltinSource {
    /// 打开文件并按 `start_ms` 定位、`duration_ms` 限长；解码在后台生产者线程进行。
    pub fn open(path: &Path, start_ms: u64, duration_ms: Option<u64>) -> AppResult<Self> {
        let file = File::open(path)
            .map_err(|e| decode_error(format!("open {}: {e}", path.display())))?;
        // 显式放大输入缓冲（256KB）：车机常从 U 盘 / SD 卡读取，symphonia 默认缓冲
        // 偏小会退化成大量小读，慢速存储上造成解码线程抖动、环形补数不及时。
        let stream = MediaSourceStream::new(
            Box::new(file),
            MediaSourceStreamOptions {
                buffer_len: 256 * 1024,
            },
        );

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|ext| ext.to_str()) {
            hint.with_extension(&ext.to_ascii_lowercase());
        }

        // symphonia 0.6：`probe` 直接返回 `Box<dyn FormatReader>`，选项按值传入。
        let mut format = symphonia::default::get_probe()
            .probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| decode_error(format!("probe: {e}")))?;

        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| decode_error("no audio track"))?;
        let params = track
            .codec_params
            .clone()
            .ok_or_else(|| decode_error("no codec parameters"))?;
        let track_id = track.id;

        let audio_params = params
            .audio()
            .ok_or_else(|| decode_error("not an audio track"))?;
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
            .map_err(|e| decode_error(format!("no decoder: {e}")))?;

        let sample_rate = audio_params.sample_rate.unwrap_or(44_100).max(8_000);
        // `AudioCodecParameters` 不提供总帧数；进度与时长由曲库元数据 + Sink 状态给出。
        let total_duration: Option<Duration> = None;

        // CUE 分轨 / 断点续播：容器级精确 seek 到起点，再重置解码器状态。
        if start_ms > 0 {
            let seconds = (start_ms / 1000) as i64;
            let nanos = ((start_ms % 1000) * 1_000_000) as u32;
            if let Some(time) = Time::try_new(seconds, nanos) {
                if format
                    .seek(
                        SeekMode::Accurate,
                        SeekTo::Time {
                            time,
                            track_id: Some(track_id),
                        },
                    )
                    .is_ok()
                {
                    // seek 后下一包属于新位置，解码器内部状态必须清空。
                    decoder.reset();
                }
            }
        }

        // 输出恒为立体声，按「时间 × 采样率 × 2 声道」限长。
        let max_samples = duration_ms.map(|ms| {
            (ms as u128 * u128::from(sample_rate) * 2 / 1000).min(u128::from(u64::MAX)) as u64
        });

        // 诊断日志：输出探测到的编码参数，便于在真机定位白噪（高采样率 / 特殊容器 /
        // 浮点 PCM 等需要额外关注的情形）。Android 上经 logcat 可见。
        eprintln!(
            "[builtin-decode] probe {} codec={:?} sample_rate={:?} channels={:?} \
             bits_per_sample={:?} bits_per_coded_sample={:?}",
            path.display(),
            audio_params.codec,
            audio_params.sample_rate,
            audio_params.channels,
            audio_params.bits_per_sample,
            audio_params.bits_per_coded_sample,
        );

        // 有界环形缓冲：4 秒立体声容量即「预解码缓冲时长」；生产者（解码）与
        // 消费者（音频线程）解耦，避免解码阻塞卡顿，并提供天然背压防 OOM。
        let ring = DecodedRing::new(ring_capacity_for(sample_rate));
        let producer = BuiltinProducer {
            format,
            decoder,
            track_id,
            ring: ring.clone(),
            emitted: 0,
            max_samples,
        };
        // 生产者线程：命名便于 systrace / 性能分析；真实音频优先级由 Kotlin 侧设定。
        std::thread::Builder::new()
            .name("decode-prod".into())
            .spawn(move || producer.run())
            .map_err(|e| decode_error(format!("spawn decode thread: {e}")))?;

        Ok(Self {
            ring,
            sample_rate,
            total_duration,
            emitted_samples: 0,
            max_samples,
        })
    }

}

/// 判断文件是否为「伪装成无损容器的压缩流」，这类文件必须交给前端 FFmpeg.wasm 解码。
///
/// 背景：DTS-in-WAV / WavPack-in-WAV / APE-in-WAV 等抓轨文件常把 `fmt.wFormatTag`
/// 标成 PCM(1) 或 EXTENSIBLE(0xFFFE)，扩展名也是 `.wav`。若按扩展名送进 symphonia，
/// 压缩比特流会被按 16-bit PCM 直接播放 —— 听感就是持续白噪音。
///
/// 覆盖：常规 RIFF/WAVE、WAVE_FORMAT_EXTENSIBLE（校验 SubFormat GUID）、RF64/BW64，
/// 以及 DTS 全部 7 种同步字（桌面 engine.rs 与前端 magic.ts 的表取并集）。
/// 只读文件头（<=64KB），误判真 PCM 的代价仅是改走 ffmpeg 通道，结果一致。
pub(crate) fn needs_compat_container(path: &Path) -> bool {
    fn read_probe_head(path: &Path) -> Option<Vec<u8>> {
        use std::io::Read;
        let mut file = std::fs::File::open(path).ok()?;
        let mut buf = vec![0u8; 64 * 1024];
        let n = file.read(&mut buf).ok()?;
        buf.truncate(n);
        Some(buf)
    }

    let Some(head) = read_probe_head(path) else {
        return false;
    };
    if head.len() < 12 {
        return false;
    }
    // RF64 / BW64：EBU 的 >4GB WAV 扩展，真实长度在 ds64 chunk，RIFF 头只是占位。
    // symphonia 的 RIFF demuxer 不认，FFmpeg.wasm 原生支持，必须改道。
    if head.starts_with(b"RF64") || head.starts_with(b"BW64") {
        return true;
    }

    let is_wav = &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE";
    if !is_wav {
        // 仅「被标成 WAV 但本体是另一种压缩流」才需要改道。正常 FLAC 以 fLaC
        // 开头、AIFF 以 FORM 开头、M4A 以 ftyp 开头，都是原生可播的真容器，
        // 不能仅因魔数命中就把整库 FLAC 推给前端 wasm 整文件兜底。
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if ext != "wav" && ext != "wave" {
            return false;
        }
        const HEAD_MAGICS: [&[u8]; 10] = [
            b"MAC ".as_slice(), b"wvpk", b"fLaC", b"tBaK", b"TTA1", b"DTS ", b"OggS",
            b"DSD ", b"FRM8", b"MPCK",
        ];
        return HEAD_MAGICS.iter().any(|m| head.starts_with(m));
    }

    // 遍历 RIFF chunk，定位 fmt（编码标签）与 data（真实负载）
    let mut off = 12usize;
    let mut data_off: Option<usize> = None;
    let mut fmt_body: Option<(usize, usize)> = None;
    while off + 8 <= head.len() {
        let id = &head[off..off + 4];
        let size = u32::from_le_bytes(head[off + 4..off + 8].try_into().unwrap()) as usize;
        let body = off + 8;
        if body > head.len() {
            break;
        }
        if id == b"fmt " {
            fmt_body = Some((body, size.min(head.len() - body)));
        }
        if id == b"data" {
            data_off = Some(body);
            break;
        }
        off = body + size + (size & 1);
    }

    if let Some((f, fsize)) = fmt_body {
        if fsize >= 2 {
            let tag = u16::from_le_bytes([head[f], head[f + 1]]);
            // WAVE_FORMAT_EXTENSIBLE 的外层 tag 恒为 0xFFFE，真正的编码写在
            // fmt+24 的 SubFormat GUID 前 2 字节（PCM=0x0001 / float=0x0003）。
            // 只放行外层会把 DTS-HD / WavPack 等压缩流误判为 PCM。
            let effective = if tag == 0xfffe {
                if fsize >= 26 {
                    u16::from_le_bytes([head[f + 24], head[f + 25]])
                } else {
                    return true; // 畸形 EXTENSIBLE 头，保守改道
                }
            } else {
                tag
            };
            // 仅放行 symphonia 能正确转成 i16 的整数/浮点 PCM 与 G.711/ADPCM
            const SAFE_TAGS: [u16; 5] = [0x0001, 0x0003, 0x0006, 0x0007, 0x0011];
            if !SAFE_TAGS.contains(&effective) {
                return true;
            }
        }
    }
    let Some(d) = data_off else {
        return false;
    };
    let probe = &head[d..head.len().min(d + 1024)];
    if probe.len() < 4 {
        return false;
    }
    const MAGICS: [&[u8]; 10] = [
        b"wvpk", b"MAC ", b"fLaC", b"tBaK", b"TTA1", b"OggS", b"DTS ", b"MPCK", b"DSD ",
        b"FRM8",
    ];
    // 压缩流魔数不一定紧贴 data 起点（前置填充 / 对齐），改为全窗口扫描；
    // 1KB 内误判概率约 2e-6，代价仅是改走 ffmpeg 通道。
    if probe.windows(4).any(|w| MAGICS.iter().any(|m| w == *m)) {
        return true;
    }
    // DTS 同步字：桌面 engine.rs 的 5 个 + Android 侧 14-bit 变体，取并集共 7 个。
    const DTS_SYNC: [[u8; 4]; 7] = [
        [0x7f, 0xfe, 0x80, 0x01], // 0x7FFE8001 16-bit BE
        [0xff, 0x1f, 0x00, 0xe8], // 0xFF1F00E8 14-bit BE
        [0xe8, 0x00, 0x1f, 0xff], // 0xE8001FFF 14-bit LE
        [0x01, 0x80, 0xfe, 0x7f], // 0x0180FE7F 16-bit LE
        [0x64, 0x58, 0x20, 0x25], // 0x64582025 DTS-HD
        [0xfe, 0x7f, 0x01, 0x80], // 0xFE7F0180
        [0x1f, 0xff, 0xe8, 0x00], // 0x1FFFE800
    ];
    if probe
        .windows(4)
        .any(|w| DTS_SYNC.iter().any(|s| w == s.as_slice()))
    {
        return true;
    }
    // ADTS / MP3 帧同步或 ID3 标签：同样是压缩流，不应按 PCM 播
    (probe[0] == 0xff && (probe[1] & 0xf0) == 0xf0) || probe.starts_with(b"ID3")
}

/// 多声道 → 立体声下混；单声道复制，双声道直通。
fn downmix_to_stereo(raw: &[i16], channels: usize, out: &mut Vec<i16>) {
    if channels == 2 {
        out.extend_from_slice(raw);
        return;
    }
    if channels == 1 {
        for &sample in raw {
            out.push(sample);
            out.push(sample);
        }
        return;
    }
    let extra = (channels - 2).max(1) as i32;
    for frame in raw.chunks_exact(channels) {
        let rest = frame[2..].iter().map(|&s| i32::from(s)).sum::<i32>() / extra;
        let left = (f32::from(frame[0]) * 0.75 + rest as f32 * 0.25) as i32;
        let right = (f32::from(frame[1]) * 0.75 + rest as f32 * 0.25) as i32;
        out.push(left.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16);
        out.push(right.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16);
    }
}

impl Iterator for BuiltinSource {
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        if let Some(max) = self.max_samples {
            if self.emitted_samples >= max {
                return None;
            }
        }
        // 从环形缓冲取样本；EOF 且缓冲空 → None（流结束）。环形空而流未结束时会阻塞，
        // 直到生产者补数据——音频线程不再同步解码，卡顿被隔离在生产者线程。
        match self.ring.pop_blocking() {
            Some(s) => {
                self.emitted_samples += 1;
                Some(s)
            }
            None => None,
        }
    }
}

impl Drop for BuiltinSource {
    fn drop(&mut self) {
        // 消费者丢弃（切歌 / 停止）时中止生产者，避免后台把整文件解码完。
        self.ring.abort();
    }
}

impl rodio::Source for BuiltinSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        2
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::Source as _;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    /// symphonia 是平台无关的纯 Rust 实现：桌面验证通过即等同 Android 各 ABI 通过。
    /// fixtures 为 440Hz 正弦的 FLAC / ALAC(m4a) / AIFF / WAV 各 1/3 秒。
    #[test]
    fn decodes_common_lossless_formats() {
        for name in ["tone.flac", "tone.m4a", "tone.aiff", "tone.wav"] {
            let source = BuiltinSource::open(&fixture(name), 0, None)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(source.channels(), 2, "{name}");
            assert_eq!(source.sample_rate(), 44_100, "{name}");
            let samples: Vec<i16> = source.take(40_000).collect();
            assert!(
                samples.len() >= 29_000,
                "{name}: only {} samples",
                samples.len()
            );
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            assert!(peak > 1_000, "{name}: decoded silence (peak={peak})");
        }
    }

    /// CUE 分轨 / 断点续播：起点定位与时长裁剪都要生效。
    #[test]
    fn respects_start_and_duration() {
        let source = BuiltinSource::open(&fixture("tone.flac"), 100, Some(100))
            .expect("open flac fixture");
        let samples: Vec<i16> = source.collect();
        assert!(samples.len() > 5_000, "too few samples: {}", samples.len());
        assert!(
            samples.len() < 12_000,
            "duration limit not applied: {}",
            samples.len()
        );
    }

    // ---- 白噪诊断：用自生成的 WAV 验证解码是否输出与原始正弦高度相关的信号 ----
    const PI: f64 = std::f64::consts::PI;

    /// 写入标准 PCM WAV（16/24/32-bit 整数），samples 为交错 f64 ∈ [-1,1]。
    fn write_wav(path: &Path, rate: u32, ch: u16, bits: u16, samples: &[f64]) {
        let bytes_per = (bits / 8) as usize;
        let data_len = samples.len() * bytes_per;
        let mut buf = Vec::with_capacity(44 + data_len);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&((36 + data_len as u32)).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&ch.to_le_bytes());
        buf.extend_from_slice(&rate.to_le_bytes());
        let byte_rate = rate * u32::from(ch) * u32::from(bits / 8);
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&(ch * (bits / 8)).to_le_bytes());
        buf.extend_from_slice(&bits.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&(data_len as u32).to_le_bytes());
        for &s in samples {
            if bits == 16 {
                let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                buf.extend_from_slice(&v.to_le_bytes());
            } else if bits == 24 {
                let v = (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                buf.push(v as u8);
                buf.push((v >> 8) as u8);
                buf.push((v >> 16) as u8);
            } else {
                let v = (s.clamp(-1.0, 1.0) * 2_147_483_647.0).round() as i32;
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        std::fs::write(path, buf).expect("write wav");
    }

    /// 生成 0.5s 交错正弦（指定声道，全部同相 440Hz）。
    fn gen_sine(rate: u32, ch: u16) -> Vec<f64> {
        let n = (rate as usize) / 2;
        let mut v = Vec::with_capacity(n * usize::from(ch));
        for i in 0..n {
            let s = (2.0 * PI * 440.0 * i as f64 / rate as f64).sin();
            for _ in 0..ch {
                v.push(s);
            }
        }
        v
    }

    /// 与 440Hz 参考正弦的 Pearson 相关系数：正确解码 → ≈1；白噪 → ≈0。
    fn correlation_with_sine(samples: &[i16], rate: u32) -> f64 {
        let k = samples.len().min(8000);
        let peak = samples[..k]
            .iter()
            .map(|x| x.unsigned_abs() as f64)
            .fold(1.0, f64::max);
        let mut num = 0.0;
        let mut dr = 0.0;
        let mut dm = 0.0;
        let mut mr = 0.0;
        let mut mm = 0.0;
        for i in 0..k {
            let r = (2.0 * PI * 440.0 * i as f64 / rate as f64).sin();
            let m = samples[i] as f64 / peak;
            mr += r;
            mm += m;
        }
        let mr = mr / k as f64;
        let mm = mm / k as f64;
        for i in 0..k {
            let r = (2.0 * PI * 440.0 * i as f64 / rate as f64).sin() - mr;
            let m = samples[i] as f64 / peak - mm;
            num += r * m;
            dr += r * r;
            dm += m * m;
        }
        num / ((dr * dm).sqrt() + 1e-9)
    }

    fn decode_check(name: &str, rate: u32, ch: u16, bits: u16) {
        let dir = std::env::temp_dir().join("tplayer_decode_test");
        std::fs::create_dir_all(&dir).ok();
        let path = dir.join(format!("dec_{rate}_{ch}_{bits}.wav"));
        let samples = gen_sine(rate, ch);
        write_wav(&path, rate, ch, bits, &samples);
        let src = BuiltinSource::open(&path, 0, None).expect("open generated wav");
        let got: Vec<i16> = src.collect();
        // 输出为 L/R 交错且同相：取单声道（偶数索引）与单声道参考正弦比较
        let mono: Vec<i16> = got.iter().step_by(2).copied().collect();
        let corr = correlation_with_sine(&mono, rate);
        let n = mono.len().min(16);
        eprintln!(
            "[decode-check] {name} rate={rate} ch={ch} bits={bits} pearson={corr:.3} len={} mono16={:?}",
            mono.len(),
            &mono[..n]
        );
        assert!(corr > 0.7, "{name}: decode looks like whitenoise (pearson={corr:.3})");
    }

    #[test]
    fn decode_pcm_no_whitenoise() {
        // FLAC 16-bit 已在 decodes_common_lossless_formats 覆盖；这里覆盖 WAV 的整数位深。
        decode_check("wav16_44k", 44_100, 2, 16);
        decode_check("wav24_96k", 96_000, 2, 24);
        decode_check("wav32_96k", 96_000, 2, 32);
    }

    /// 伪装容器的压缩流必须路由到兼容层，真 PCM / 多声道 PCM 仍由原生解码。
    #[test]
    fn disguised_wav_needs_compat() {
        let dir = std::env::temp_dir().join("tplayer_probe_test");
        std::fs::create_dir_all(&dir).ok();

        let plain = dir.join("plain.wav");
        write_wav(&plain, 44_100, 2, 16, &gen_sine(44_100, 2));
        assert!(!needs_compat_container(&plain), "plain PCM WAV must stay native");
        assert!(
            !needs_compat_container(&fixture("tone.flac")),
            "normal FLAC must stay native"
        );
        assert!(
            !needs_compat_container(&fixture("tone.aiff")),
            "normal AIFF must stay native"
        );

        let multi = dir.join("multi.wav");
        write_wav(&multi, 44_100, 6, 16, &gen_sine(44_100, 6));
        assert!(!needs_compat_container(&multi), "5.1 PCM WAV must stay native");

        for (name, magic) in [
            ("dts", [0x7f, 0xfe, 0x80, 0x01]),
            ("wvpk", *b"wvpk"),
            ("ape", *b"MAC "),
        ] {
            let path = dir.join(format!("{name}.wav"));
            write_wav(&path, 44_100, 2, 16, &gen_sine(44_100, 2));
            let mut bytes = std::fs::read(&path).expect("read generated wav");
            bytes[44..48].copy_from_slice(&magic);
            std::fs::write(&path, bytes).expect("write disguised wav");
            assert!(
                needs_compat_container(&path),
                "{name}-in-WAV must be decoded by FFmpeg, not PCM"
            );
        }

        let ape_alias = dir.join("ape_alias.wav");
        let mut bytes = b"MAC ".to_vec();
        bytes.extend_from_slice(&[0u8; 64]);
        std::fs::write(&ape_alias, bytes).expect("write ape head");
        assert!(needs_compat_container(&ape_alias), "APE with .wav name must go to compat");
    }

    /// 对照：已知正常的 FLAC fixture 应解出正弦（pearson 高），用于区分"测试逻辑错误"
    /// 与"解码器对 WAV 真有问题"。
    #[test]
    fn decode_flac_is_sine() {
        let src = BuiltinSource::open(&fixture("tone.flac"), 0, None).expect("open flac");
        let got: Vec<i16> = src.collect();
        let mono: Vec<i16> = got.iter().step_by(2).copied().collect();
        let corr = correlation_with_sine(&mono, 44_100);
        let n = mono.len().min(16);
        eprintln!(
            "[decode-check] flac pearson={corr:.3} len={} mono16={:?}",
            mono.len(),
            &mono[..n]
        );
        assert!(corr > 0.7, "flac decode looks like whitenoise (pearson={corr:.3})");
    }

    /// 生成 WAVE_FORMAT_EXTENSIBLE WAV；sub_tag 写在 SubFormat GUID 的前 2 字节。
    fn write_extensible_wav(path: &Path, sub_tag: u16) {
        let mut buf = Vec::with_capacity(128);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&124u32.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&0xfffeu16.to_le_bytes()); // WAVE_FORMAT_EXTENSIBLE
        buf.extend_from_slice(&2u16.to_le_bytes()); // channels
        buf.extend_from_slice(&44_100u32.to_le_bytes()); // sample rate
        buf.extend_from_slice(&(44_100u32 * 4).to_le_bytes()); // byte rate
        buf.extend_from_slice(&4u16.to_le_bytes()); // block align
        buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        buf.extend_from_slice(&22u16.to_le_bytes()); // cbSize
        buf.extend_from_slice(&16u16.to_le_bytes()); // valid bits per sample
        buf.extend_from_slice(&3u32.to_le_bytes()); // channel mask: FL / FR
        buf.extend_from_slice(&sub_tag.to_le_bytes()); // SubFormat GUID 前 2 字节
        buf.extend_from_slice(&[0u8; 14]); // GUID 余下部分
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&64u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 64]);
        std::fs::write(path, buf).expect("write extensible wav");
    }

    /// EXTENSIBLE 的 SubFormat、RF64/BW64 不能只看外层 tag（对应「WAV 非常规封装」）。
    #[test]
    fn extensible_and_rf64_wav_routing() {
        let dir = std::env::temp_dir().join("tplayer_ext_probe_test");
        std::fs::create_dir_all(&dir).ok();

        let pcm = dir.join("ext_pcm.wav");
        write_extensible_wav(&pcm, 0x0001);
        assert!(!needs_compat_container(&pcm), "EXTENSIBLE PCM WAV must stay native");

        let compressed = dir.join("ext_dts.wav");
        write_extensible_wav(&compressed, 0x2001);
        assert!(
            needs_compat_container(&compressed),
            "EXTENSIBLE with non-PCM SubFormat must go to compat"
        );

        for name in ["RF64", "BW64"] {
            let path = dir.join(format!("{}.wav", name.to_ascii_lowercase()));
            let mut buf = name.as_bytes().to_vec();
            buf.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
            buf.extend_from_slice(b"WAVE");
            buf.extend_from_slice(b"ds64");
            buf.extend_from_slice(&28u32.to_le_bytes());
            buf.extend_from_slice(&[0u8; 28]);
            std::fs::write(&path, buf).expect("write rf64 head");
            assert!(needs_compat_container(&path), "{name} must go to compat");
        }
    }

    /// 压缩流魔数/同步字偏离 data 起点，以及桌面已有但 Android 漏掉的 DTS 同步字。
    #[test]
    fn late_magic_and_dts_hd_sync_are_detected() {
        let dir = std::env::temp_dir().join("tplayer_late_probe_test");
        std::fs::create_dir_all(&dir).ok();
        for (name, magic, offset) in [
            ("late_wvpk", *b"wvpk", 100usize),
            ("dts_hd", [0x64, 0x58, 0x20, 0x25], 8),
            ("dts_14le", [0xe8, 0x00, 0x1f, 0xff], 0),
            ("dts_16le", [0x01, 0x80, 0xfe, 0x7f], 0),
        ] {
            let path = dir.join(format!("{name}.wav"));
            write_wav(&path, 44_100, 2, 16, &gen_sine(44_100, 2));
            let mut bytes = std::fs::read(&path).expect("read wav");
            bytes[44 + offset..48 + offset].copy_from_slice(&magic);
            std::fs::write(&path, bytes).expect("write disguised wav");
            assert!(needs_compat_container(&path), "{name} must go to compat");
        }
    }
}
