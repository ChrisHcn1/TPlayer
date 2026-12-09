//! SACD ISO 解析（纯 Rust 实现，零外部 crate 依赖）。
//!
//! Scarlet Book 规范下的 SACD 镜像特征：
//! - 非标准 ISO9660/UDF 文件系统；直接按 LBA（2048 字节/扇区）访问 Master TOC。
//! - Master TOC 在偏移 0x10000（第一个 TOC 扇区通常位于 LBA 0x20000 附近），
//!   以魔数 "SACDMTA\0" 开头。
//! - 区域 TOC（2ch / 6ch）记录该区域的曲目数、每轨起始 LBA、帧数、文本元数据。
//! - 音频数据按 DSD 帧组织：DSD64 = 每帧 588 字节（双声道），每秒 75 帧。
//!
//! 本模块只做"解析 + 导出临时 DSF"，把解码（DSD→PCM）交给现有 FFmpeg 管道——
//! 这样与项目已有的 dsf/dff 路径完全共用 seek / volume / replaygain 逻辑。
//!
//! 注意：多声道区规范强制 DST 压缩，当前版本只解析 2ch 立体声区（绝大多数音乐碟
//! 立体声区是未压缩 DSD，ffmpeg 可以直接解码）；DST 压缩轨会标记为不可播放，
//! 并返回明确错误以便后续版本集成 DST 解压。
//!
//! v2.0.2 起：DST 压缩区与多声道（5.1）区改由随包分发的 sacd_extract 解码
//! （见 `extract_track_via_external`），两区曲目都会入库（标题带 `[5.1]` 后缀）。

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use serde::{Deserialize, Serialize};

use super::models::{album_id_of, Track};

/// SACD 扇区大小（字节）
const SACD_SECTOR_SIZE: u64 = 2048;
/// Sony ScarletBooks ISO 每扇区块头长度（v9 实测确认：2048 字节扇区 = 32 字节块头 + 2016 字节 DSD 数据）。
/// 不剥离这些块头会把 32 字节垃圾混入 DSD 位流 → 宽带白噪。
const SACD_SECTOR_HEADER: u64 = 32;

/// ---- SACD 音频扇区/数据包解析常量（取自 sacd-ripper 的 scarletbook.h，权威值）----
/// 每个 2048 字节 LSN 的数据区布局（v6 起采用）：
///   audio_sector_header(1B) → 包信息头(2B × packet_info_count)
///   → frame_info(3B × frame_info_count；DST 为 4B) → 若干数据包
/// audio_sector_header 位域：bit0 dst_encoded、bit2-4 frame_info_count、bit5-7 packet_info_count。
/// 包信息头位域：bit15 frame_start、bit12-14 data_type、bit0-10 packet_length。
/// 旧版「机械跳过 32 字节、其余当连续 DSD」会把上述包头也当音频写入（实测比权威工具多出
/// 约 22 字节/扇区的垃圾）→ 与音量无关的宽带噪声底，且时长偏长。
const AUDIO_SECTOR_HEADER_SIZE: u64 = 1;
const AUDIO_PACKET_INFO_SIZE: u64 = 2;
/// DST 帧信息条目字节数；非 DST 取 `AUDIO_FRAME_INFO_SIZE - 1`（= 3）
const AUDIO_FRAME_INFO_SIZE: u64 = 4;
/// 单个数据包最大长度
const MAX_PACKET_SIZE: u64 = 2045;
/// 单声道单帧字节数（DSD64：SAMPLES_PER_FRAME 588 × 64 / 8 = 4704，取自 scarletbook.h）。
/// 未压缩 2ch 完整帧 = `FRAME_SIZE_64 * 2` = 9408 字节。
const FRAME_SIZE_64: usize = 4704;
/// 音频数据包类型（另有 DATA_TYPE_SUPPLEMENTARY=3、DATA_TYPE_PADDING=7）
const DATA_TYPE_AUDIO: u8 = 2;
/// DSF 文件头字节数（DSD chunk 28 + fmt chunk 52 + data chunk 头 12）。
pub(crate) const DSF_HEADER_BYTES: u64 = 92;
/// SACD 导出缓存目录版本：导出/校验逻辑变更时递增，整体失效旧缓存，
/// 避免复用更早版本（含去交错/位序/块头错误）产出的损坏 DSF（表现为播放噪声）。
/// v4：SACD 2ch 立体声区为连续 DSD 位流、无每 64KB 块头；每 DSD 帧 = 1176 字节，内为
/// 「588 字节 L + 588 字节 R」的**帧平面**布局（已用真实 ISO 实测：逐字节 L,R 交错假设会把
/// 同一声道奇偶字节拆成两路 → 塌缩为单声道并混叠成噪声）。抽取按帧平面去交错，并以
/// bits_per_sample=1（LSB-first）写出 DSF。
/// v5：DSF 头 `sampling_frequency` 改为写入 disc 实际 `dsd_sample_rate`（DSD64=2822400 /
/// DSD128=5644800 / DSD256=11289600），不再写死 2822400——否则 DSD128/256 的 SACD 头速率
/// 错误会导致 ffmpeg 按错误速率解码（变慢/失真/噪声）。
/// v6：抽取时对每字节做位反转（SACD MSB-first → DSF/LSB-first `dsd_lsbf`）。实测确认位反转方向正确
/// （不反转则频谱平坦度显著升高→更偏噪声）。
/// v7：**修正去交错粒度**：真实 SACD 2ch DSD 是「每帧 588L+588R 平面」而非「逐字节 L,R 交错」。
/// 旧 parity 去交错把同一声道奇偶字节拆为两路→单声道塌缩+混叠（听感为噪声）。改为帧平面去交错后
/// 跨多轨得到正常立体声（声道独立、包络正相关）。升级以整体失效旧版（噪声）缓存。
/// v11：**改为按权威扇区/数据包结构抽取**（对照 sacd-ripper 的 scarletbook_read.c /
/// dsf.c，并用同 ISO 的 sacd_extract 输出做基准校验）：
///   - 每个 2048 字节扇区的 **偏移 0** 即 audio_sector_header（不存在独立 32 字节扇区头），
///     其后为 2B×N 包信息头 → 3B×M frame_info（非 DST）→ 若干数据包；只取 data_type=2 的音频包。
///     旧版机械跳过 32 字节后把包头当音频写入 → 约 22 字节/扇区垃圾、与音量无关的宽带噪声底。
///   - 去交错回到**逐字节 L,R 交错**：用 sacd_extract 的 DSF 逐字节比对验证，本方式下
///     还原出的 L 声道与参考**完全一致**（前 32 字节逐字节相同），而帧平面去交错不匹配。
///   - 位反转（MSB-first → DSF 的 LSB-first）保持不变。
///   - 载荷长度改为抽取后回填 DSF 头，缓存改用文件自身头声明的大小做自校验。
pub(crate) const SACD_CACHE_VERSION: &str = "v12";
/// ScarletBooks ISO 头部扫描长度：覆盖 Master TOC / 碟级与曲目文本 / 两张 tracklist
/// （本样本中全部位于 < 0x114000，取 0x140000 留足余量且不深入音频区）。
const SB_HEAD_SCAN: u64 = 0x140000;
/// DSD64 帧大小（双声道，每帧 2 × 588 字节/声道 = 1176 字节）
const DSD64_FRAME_BYTES: u64 = 1176;
/// DSD64 帧率（帧/秒）：DSD64 = 64×44100 样本/声道/秒，每帧 4704 样本/声道，故 600 帧/秒
const DSD_FRAMES_PER_SEC: u64 = 600;
/// ScarletBooks 区 TOC 帧率（MM:SS:FF 中的 FF，75fps）。
const SACD_TOC_FPS: u32 = 75;
/// `SACDTRL1` / `SACDTRL2` 的固定数组长度（每个 255 条）：
/// start 数组占 255×4 字节，duration 数组紧随其后。
const SACD_TOC_ARRAY_LEN: usize = 255;
/// DSDIFF(DFF) 写入的 DSD 位率；ffmpeg 的 iff 解复用器会除以 8 得 352800Hz。
const DFF_SAMPLE_RATE: u32 = 2_822_400;
/// 单个 DST 帧最大字节数（sacd-ripper 的 MAX_DST_SIZE）。
const MAX_DST_FRAME_SIZE: usize = 1024 * 64;
/// DFF chunk 头：4 字节 id + 8 字节大端长度。
const DFF_CHUNK_HEADER: usize = 12;

/// SACD 区域类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SacdArea {
    Stereo2ch = 0,
    MultiCh = 1,
}

/// 从 ISO 中解析出的单条音轨（内部中间表示）
#[derive(Debug, Clone)]
pub struct SacdTrackMeta {
    pub track_number: u32,
    pub title: String,
    pub artist: Option<String>,
    /// 起始 LBA（扇区索引）
    pub start_lba: u64,
    /// 帧数（DSD 帧）
    pub frames: u64,
    /// 是否 DST 压缩
    pub is_dst: bool,
    /// 声道数（2 = 立体声区，6 = 5.1 多声道区）
    pub channels: u16,
}

/// 从 ISO 中解析出的整张专辑信息
#[derive(Debug)]
pub struct SacdDisc {
    pub album: String,
    pub artist: String,
    pub year: Option<u32>,
    pub area: SacdArea,
    pub dsd_sample_rate: u32, // DSD64/128/256
    pub tracks: Vec<SacdTrackMeta>,
    iso_path: PathBuf,
    file_size: u64,
    iso_mtime: i64,
    /// 立体声区 DSD 是否需抽取时去交错（Sony ScarletBooks ISO 为 true）。SACD 立体声区是连续
    /// DSD 位流、每扇区 2048 字节、每帧 1176 字节 = 588 字节/声道 ×2，帧内为「前 588 字节 = L、
    /// 后 588 字节 = R」的**帧平面**布局（**无每 64KB 块头**），抽取时按帧平面拆 L/R 并重排为 DSF 平面。
    /// 旧「SACDMTA」经验布局为 false（平坦顺序拷贝）。
    block_headers: bool,
    /// 末轨音频结束字节偏移（块结构导出时界定最后一轨；平坦布局用 file_size）。
    audio_end_byte: u64,
    /// 音频区为 DST 压缩或非标准布局（无 Sony 音频扇区签名），无法按裸 DSD 导出。
    /// 典型：SACD 多声道区与部分立体声区使用 DST 压缩，需专用解码器；
    /// 这类镜像请先用 sacd_extract 等工具转换为 DSF 再入库播放。
    pub unsupported: bool,
    /// 多声道（5.1）区曲目数（0 = 无多声道区）。两区曲目按相同顺序对应。
    pub multich_track_count: usize,
    /// 多声道区独立曲目元数据（不再复用立体声区标题/时长）。
    pub multich_tracks: Vec<SacdTrackMeta>,
    /// 多声道区权威每轨时长（秒），来自 MCh 区 `SACDTRL2`。
    multich_durations: Vec<f64>,
    /// 多声道区音频结束扇区，供末轨 DST 帧抽取界定范围。
    multich_audio_end_lsn: u64,
    /// 两区各轨在区 TOC 里的起始时间码（75fps 帧号），用于裁剪每轨 DST 帧。
    stereo_start_frames: Vec<u32>,
    multich_start_frames: Vec<u32>,
    /// 权威每轨时长（秒）：直接来自 `SACDTRL2` 的 MM:SS:FF 时长码，
    /// 与 Windows `sacd_extract -P` 输出逐轨一致。Android 无外部工具时同样可用，
    /// 不能再按 DST 压缩后的数据量推算（会把 5:52 显示成 2:22）。
    probed_durations: Option<Vec<f64>>,
}

impl SacdDisc {
    /// 打开 SACD ISO 并解析 Master TOC；不是 SACD 镜像或解析失败返回 None。
    pub fn open(iso_path: &Path) -> Option<Self> {
        let mut file = File::open(iso_path).ok()?;
        let file_size = file.metadata().ok()?.len();
        let iso_mtime = file
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        // 尝试若干已知 Master TOC 偏移（不同压碟/抓轨工具可能不同）
        let mtoc_offsets = [
            0x20000u64 * SACD_SECTOR_SIZE, // 规范：LBA 0x20000（SACD 最常见）
            0u64, // 部分镜像 TOC 前移（LBA 0）
            0x10000u64 * SACD_SECTOR_SIZE, // 部分抓轨偏移
            0x30000u64 * SACD_SECTOR_SIZE, // 部分压碟/抓轨工具偏移
            0x40000u64 * SACD_SECTOR_SIZE,
            0x80000u64 * SACD_SECTOR_SIZE,
        ];

        let mut toc_buf = vec![0u8; 32 * 1024]; // 32KB 足以覆盖 Master TOC 头
        let mut disc: Option<SacdDisc> = None;

        for off in mtoc_offsets {
            if off >= file_size {
                continue;
            }
            if file.seek(SeekFrom::Start(off)).is_err() {
                continue;
            }
            let n = file.read(&mut toc_buf).unwrap_or(0);
            if n < 16 {
                continue;
            }
            // Master TOC 魔数
            if &toc_buf[0..8] == b"SACDMTA\x00" || &toc_buf[4..12] == b"SACDMTA\x00" {
                if let Some(d) = parse_toc(&toc_buf[..n], iso_path, file_size, iso_mtime) {
                    disc = Some(d);
                    break;
                }
            }
        }

        // 降级方案：扫描文件头 4MB 找 Master TOC 签名（部分镜像 TOC 位置偏后）
        if disc.is_none() {
            let mut head = vec![0u8; 4 * 1024 * 1024];
            let _ = file.seek(SeekFrom::Start(0));
            let n = file.read(&mut head).unwrap_or(0);
            if n >= 8 {
                for i in 0..n.saturating_sub(8) {
                    if &head[i..i + 8] == b"SACDMTA\x00" {
                        if let Some(d) = parse_toc(
                            &head[i..n.min(i + 32 * 1024)],
                            iso_path,
                            file_size,
                            iso_mtime,
                        ) {
                            disc = Some(d);
                            break;
                        }
                    }
                }
            }
        }

        // Sony ScarletBooks 变体（SACDMTOC / SACDText / SACDTRL1 / SACDTTxt）：
        // 真实抓轨 ISO 使用该结构，而非上面假设的 "SACDMTA" 经验布局。
        // 读取头部区域（TOC + 文本，不含音频）解析曲目表与标题。
        if disc.is_none() {
            let head_len = file_size.min(SB_HEAD_SCAN) as usize;
            let mut head = vec![0u8; head_len];
            let _ = file.seek(SeekFrom::Start(0));
            // 循环读满：单次 read 可能返回不足一整块（大文件/信号中断）
            let mut filled = 0usize;
            while filled < head_len {
                match file.read(&mut head[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(_) => break,
                }
            }
            if filled > 0 {
                head.truncate(filled);
                // 优先用 Master TOC 定位并按 LSN 读取两张 Area TOC：这是与
                // Windows `sacd_extract -P` 完全相同的权威参数来源，且纯 Rust、
                // 不依赖任何外部可执行文件，Android / 桌面逐轨结果一致。
                disc = parse_scarletbooks_authoritative(
                    &head,
                    &mut file,
                    iso_path,
                    file_size,
                    iso_mtime,
                )
                .or_else(|| parse_scarletbooks(&head, iso_path, file_size, iso_mtime));
            }
        }

        disc
    }

    /// 把某一音轨的 DSD 数据导出为临时 DSF 文件，返回临时文件路径。
    ///
    /// DSF 是标准 DSD 文件格式，ffmpeg 原生支持（现有 dsf 路径即可直接解码）。
    /// 仅用于未压缩 DSD 轨；DST 压缩轨返回 Err。
    /// 导出为 DSF。`track_index` 为两区合并索引：前 n 条立体声区，其后为多声道区。
    /// 多声道未压缩轨复用对应曲目的立体声元数据（起止扇区与帧数）。
    pub fn export_track_to_dsf(&self, track_index: usize, out_path: &Path) -> std::io::Result<()> {
        let stereo_len = self.tracks.len();
        let (t, is_dst, unsupported, area_start_lba, area_end_lba) = if track_index < stereo_len {
            let t = &self.tracks[track_index];
            let end = if track_index + 1 < stereo_len {
                self.tracks[track_index + 1].start_lba
            } else {
                self.audio_end_byte.div_ceil(SACD_SECTOR_SIZE).max(t.start_lba + 1)
            };
            (t, t.is_dst, self.unsupported, t.start_lba, end)
        } else {
            let i = track_index - stereo_len;
            let mc = self.multich_tracks.get(i).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "SACD 曲目索引越界")
            })?;
            let base = self.tracks.get(i).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "SACD 多声道轨元数据缺失")
            })?;
            let end = if i + 1 < self.multich_tracks.len() {
                self.multich_tracks[i + 1].start_lba
            } else {
                self.multich_audio_end_lsn.max(mc.start_lba + 1)
            };
            (base, mc.is_dst, self.unsupported, mc.start_lba, end)
        };
        if is_dst {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "SACD 该音轨为 DST 压缩，需解压为 DFF/DSF 后播放",
            ));
        }
        if unsupported {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "该 SACD 音频区布局不受支持，无法直接导出 DSF",
            ));
        }

        // 载荷长度无法预先精确预测，先写占位 DSF 头，抽取完成后按真实字节数回填。
        let mut out = File::create(out_path)?;
        write_dsf_header(&mut out, 0, 2, self.dsd_sample_rate, 0)?;

        let payload_len = if self.block_headers {
            export_dsd_stream(&self.iso_path, &mut out, area_start_lba, area_end_lba)?
        } else {
            // 旧「SACDMTA」平坦布局：按本轨扇区区间顺序拷贝
            let start_byte = area_start_lba * SACD_SECTOR_SIZE;
            let end_byte = area_end_lba * SACD_SECTOR_SIZE;
            let mut file = File::open(&self.iso_path)?;
            file.seek(SeekFrom::Start(start_byte))?;
            use std::io::Write;
            let mut remaining = end_byte.saturating_sub(start_byte) as usize;
            let mut buf = vec![0u8; 64 * 1024];
            let mut written: u64 = 0;
            while remaining > 0 {
                let to_read = remaining.min(buf.len());
                let n = file.read(&mut buf[..to_read])?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                written += n as u64;
                remaining -= n;
            }
            written
        };

        out.seek(SeekFrom::Start(0))?;
        write_dsf_header(&mut out, 0, 2, self.dsd_sample_rate, payload_len)?;
        Ok(())
    }

    /// 把 DST 压缩轨抽取为 DSDIFF(DFF) 文件（Android / 桌面共用纯 Rust 路径）。
    ///
    /// Windows 有 `sacd_extract.exe` 可直接输出 DSF；Android 沙箱没有外部可执行文件，
    /// 但内置 FFmpeg 含 `dst` 解码器，故把 ISO 里的 DST 帧按区 TOC 时间码裁剪后
    /// 封装成标准 DFF（`CMPR=DST ` + `FRTE` + `DSTF`），交给 `FfmpegSource` 解码。
    /// 两区参数、命名、裁剪边界来自同一份 Master/Area TOC，跨平台逐轨一致。
    pub fn export_track_to_dff(
        &self,
        track_index: usize,
        out_path: &Path,
    ) -> std::io::Result<()> {
        let stereo_len = self.tracks.len();
        let (meta, start_lba, end_lba, start_frames, duration_frames) =
            if track_index < stereo_len {
                let t = &self.tracks[track_index];
                let end = if track_index + 1 < stereo_len {
                    self.tracks[track_index + 1].start_lba
                } else {
                    self.audio_end_byte.div_ceil(SACD_SECTOR_SIZE)
                };
                let dur = self
                    .probed_durations
                    .as_ref()
                    .and_then(|v| v.get(track_index).copied())
                    .unwrap_or_else(|| (t.frames as f64) / (DSD_FRAMES_PER_SEC as f64));
                (
                    t,
                    t.start_lba,
                    end,
                    self.stereo_start_frames
                        .get(track_index)
                        .copied()
                        .unwrap_or(0),
                    (dur * SACD_TOC_FPS as f64).round() as u32,
                )
            } else {
                let i = track_index - stereo_len;
                let t = self.multich_tracks.get(i).ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "SACD 曲目索引越界",
                    )
                })?;
                let end = if i + 1 < self.multich_tracks.len() {
                    self.multich_tracks[i + 1].start_lba
                } else {
                    self.multich_audio_end_lsn
                };
                let dur = self
                    .multich_durations
                    .get(i)
                    .copied()
                    .unwrap_or_else(|| (t.frames as f64) / (DSD_FRAMES_PER_SEC as f64));
                (
                    t,
                    t.start_lba,
                    end,
                    self.multich_start_frames.get(i).copied().unwrap_or(0),
                    (dur * SACD_TOC_FPS as f64).round() as u32,
                )
            };
        if !meta.is_dst {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "该轨非 DST 压缩，应导出 DSF",
            ));
        }
        if end_lba <= start_lba || duration_frames == 0 {
            return Err(std::io::Error::other("SACD 分轨边界或时长无效"));
        }
        let frames = collect_dst_frames(
            &self.iso_path,
            start_lba,
            end_lba,
            start_frames,
            duration_frames,
        )?;
        if frames.is_empty() {
            return Err(std::io::Error::other("未抽取到任何完整 DST 帧"));
        }
        write_dff(out_path, meta.channels, &frames)
    }

    /// 用外部 sacd_extract 把某轨解码为 DSF 并写入 `out_path`。
    ///
    /// 适用场景（内置裸 DSD 导出覆盖不了的情况）：
    ///  - DST 压缩的立体声区（如 Fourplay Energy 的 2ch 区）；
    ///  - 多声道（5.1）区（SACDTRL2，多为 DST，且扇区表语义与立体声区不同）。
    ///
    /// sacd_extract 自行解析 ISO 的区结构，我们只需给出区（`-2` / `-m`）与曲目号
    /// （`-t N`，1-based），输出 DSF（`-s`）到临时目录后取回。该工具随安装包分发
    /// （tauri.conf.json bundle.resources → bin/sacd_extract.exe，GPL-3.0）。
    pub fn extract_track_via_external(
        &self,
        track_number: u32,
        multich: bool,
        out_path: &Path,
    ) -> std::io::Result<()> {
        // MSIX/Store 版只有纯 Rust 轨道导出 + 进程内自编译 DST 解码，
        // 不查找也不执行包外 sacd_extract.exe（Store 沙箱禁止）。
        if crate::deps::external_tools_forbidden() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "external decoder tools are disabled in self-built packaged builds",
            ));
        }
        let exe = resolve_sacd_extract().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "未找到 sacd_extract（请在「设置 → 解码组件」中安装 SACD Extract 后重试），无法解码该音轨",
            )
        })?;

        // 临时输出目录：sacd_extract 会在其下建 <专辑>/<Stereo|6ch>/ 子目录
        let work = out_path.with_extension("extract-work");
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work)?;

        let mut cmd = crate::util::hidden_command(&exe);
        apply_sacd_extract_env(&mut cmd);
        cmd.arg(if multich { "-m" } else { "-2" })
            .arg("-s") // 输出 DSF
            .arg("-t")
            .arg(track_number.to_string())
            .arg("-i")
            .arg(&self.iso_path)
            .arg("-y")
            .arg(&work)
            // 隔离工作目录，避免读取/生成 sacd_extract.cfg 到用户目录
            .current_dir(&work)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let out = cmd.output()?;
        if !out.status.success() {
            let detail = String::from_utf8_lossy(&out.stderr);
            let last = detail.lines().last().unwrap_or("").trim();
            let _ = std::fs::remove_dir_all(&work);
            return Err(std::io::Error::other(format!(
                "sacd_extract 解码失败（退出码 {:?}）：{}",
                out.status.code(),
                last
            )));
        }

        let dsf = find_first_dsf(&work).ok_or_else(|| {
            let _ = std::fs::remove_dir_all(&work);
            std::io::Error::other("sacd_extract 未产出 DSF 文件")
        })?;
        let copied = std::fs::copy(&dsf, out_path);
        let _ = std::fs::remove_dir_all(&work);
        copied.map(|_| ())
    }

    /// 某轨导出为 DSF 后的预期文件总字节数（DSF 头 + DSD 载荷）。
    /// 播放链路据此校验磁盘缓存是否与当前导出一致，避免复用旧版/损坏的 DSF（噪声）。
    /// 仅适用于内置（未压缩 DSD）导出路径。
    pub fn exported_dsf_len(&self, track_index: usize) -> u64 {
        let stereo_len = self.tracks.len();
        let (t, start_lba, end_lba) = if track_index < stereo_len {
            let t = &self.tracks[track_index];
            let end_lba = if track_index + 1 < stereo_len {
                self.tracks[track_index + 1].start_lba
            } else {
                self.audio_end_byte.div_ceil(SACD_SECTOR_SIZE).max(t.start_lba + 1)
            };
            (t, t.start_lba, end_lba)
        } else {
            let i = track_index - stereo_len;
            let Some(mc) = self.multich_tracks.get(i) else {
                return DSF_HEADER_BYTES;
            };
            let Some(base) = self.tracks.get(i) else {
                return DSF_HEADER_BYTES;
            };
            let end_lba = if i + 1 < self.multich_tracks.len() {
                self.multich_tracks[i + 1].start_lba
            } else {
                self.multich_audio_end_lsn.max(mc.start_lba + 1)
            };
            (base, mc.start_lba, end_lba)
        };
        // v9：与 export_track_to_dsf 保持一致——数据起点 = 扇区边界 + 32 字节块头
        let start = start_lba * SACD_SECTOR_SIZE + SACD_SECTOR_HEADER;
        let end = end_lba * SACD_SECTOR_SIZE;
        let payload = if self.block_headers {
            sacd_block_payload_len(start, end.max(start + 1))
        } else {
            t.frames * DSD64_FRAME_BYTES
        };
        DSF_HEADER_BYTES + payload
    }

    /// 导出为 Track 模型（供曲库扫描直接 upsert）
    ///
    /// 两区曲目都会入库：立体声区每条一轨（`sacd_area = Stereo2ch`），多声道区
    /// （若有）同样每条一轨（`sacd_area = MultiCh`，标题带 `[5.1]` 后缀），
    /// 用户可在曲库中任选版本播放。`sacd_track_index` 为合并列表中的索引
    /// （前 n 条 = 立体声区，其后 = 多声道区）。
    /// 复核每轨真实时长。
    ///
    /// 权威时长已在 `open()` 从区 TOC 的 `SACDTRL2` 时长码解析（MM:SS:FF，
    /// 与 Windows `sacd_extract -P` 输出同源、逐轨一致），Android 无外部工具
    /// 时同样可用。Windows 上若工具存在再用 `-P` 复核一次；工具缺失、解析失败
    /// 或曲目数不匹配时保持 TOC 值，绝不回退「压缩数据量 / 每帧字节数」推算。
    pub fn probe_durations(&mut self) {
        if let Some(d) = probe_durations_via_external(&self.iso_path) {
            if d.len() == self.tracks.len() {
                self.probed_durations = Some(d);
            }
        }
    }

    /// 是否已拿到探测时长（调用方据此决定是否写回库，避免把推算值当权威值）
    pub fn has_probed_durations(&self) -> bool {
        self.probed_durations.is_some()
    }

    /// 该轨是否 DST 压缩：直接取区 TOC 的 `frame_format`（0 = DST），
    /// 不再用「真实时长 vs 数据量」倍率猜测——后者依赖外部 `-P`，Android 恒为 false。
    pub fn track_is_compressed(&self, index: usize) -> bool {
        self.tracks.get(index).is_some_and(|t| t.is_dst) || self.unsupported
    }

    /// 单轨时长：优先探测值，否则按数据量推算（对未压缩区准确，DST 区偏短）
    fn track_duration(&self, i: usize, t: &SacdTrackMeta) -> f64 {
        self.probed_durations
            .as_ref()
            .and_then(|v| v.get(i).copied())
            .unwrap_or_else(|| (t.frames as f64) / (DSD_FRAMES_PER_SEC as f64))
    }

    pub fn to_tracks(&self) -> Vec<Track> {
        let album = self.album.clone();
        let artist = self.artist.clone();
        let first_artist = artist.as_str();
        let album_id = Some(album_id_of(&album, first_artist));
        let stereo_len = self.tracks.len();

        let mut tracks: Vec<Track> =
            Vec::with_capacity(stereo_len + self.multich_tracks.len());
        for (i, t) in self.tracks.iter().enumerate() {
            let duration = self.track_duration(i, t);
            let artists = t
                .artist
                .as_ref()
                .map(|a| split_artists(a))
                .unwrap_or_else(|| split_artists(&artist));
            let base_title = if t.title.trim().is_empty() {
                format!("Track {:02}", t.track_number)
            } else {
                t.title.clone()
            };
            let fmt = if t.is_dst || self.unsupported {
                "iso-dst"
            } else {
                "iso-dsd"
            };
            tracks.push(Track {
                id: sacd_track_id(&self.iso_path, t.track_number, false),
                title: base_title,
                artists,
                album: album.clone(),
                album_id: album_id.clone(),
                duration,
                track_number: if t.track_number == 0 {
                    None
                } else {
                    Some(t.track_number)
                },
                year: self.year,
                file_path: self.iso_path.to_string_lossy().to_string(),
                file_size: self.file_size,
                format: fmt.to_string(),
                bitrate: None,
                sample_rate: Some(self.dsd_sample_rate),
                rating: None,
                genre: None,
                composer: None,
                disc_number: None,
                has_cover: false,
                replaygain_db: None,
                replaygain_peak: None,
                replaygain_album_db: None,
                replaygain_album_peak: None,
                added_at: chrono::Utc::now().timestamp(),
                modified_at: self.iso_mtime,
                is_cue: false,
                cue_offset: None,
                cue_source: None,
                is_sacd: true,
                sacd_track_index: i as u32,
                sacd_area: Some(SacdArea::Stereo2ch),
                sacd_dsd_rate: Some(self.dsd_sample_rate.to_string()),
                codec: None,
                codec_profile: None,
                metadata_pending: false,
                iso_placeholder: false,
            });
        }

        // 多声道区使用**自己的** Area TOC：独立曲目数、标题、时长码与压缩标志，
        // 不再复用立体声区（实测 Energy 两区时长并不完全一致，如第 2/3/10 轨）。
        for (i, t) in self.multich_tracks.iter().enumerate() {
            let duration = self
                .multich_durations
                .get(i)
                .copied()
                .unwrap_or_else(|| (t.frames as f64) / (DSD_FRAMES_PER_SEC as f64));
            let artists = t
                .artist
                .as_ref()
                .map(|a| split_artists(a))
                .unwrap_or_else(|| split_artists(&artist));
            let base_title = if t.title.trim().is_empty() {
                format!("Track {:02}", t.track_number)
            } else {
                t.title.clone()
            };
            tracks.push(Track {
                id: sacd_track_id(&self.iso_path, t.track_number, true),
                title: format!("{base_title} [5.1]"),
                artists,
                album: album.clone(),
                album_id: album_id.clone(),
                duration,
                track_number: if t.track_number == 0 {
                    None
                } else {
                    Some(t.track_number)
                },
                year: self.year,
                file_path: self.iso_path.to_string_lossy().to_string(),
                file_size: self.file_size,
                format: if t.is_dst { "iso-dst" } else { "iso-dsd" }.to_string(),
                bitrate: None,
                sample_rate: Some(self.dsd_sample_rate),
                rating: None,
                genre: None,
                composer: None,
                disc_number: None,
                has_cover: false,
                replaygain_db: None,
                replaygain_peak: None,
                replaygain_album_db: None,
                replaygain_album_peak: None,
                added_at: chrono::Utc::now().timestamp(),
                modified_at: self.iso_mtime,
                is_cue: false,
                cue_offset: None,
                cue_source: None,
                is_sacd: true,
                sacd_track_index: (stereo_len + i) as u32,
                sacd_area: Some(SacdArea::MultiCh),
                sacd_dsd_rate: Some(self.dsd_sample_rate.to_string()),
                codec: None,
                codec_profile: None,
                metadata_pending: false,
                iso_placeholder: false,
            });
        }
        tracks
    }
}

/// 从 Master TOC 头部解析专辑与曲目信息。
///
/// 这个实现采用 Scarlet Book 规范的字段偏移（保守版），覆盖市面上常见抓轨。
/// 对于编码异常或私有扩展的镜像，失败时返回 None，不阻断整个扫描。
fn parse_toc(
    toc: &[u8],
    iso_path: &Path,
    file_size: u64,
    iso_mtime: i64,
) -> Option<SacdDisc> {
    if toc.len() < 64 {
        return None;
    }

    // Master TOC 头结构（简化）:
    // offset 0: 8字节 "SACDMTA\0"
    // offset 8: 1字节区域数, 1字节保留
    // offset 0x10: 区域TOC偏移表 (每个区域 8 字节)
    // 我们优先解析 2ch 区（区域 0），因为多声道区多为 DST 压缩
    // 区域 TOC:
    // offset 0x80 within area TOC: 曲目数 u8
    // 曲目表每条 16 字节: start_lba(u32) | frames(u32) | flags(u8) | reserved(7)
    // 文本区位于区域 TOC 末尾，以 0x20 字节为单位存储专辑名/艺人/曲目名

    // 尝试定位文本区（简化实现：从 TOC 0x100 起的偏移中按已知结构扫）
    let album = read_sacd_text(toc, 0x100).unwrap_or_else(|| {
        iso_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Unknown SACD")
            .to_string()
    });
    let artist = read_sacd_text(toc, 0x200).unwrap_or_else(|| "Unknown Artist".to_string());
    let year = None; // SACD TOC 中 year 无标准字段，留给同目录/在线元数据补齐

    // 尝试解析 2ch 区曲目表
    // 起始 LBA / frames 在 TOC 中按大端 u32 排列；默认 DSD64
    let area_toc_base = 0x800usize; // 经验偏移（2ch 区 TOC 起点）
    let track_count = read_u8(toc, area_toc_base).unwrap_or(0) as usize;

    let mut tracks = Vec::new();
    if track_count > 0 && track_count <= 99 {
        // 曲目表通常紧跟区域头，每轨 16 字节
        let table_base = area_toc_base + 0x80;
        for i in 0..track_count {
            let off = table_base + i * 16;
            if off + 16 > toc.len() {
                break;
            }
            let start_lba = read_u32_be(toc, off).unwrap_or(0) as u64;
            let frames = read_u32_be(toc, off + 4).unwrap_or(0) as u64;
            let flags = toc.get(off + 8).copied().unwrap_or(0);
            let is_dst = (flags & 0x02) != 0; // DST 标志位

            // 粗略校验：LBA 必须落在镜像范围内，帧数 > 0
            if start_lba == 0 || frames == 0 || start_lba * SACD_SECTOR_SIZE >= file_size {
                continue;
            }

            // 曲目名从 TOC 文本区查找（偏移 0x1000 起，每 0x60 字节一轨）
            let title_off = 0x1000 + i * 0x60;
            let title = read_sacd_text(toc, title_off)
                .unwrap_or_else(|| format!("Track {:02}", i + 1));

            tracks.push(SacdTrackMeta {
                track_number: (i + 1) as u32,
                title,
                artist: None, // 曲目级艺术家与专辑相同；如需 per-track 可扩展
                start_lba,
                frames,
                is_dst,
                channels: 2, // 旧「SACDMTA」经验布局仅覆盖立体声区
            });
        }
    }

    // 如果按经验偏移没读到曲目，使用启发式：在 TOC 中扫描连续的（LBA, frames）对
    if tracks.is_empty() {
        tracks = heuristic_track_table(toc, file_size);
    }

    if tracks.is_empty() {
        return None;
    }

    Some(SacdDisc {
        album,
        artist,
        year,
        area: SacdArea::Stereo2ch,
        dsd_sample_rate: 2_822_400, // DSD64 默认
        tracks,
        iso_path: iso_path.to_path_buf(),
        file_size,
        iso_mtime,
        block_headers: false,
        audio_end_byte: file_size,
        unsupported: false,
        multich_track_count: 0,
        multich_tracks: Vec::new(),
        multich_durations: Vec::new(),
        multich_audio_end_lsn: 0,
        stereo_start_frames: Vec::new(),
        multich_start_frames: Vec::new(),
        probed_durations: None,
    })
}

/// 启发式：在 TOC 数据中扫描符合"start_lba 递增、frames 合理"的连续条目
fn heuristic_track_table(toc: &[u8], file_size: u64) -> Vec<SacdTrackMeta> {
    let mut tracks: Vec<SacdTrackMeta> = Vec::new();
    let mut last_lba: u64 = 0;
    // 扫描窗口：每 16 字节为一个候选槽位
    for base in (0x800..toc.len().saturating_sub(16)).step_by(16) {
        let start_lba = match read_u32_be(toc, base) {
            Some(v) if v > 0 => v as u64,
            _ => continue,
        };
        let frames = match read_u32_be(toc, base + 4) {
            Some(v) if v > 0 => v as u64,
            _ => continue,
        };
        // 合理性校验：
        // - LBA 在镜像内
        // - 帧数对应合理时长（3秒 ~ 60分钟）
        // - LBA 单调递增
        let min_frames = 3 * DSD_FRAMES_PER_SEC;
        let max_frames = 60 * 60 * DSD_FRAMES_PER_SEC;
        if start_lba * SACD_SECTOR_SIZE >= file_size
            || frames < min_frames
            || frames > max_frames
            || start_lba <= last_lba
        {
            continue;
        }
        // 相邻条目的间隔与帧数对应（粗略验证）
        if last_lba > 0 {
            let expected_bytes = tracks.last().unwrap().frames * DSD64_FRAME_BYTES;
            let actual_bytes = (start_lba - last_lba) * SACD_SECTOR_SIZE;
            // 允许 2 个扇区容差（TOC 与音频数据对齐）
            if actual_bytes.saturating_sub(expected_bytes) > 2 * SACD_SECTOR_SIZE
                && expected_bytes.saturating_sub(actual_bytes) > 2 * SACD_SECTOR_SIZE
            {
                // 不满足连续性则认为上一组已结束；若当前集合 < 2 条则清空重来
                if tracks.len() < 2 {
                    tracks.clear();
                } else {
                    break;
                }
            }
        }
        tracks.push(SacdTrackMeta {
            track_number: (tracks.len() + 1) as u32,
            title: format!("Track {:02}", tracks.len() + 1),
            artist: None,
            start_lba,
            frames,
            is_dst: false, // 启发式无法判定 DST，按 DSD 处理；后续失败再回退
            channels: 2,
        });
        last_lba = start_lba;
    }
    tracks
}

/// 写 DSF 文件头（DSD64 双声道）。
///
/// DSF 规范参考：DSF File Format Specification v1.01（Sony）
/// 布局：
///   [0..27]     "DSD " chunk: id=DSD , size=28, file_size(头+data), offset_to_data=80
///   [28..79]    fmt chunk: 52 字节格式块（版本=1, format_id=0(DSD),
///               channel_type=2(双声道), channel_num=2, sample_rate=2822400,
///               bits_per_sample=1, sample_count=每声道样本数, block_size=4096, reserved）
///   [80..]      data chunk: "data" + data_size + DSD 数据
fn write_dsf_header<W: std::io::Write>(
    w: &mut W,
    _frames: u64,
    channels: u32,
    sample_rate: u32, // DSD 采样率（DSD64=2822400 / DSD128=5644800 / DSD256=11289600，动态传入）
    data_bytes: u64,
) -> std::io::Result<()> {
    let data_offset: u64 = 80;
    let file_size = data_offset + 12 + data_bytes; // 92 + "data"+size + payload

    // DSD chunk (28 bytes)
    w.write_all(b"DSD ")?;
    w.write_all(&28u64.to_le_bytes())?;
    w.write_all(&file_size.to_le_bytes())?;
    w.write_all(&data_offset.to_le_bytes())?;

    // fmt chunk (52 bytes, starts at offset 28)
    w.write_all(b"fmt ")?;
    w.write_all(&52u64.to_le_bytes())?; // fmt chunk size = 52 (version..reserved)
    w.write_all(&1u32.to_le_bytes())?; // format version = 1
    w.write_all(&0u32.to_le_bytes())?; // format id = 0 (DSD raw)
    w.write_all(&2u32.to_le_bytes())?; // channel type = 2 (stereo)
    w.write_all(&channels.to_le_bytes())?; // channel num = 2
    w.write_all(&sample_rate.to_le_bytes())?; // sampling rate = 传入的 DSD 速率（不再写死 2822400）
    w.write_all(&1u32.to_le_bytes())?; // bits per sample = 1
    // 每声道样本数 = 总 bit 数 / 声道数（1 bit per sample）；DSF fmt 的 SampleCount 为每声道值
    let sample_count = data_bytes * 8 / channels as u64;
    w.write_all(&sample_count.to_le_bytes())?;
    w.write_all(&4096u32.to_le_bytes())?; // block size per channel = 4096 bytes
    w.write_all(&0u32.to_le_bytes())?; // reserved

    // data chunk header (12 bytes)
    w.write_all(b"data")?;
    w.write_all(&data_bytes.to_le_bytes())?;
    Ok(())
}

// ====== 工具函数 ======

fn read_u8(buf: &[u8], off: usize) -> Option<u8> {
    buf.get(off).copied()
}
fn read_u32_be(buf: &[u8], off: usize) -> Option<u32> {
    if off + 4 > buf.len() {
        return None;
    }
    Some(u32::from_be_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
    ]))
}

/// 从 buf 的指定偏移读取 SACD 文本（UTF-8/ASCII，以 \0 或全 0x00 结尾）。
/// SACD TOC 文本常见是 Latin-1/Shift-JIS，这里做 lossy 处理，非 ASCII 字符按 UTF-8 尝试。
fn read_sacd_text(buf: &[u8], offset: usize) -> Option<String> {
    if offset >= buf.len() {
        return None;
    }
    let slice = &buf[offset..];
    // 找结束位置：\0 或连续 4 个 0x00 或 0x20 填充
    let mut end = 0usize;
    let mut zero_run = 0usize;
    for (i, &b) in slice.iter().enumerate().take(256.min(slice.len())) {
        if b == 0 {
            zero_run += 1;
            if zero_run >= 2 {
                end = i - zero_run + 1;
                break;
            }
        } else {
            zero_run = 0;
        }
        // 遇到非打印字符（控制字符，除空格/制表）则截断
        if b < 0x20 && b != b' ' && b != b'\t' {
            end = i;
            break;
        }
        end = i + 1;
    }
    if end == 0 {
        return None;
    }
    let raw = &slice[..end];
    // 去除尾部空格
    let trimmed = raw
        .split(|&b| b == 0)
        .next()
        .unwrap_or(raw)
        .trim_ascii_end();
    if trimmed.is_empty() {
        return None;
    }
    // 先按 UTF-8 解，失败则按 Latin-1 lossy
    match std::str::from_utf8(trimmed) {
        Ok(s) => {
            let s = s.trim();
            if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        }
        Err(_) => Some(trimmed.iter().map(|&b| b as char).collect::<String>().trim().to_string()),
    }
}

fn split_artists(raw: &str) -> Vec<String> {
    raw.split(['/', ';', ','])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 在 buf 中查找 8 字节 ASCII 标记，返回其起始下标。
fn find_marker(buf: &[u8], marker: &[u8]) -> Option<usize> {
    if marker.is_empty() || buf.len() < marker.len() {
        return None;
    }
    buf.windows(marker.len()).position(|w| w == marker)
}

/// 读取 2 字节大端整数；越界返回 0。
fn read_u16_be(buf: &[u8], off: usize) -> u16 {
    if off + 2 > buf.len() {
        return 0;
    }
    u16::from_be_bytes([buf[off], buf[off + 1]])
}

/// 读取已导出 DSF 头部自声明的文件总字节数（offset 12..20，DSD chunk 的 file_size）。
///
/// 用于缓存自校验：v6 起抽取按真实音频包组装，载荷长度**无法预先精确预测**，
/// 故不再与 `exported_dsf_len` 的估算值比对，而是校验「文件实际大小 == 其自身 DSF 头
/// 声明的大小」，既准确又只需读 20 字节。
pub(crate) fn dsf_declared_file_size(path: &Path) -> Option<u64> {
    use std::io::Read;
    let mut f = File::open(path).ok()?;
    let mut lead = [0u8; 20];
    f.read_exact(&mut lead).ok()?;
    if &lead[0..4] != b"DSD " {
        return None;
    }
    Some(u64::from_le_bytes(lead[12..20].try_into().ok()?))
}

/// 逐字节位反转（MSB-first ↔ LSB-first）。
///
/// SACD 立体声区 DSD 位流以 MSB-first 存储，而 DSF（ffmpeg 的 `dsd_lsbf` 解码器）
/// 要求 LSB-first。导出 DSF 时必须对每字节做位反转，否则 ffmpeg 把样本位序全反，
/// 解码出的 PCM 表现为噪声（与 sacd-ripper 的 dsf.c `dsf_write_frame` 位反转一致）。
#[inline]
fn reverse_bits(mut b: u8) -> u8 {
    b = ((b & 0xF0) >> 4) | ((b & 0x0F) << 4);
    b = ((b & 0xCC) >> 2) | ((b & 0x33) << 2);
    b = ((b & 0xAA) >> 1) | ((b & 0x55) << 1);
    b
}

/// 读取 SACD 文本字符串：跳过前导控制/零字节（字符集/语言头），读取到 \0 或控制字符为止。
fn read_sb_string(buf: &[u8], start: usize) -> String {
    if start >= buf.len() {
        return String::new();
    }
    let mut i = start;
    while i < buf.len() && (buf[i] == 0 || buf[i] < 0x20) {
        i += 1;
    }
    let mut end = i;
    while end < buf.len() && buf[end] != 0 && buf[end] >= 0x20 {
        end += 1;
    }
    let raw = &buf[i..end];
    if raw.is_empty() {
        return String::new();
    }
    match std::str::from_utf8(raw) {
        Ok(s) => s.trim().to_string(),
        Err(_) => {
            // 非 UTF-8：先尝试 UTF-16BE（CJK 标题常见；ASCII 的高位字节为 0x00，故偶数字节大量为 0）
            let zero_even = raw.iter().step_by(2).filter(|&&b| b == 0).count();
            let half = (raw.len() + 1) / 2;
            if raw.len() >= 2 && half > 0 && zero_even * 2 >= half {
                let units: Vec<u16> = raw
                    .chunks(2)
                    .map(|c| {
                        let hi = c[0] as u16;
                        let lo = if c.len() > 1 { c[1] as u16 } else { 0 };
                        (hi << 8) | lo
                    })
                    .collect();
                if let Ok(s) = String::from_utf16(&units) {
                    let s = s.trim().to_string();
                    if !s.is_empty() {
                        return s;
                    }
                }
            }
            // 最后回退 Latin-1（逐字节转字符）
            raw.iter()
                .map(|&b| b as char)
                .collect::<String>()
                .trim()
                .to_string()
        }
    }
}

/// 解析 SACD 文本块（SACDTTxt / SACDText）：8 字节魔数 +（可选 8 字节保留）+ 2 字节大端偏移表 +
/// 各偏移处以 \0 结尾的字符串。不同块头长度不同：`SACDTTxt` 偏移表紧接魔数（base+8）；
/// `SACDText` 魔数后有 8 字节保留（全 0），偏移表在 base+16。这里两种都尝试，返回非空者。
fn parse_sb_text_table(buf: &[u8], marker: &[u8]) -> Vec<String> {
    let Some(base) = find_marker(buf, marker) else {
        return Vec::new();
    };
    let parse_at = |hdr: usize| -> Vec<String> {
        let mut out = Vec::new();
        for i in 0..99 {
            let off = read_u16_be(buf, base + hdr + i * 2) as usize;
            if off == 0 {
                break;
            }
            let s = read_sb_string(buf, base + off);
            if !s.is_empty() {
                out.push(s);
            }
        }
        out
    };
    // 先按紧接魔数（SACDTTxt）解析；若为空再按魔数后 8 字节保留（SACDText）解析
    let v = parse_at(8);
    if v.is_empty() {
        parse_at(16)
    } else {
        v
    }
}

/// 计算字节范围 [start, end) 内的 DSD 载荷长度（v9：Sony ScarletBooks ISO 实测结构）。
///
/// 实测确认（与同碟参考立体声音乐逐字节比对，0 误差）：立体声区音频按 **2048 字节扇区**组织，
/// 每扇区 = **32 字节块头 + 2016 字节 DSD 数据**。故载荷长度 = 跨度 − 跨度内需跳过的 32 字节块头数。
/// `start` 应为扇区数据起点（扇区边界 + 32），`end` 为下一轨扇区边界。
fn sacd_block_payload_len(start: u64, end: u64) -> u64 {
    let span = end.saturating_sub(start);
    // 严格位于 (start, end) 内的扇区边界（≡0 mod 2048）个数 = 需跳过的块头数
    let first_boundary = (start / SACD_SECTOR_SIZE + 1) * SACD_SECTOR_SIZE;
    let headers = if first_boundary < end {
        (end - first_boundary).div_ceil(SACD_SECTOR_SIZE)
    } else {
        0
    };
    span.saturating_sub(headers * SACD_SECTOR_HEADER)
}

/// SACD 2ch 立体声 DSD 抽取：把位流重排为 DSF 平面布局后写入 `w`。
///
/// 关键（v9，用真实 ISO + 同碟参考立体声音乐**逐字节比对**确认，0 误差）：
/// 1. **扇区块头**：Sony ScarletBooks ISO 立体声区音频按 **2048 字节扇区**组织，每扇区 =
///    **32 字节块头 + 2016 字节 DSD 数据**。不剥离块头会把 32 字节垃圾混进 DSD 位流 → 白噪。
/// 2. **去交错粒度**：DSD 数据为**逐字节 L,R 交错**（1 字节 L + 1 字节 R，连续跨扇区），
///    而非「每帧 588L+588R 帧平面」也非「12L+12R」。判据：以 12L+12R 导出后与参考音乐
///    逐字节比对有 97% 不一致；改为逐字节交错后 0 误差。
/// 3. **位序**：ISO 侧 DSD 为 MSB-first，DSF（`dsd_lsbf`）需 LSB-first → 逐字节位反转。
///
/// `start_lba`/`end_lba` 为该轨占用的扇区区间（audio_sector_header 位于每个 2048 字节
/// 扇区的**偏移 0**，不存在独立的 32 字节扇区头）；扇区内按
/// `audio_sector_header → 包信息头 → frame_info → 数据包` 解析，只取 `data_type==2` 的音频包。
/// 输出按 DSF 平面布局（4096 字节/声道/块）。返回 DSD 载荷总字节数（L+R）。
/// 输出一个完整的 2ch DSD 帧：帧内数据为「声道间逐字节交错」（dsf_write_frame 语义），
/// 逐字节位反转（ISO 的 MSB-first → DSF 的 LSB-first）后分别追加到 L/R 缓冲。
fn emit_frame(frame: &[u8], l_buf: &mut Vec<u8>, r_buf: &mut Vec<u8>, payload: &mut u64) {
    let mut i = 0;
    while i + 1 < frame.len() {
        l_buf.push(reverse_bits(frame[i]));
        r_buf.push(reverse_bits(frame[i + 1]));
        i += 2;
        *payload += 2;
    }
}

fn export_dsd_stream<W: std::io::Write>(
    iso: &Path,
    w: &mut W,
    start_lba: u64,
    end_lba: u64,
) -> std::io::Result<u64> {
    const PLANAR_BLK: usize = 4096; // 与 write_dsf_header 的 block_size_per_channel 一致
    const SECTORS_PER_CHUNK: usize = 512;

    let mut file = File::open(iso)?;
    let mut l_buf: Vec<u8> = Vec::with_capacity(PLANAR_BLK * 2);
    let mut r_buf: Vec<u8> = Vec::with_capacity(PLANAR_BLK * 2);
    let mut chunk = vec![0u8; SECTORS_PER_CHUNK * SACD_SECTOR_SIZE as usize];
    // 当前帧缓冲（攒满 9408 字节即为一完整 2ch 帧）
    let mut frame_buf: Vec<u8> = Vec::with_capacity(FRAME_SIZE_64 * 2);
    let mut payload: u64 = 0;
    let mut lba = start_lba;

    while lba < end_lba {
        let want_sectors = (SECTORS_PER_CHUNK as u64).min(end_lba - lba);
        let want_bytes = want_sectors as usize * SACD_SECTOR_SIZE as usize;
        file.seek(SeekFrom::Start(lba * SACD_SECTOR_SIZE))?;
        let mut filled = 0usize;
        while filled < want_bytes {
            match file.read(&mut chunk[filled..want_bytes]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => return Err(e),
            }
        }
        if filled == 0 {
            break;
        }
        let got = filled / SACD_SECTOR_SIZE as usize;

        for s in 0..got {
            let base = s * SACD_SECTOR_SIZE as usize;
            let sector_end = base + SACD_SECTOR_SIZE as usize;
            let h = chunk[base];
            let dst_encoded = (h & 1) != 0;
            let frame_info_count = ((h >> 2) & 7) as u64;
            let packet_info_count = ((h >> 5) & 7) as u64;
            let mut p = base + AUDIO_SECTOR_HEADER_SIZE as usize;

            // 包信息头（2 字节/条）
            let mut packets = Vec::<(bool, u8, usize)>::with_capacity(packet_info_count as usize);
            for _ in 0..packet_info_count {
                if p + 2 > sector_end {
                    break;
                }
                let b0 = chunk[p];
                let b1 = chunk[p + 1];
                p += AUDIO_PACKET_INFO_SIZE as usize;
                let frame_start = ((b0 >> 7) & 1) != 0;
                packets.push((
                    frame_start,
                    (b0 >> 3) & 7,
                    (((b0 & 7) as usize) << 8) | b1 as usize,
                ));
            }
            // frame_info：非 DST 条目 3 字节，DST 4 字节
            let fi_step = if dst_encoded {
                AUDIO_FRAME_INFO_SIZE
            } else {
                AUDIO_FRAME_INFO_SIZE - 1
            };
            p += (fi_step * frame_info_count) as usize;

            // 按帧组装：仅输出**完整**帧（channel_count × 4704 = 9408 字节），
            // 丢弃尾部不完整的残帧——否则末尾会多出约 2.7 秒的填充垃圾，
            // 表现为时长偏长（对照 sacd_extract 实测：不丢则多 1.94MB）。
            for (frame_start, data_type, len) in packets {
                let is_audio = data_type == DATA_TYPE_AUDIO && len > 0 && len as u64 <= MAX_PACKET_SIZE;
                if frame_start && is_audio && frame_buf.len() == FRAME_SIZE_64 * 2 {
                    // 上一帧完整 → 输出
                    emit_frame(&mut frame_buf, &mut l_buf, &mut r_buf, &mut payload);
                    frame_buf.clear();
                }
                if is_audio {
                    // p 由包长度累加，损坏 / 恶意 ISO 可让它越过扇区尾部；此时
                    // `chunk[p..end]` 是反向切片会直接 panic（播放线程被 catch_unwind
                    // 吞掉后表现为无声，转换线程则整批崩溃）。同时限制到 chunk.len()
                    // 以兼容被截断的读取。
                    let end = p.saturating_add(len).min(sector_end).min(chunk.len());
                    if end > p {
                        frame_buf.extend_from_slice(&chunk[p..end]);
                        if frame_buf.len() >= FRAME_SIZE_64 * 2 {
                            emit_frame(&mut frame_buf, &mut l_buf, &mut r_buf, &mut payload);
                            frame_buf.clear();
                        }
                    }
                    while l_buf.len() >= PLANAR_BLK && r_buf.len() >= PLANAR_BLK {
                        w.write_all(&l_buf[..PLANAR_BLK])?;
                        w.write_all(&r_buf[..PLANAR_BLK])?;
                        l_buf.drain(..PLANAR_BLK);
                        r_buf.drain(..PLANAR_BLK);
                    }
                }
                p = p.saturating_add(len);
            }
        }
        lba += got as u64;
        if (got as u64) < want_sectors {
            break;
        }
    }
    // 收尾：输出最后一个完整帧，丢弃不完整残帧
    if frame_buf.len() == FRAME_SIZE_64 * 2 {
        emit_frame(&mut frame_buf, &mut l_buf, &mut r_buf, &mut payload);
    }
    w.write_all(&l_buf)?;
    w.write_all(&r_buf)?;
    Ok(payload)
}

/// Sony ScarletBooks 变体解析（`SACDMTOC` / `SACDText` / `SACDTRL1` / `SACDTTxt`）。
///
/// 真实抓轨 SACD ISO 使用该结构：立体声区音轨起始扇区表 `SACDTRL1`（4 字节大端、
/// 单调递增、0 结束）、曲目标题 `SACDTTxt`、碟级文本 `SACDText`（[0]=专辑/[1]=艺术家）、
/// 主 TOC `SACDMTOC`（+0x40=立体声区起始扇区，+0x44=结束扇区）。2ch 立体声 DSD 为
/// 连续位流、每帧 1176 字节、帧内「前 588 字节=L、后 588 字节=R」的**帧平面**布局
/// （无每 64KB 块头），由 `export_dsd_blocks` 按帧平面去交错为 DSF 平面布局。
///
/// `buf` 为 ISO 头部区域（含全部 TOC 与文本）。无法解析返回 None。
fn parse_scarletbooks(
    buf: &[u8],
    iso_path: &Path,
    file_size: u64,
    iso_mtime: i64,
) -> Option<SacdDisc> {
    // 立体声区音轨位置表 SACDTRL1
    let trl1 = find_marker(buf, b"SACDTRL1")?;
    let mut sectors: Vec<u64> = Vec::new();
    let mut p = trl1 + 8;
    while sectors.len() < 99 {
        match read_u32_be(buf, p) {
            Some(v) if v > 0 => {
                let v = v as u64;
                if sectors.last().is_some_and(|&last| v <= last) {
                    break; // 非递增即表结束
                }
                sectors.push(v);
                p += 4;
            }
            _ => break,
        }
    }
    if sectors.len() < 2 {
        return None;
    }

    // 多声道（5.1）区曲目数：**必须存在 MULCHTOC（多声道区 TOC）才算有多声道区**。
    //
    // 旧逻辑「SACDTRL2 存在即含多声道区」会严重误判：SACDTRL2 的表值是**时间码**
    // 而非扇区号，且部分只有立体声区的碟仍带残留 SACDTRL2。实测本碟就是这种情况——
    // sacd_extract -P 报告 `Area count: 1 / Speaker config: 2 Channel`，头部只有
    // TWOCHTOC、没有 MULCHTOC，旧逻辑却凭空注册出 16 首假的 `[5.1]` 轨。
    // 这些轨会走 `use_external` 分支调用 sacd_extract，在缺 libxml2.so.2 的 Linux
    // 上全部以退出码 127 失败（表现为「连续多首无法播放」）。
    let multich_track_count = if find_marker(buf, b"MULCHTOC").is_some() {
        find_marker(buf, b"SACDTRL2")
            .map(|trl2| {
                let mut count = 0usize;
                let mut q = trl2 + 8;
                while count < 99 {
                    match read_u32_be(buf, q) {
                        Some(v) if v > 0 => {
                            count += 1;
                            q += 4;
                        }
                        _ => break,
                    }
                }
                count
            })
            .unwrap_or(0)
    } else {
        0
    };

    // 曲目标题与碟级文本
    let titles = parse_sb_text_table(buf, b"SACDTTxt");
    let disc = parse_sb_text_table(buf, b"SACDText");
    let album = disc
        .first()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| {
            iso_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown SACD")
                .to_string()
        });
    let artist = disc
        .get(1)
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| "Unknown Artist".to_string());

    // 立体声区结束扇区（主 TOC +0x44），界定末轨；无效则回退文件尾
    let last_start = *sectors.last().unwrap();
    let area_end_byte = find_marker(buf, b"SACDMTOC")
        .and_then(|m| read_u32_be(buf, m + 0x44))
        .map(|s| s as u64 * SACD_SECTOR_SIZE)
        .filter(|&b| b > last_start * SACD_SECTOR_SIZE && b <= file_size)
        .unwrap_or(file_size);

    // 逐轨计算 payload 帧数（剥离块头），供时长显示与导出一致使用
    let mut tracks = Vec::with_capacity(sectors.len());
    for (i, &start_sector) in sectors.iter().enumerate() {
        let start = start_sector * SACD_SECTOR_SIZE;
        let end = if i + 1 < sectors.len() {
            sectors[i + 1] * SACD_SECTOR_SIZE
        } else {
            area_end_byte
        };
        if end <= start || start >= file_size {
            continue;
        }
        let payload = sacd_block_payload_len(start, end);
        let frames = payload / DSD64_FRAME_BYTES;
        if frames == 0 {
            continue;
        }
        let title = titles
            .get(i)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Track {:02}", i + 1));
        tracks.push(SacdTrackMeta {
            track_number: (i + 1) as u32,
            title,
            artist: Some(artist.clone()),
            start_lba: start_sector,
            frames,
            is_dst: false,
            channels: 2, // SACDTRL1 为立体声区轨表
        });
    }
    if tracks.is_empty() {
        return None;
    }

    // DST / 非标准布局检测：Sony ScarletBooks 未压缩音频扇区以固定签名开头
    // （第二字节恒为 0x18，如 0x4418_1897 / 0x4018_1b17）。DST 压缩区（多声道区常见，
    // 部分立体声区也是）与其它非标准抓轨的扇区没有该签名——把这类数据按裸 DSD 去交错
    // 只会得到白噪。此处标记为 unsupported，播放链路据此给出明确错误而非输出噪声。
    let unsupported = !sacd_audio_has_sector_signature(iso_path, tracks[0].start_lba);

    Some(SacdDisc {
        album,
        artist,
        year: None,
        area: SacdArea::Stereo2ch,
        dsd_sample_rate: 2_822_400, // DSD64（立体声区常规）
        tracks,
        iso_path: iso_path.to_path_buf(),
        file_size,
        iso_mtime,
        block_headers: true,
        audio_end_byte: area_end_byte,
        unsupported,
        multich_track_count,
        multich_tracks: Vec::new(),
        multich_durations: Vec::new(),
        multich_audio_end_lsn: 0,
        stereo_start_frames: Vec::new(),
        multich_start_frames: Vec::new(),
        probed_durations: None,
    })
}

/// 按 Master TOC 定位、按 LSN 读取的权威 Area TOC 信息。
///
/// 字段与 sacd-ripper 的 `scarletbook_read.c` / `scarletbook.h` 一致：
/// - `TWOCHTOC` / `MULCHTOC`：+20 采样率码、+21 低 4 位 frame_format（0 = DST）、
///   +32 声道数、+69 曲目数、+72/+76 区起止 LSN；
/// - `SACDTRL1`：`track_start_lsn[255]` 后接 `track_length_lsn[255]`（大端 u32）；
/// - `SACDTRL2`：`start[255]` / `duration[255]` 各占 255×4 字节，条目为 MM:SS:FF:flags。
///   `-P` 打印的 `Duration` 正是 `duration[i]`，故纯 Rust 解析结果与 Windows 逐轨一致。
#[derive(Debug, Clone)]
struct AreaInfo {
    track_count: usize,
    channels: u16,
    frame_format: u8,
    sample_frequency: u8,
    area_end_lsn: u64,
    track_start_lsn: Vec<u64>,
    start_frames: Vec<u32>,
    durations: Vec<f64>,
    titles: Vec<String>,
    performers: Vec<Option<String>>,
}

/// 权威 ScarletBooks 解析：先读头部找 `SACDMTOC`，再按其中记录的 LSN 读取
/// 两张 Area TOC（主/备各一份）。这样两张区（含位于镜像后部的 MULCHTOC）都能
/// 覆盖，且不依赖 `sacd_extract -P`，Android 与桌面得到完全相同的分轨参数。
fn parse_scarletbooks_authoritative(
    head: &[u8],
    file: &mut File,
    iso_path: &Path,
    file_size: u64,
    iso_mtime: i64,
) -> Option<SacdDisc> {
    let mtoc = find_marker(head, b"SACDMTOC")?;
    let a1_lsn = read_u32_be(head, mtoc + 0x40)? as u64;
    let a1_backup = read_u32_be(head, mtoc + 0x44)? as u64;
    let a2_lsn = read_u32_be(head, mtoc + 0x48)? as u64;
    let a2_backup = read_u32_be(head, mtoc + 0x4c)? as u64;
    let a1_size = read_u16_be(head, mtoc + 0x54) as u16;
    let a2_size = read_u16_be(head, mtoc + 0x56) as u16;
    if a1_lsn == 0 || a1_size == 0 {
        return None;
    }

    let stereo_buf = read_area_toc(file, a1_lsn, a1_size, file_size)
        .or_else(|| read_area_toc(file, a1_backup, a1_size, file_size))?;
    let stereo = parse_area_toc(&stereo_buf)?;
    let multich = if a2_lsn > 0 && a2_size > 0 {
        read_area_toc(file, a2_lsn, a2_size, file_size)
            .or_else(|| read_area_toc(file, a2_backup, a2_size, file_size))
            .and_then(|b| parse_area_toc(&b))
    } else {
        None
    };

    let disc_text = parse_sb_text_table(head, b"SACDText");
    let album = disc_text
        .first()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| {
            iso_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown SACD")
                .to_string()
        });
    let artist = disc_text
        .get(1)
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| "Unknown Artist".to_string());

    let disc_artist = artist.clone();
    let build_tracks = |area: &AreaInfo| -> (Vec<SacdTrackMeta>, Vec<f64>, Vec<u32>) {
        let n = area
            .track_count
            .min(area.track_start_lsn.len())
            .min(area.durations.len());
        let mut metas = Vec::with_capacity(n);
        let mut durations = Vec::with_capacity(n);
        let mut starts = Vec::with_capacity(n);
        for i in 0..n {
            let start_lba = area.track_start_lsn[i];
            let end_lba = if i + 1 < n {
                area.track_start_lsn[i + 1]
            } else {
                area.area_end_lsn
            };
            let duration = area.durations[i];
            if start_lba == 0 || end_lba <= start_lba || duration <= 0.0 {
                continue;
            }
            let title = area
                .titles
                .get(i)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| format!("Track {:02}", i + 1));
            metas.push(SacdTrackMeta {
                track_number: (i + 1) as u32,
                title,
                artist: area
                    .performers
                    .get(i)
                    .cloned()
                    .flatten()
                    .or_else(|| Some(disc_artist.clone())),
                start_lba,
                frames: (duration * DSD_FRAMES_PER_SEC as f64).round() as u64,
                is_dst: area.frame_format == 0,
                channels: area.channels,
            });
            durations.push(duration);
            starts.push(area.start_frames.get(i).copied().unwrap_or(0));
        }
        (metas, durations, starts)
    };

    let (tracks, stereo_durations, stereo_starts) = build_tracks(&stereo);
    if tracks.is_empty() {
        return None;
    }
    let (multich_tracks, multich_durations, multich_starts) = multich
        .as_ref()
        .map(build_tracks)
        .unwrap_or_else(|| (Vec::new(), Vec::new(), Vec::new()));

    let stereo_is_dst = stereo.frame_format == 0;
    let unsupported = stereo_is_dst
        || !sacd_audio_has_sector_signature(iso_path, tracks[0].start_lba);
    let audio_end_byte = (stereo.area_end_lsn * SACD_SECTOR_SIZE).min(file_size);
    let multich_audio_end_lsn = multich
        .as_ref()
        .map(|a| a.area_end_lsn)
        .unwrap_or(0);

    Some(SacdDisc {
        album,
        artist,
        year: None,
        area: SacdArea::Stereo2ch,
        dsd_sample_rate: dsd_rate_from_code(stereo.sample_frequency),
        tracks,
        iso_path: iso_path.to_path_buf(),
        file_size,
        iso_mtime,
        block_headers: true,
        audio_end_byte,
        unsupported,
        multich_track_count: multich_tracks.len(),
        multich_tracks,
        multich_durations,
        multich_audio_end_lsn,
        stereo_start_frames: stereo_starts,
        multich_start_frames: multich_starts,
        probed_durations: Some(stereo_durations),
    })
}

fn dsd_rate_from_code(code: u8) -> u32 {
    match code {
        0x08 => 5_644_800,
        0x10 => 11_289_600,
        _ => 2_822_400,
    }
}

fn read_area_toc(
    file: &mut File,
    lsn: u64,
    sectors: u16,
    file_size: u64,
) -> Option<Vec<u8>> {
    if lsn == 0 || sectors == 0 {
        return None;
    }
    let len = sectors as usize * SACD_SECTOR_SIZE as usize;
    let off = lsn.checked_mul(SACD_SECTOR_SIZE)?;
    if off.saturating_add(len as u64) > file_size {
        return None;
    }
    file.seek(SeekFrom::Start(off)).ok()?;
    let mut buf = vec![0u8; len];
    let mut filled = 0usize;
    while filled < len {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => break,
        }
    }
    if filled == 0 {
        return None;
    }
    buf.truncate(filled);
    Some(buf)
}

fn parse_area_toc(buf: &[u8]) -> Option<AreaInfo> {
    let base = find_marker(buf, b"TWOCHTOC")
        .or_else(|| find_marker(buf, b"MULCHTOC"))?;
    if base + 80 > buf.len() {
        return None;
    }
    let track_count = (buf[base + 69] as usize).min(99);
    if track_count == 0 {
        return None;
    }
    let channels = buf[base + 32] as u16;
    let frame_format = buf[base + 21] & 0x0f;
    let sample_frequency = buf[base + 20];
    let area_end_lsn = read_u32_be(buf, base + 76)? as u64;
    let trl1 = find_marker(buf, b"SACDTRL1")?;
    let trl2 = find_marker(buf, b"SACDTRL2")?;

    let mut track_start_lsn = Vec::with_capacity(track_count);
    for i in 0..track_count {
        let v = read_u32_be(buf, trl1 + 8 + i * 4)? as u64;
        if v == 0 {
            return None;
        }
        track_start_lsn.push(v);
    }
    let start_off = trl2 + 8;
    let duration_off = trl2 + 8 + SACD_TOC_ARRAY_LEN * 4;
    let mut start_frames = Vec::with_capacity(track_count);
    let mut durations = Vec::with_capacity(track_count);
    for i in 0..track_count {
        let (_, sf) = parse_msf_bytes(buf, start_off + i * 4)?;
        let (d, _) = parse_msf_bytes(buf, duration_off + i * 4)?;
        start_frames.push(sf);
        durations.push(d);
    }
    let (titles, performers) = find_marker(buf, b"SACDTTxt")
        .map(|txt| parse_area_track_texts(buf, txt, track_count))
        .unwrap_or_else(|| (Vec::new(), Vec::new()));
    Some(AreaInfo {
        track_count,
        channels,
        frame_format,
        sample_frequency,
        area_end_lsn,
        track_start_lsn,
        start_frames,
        durations,
        titles,
        performers,
    })
}

/// MM:SS:FF（第 4 字节为 track flags）→ (秒, 75fps 帧号)。
fn parse_msf_bytes(buf: &[u8], off: usize) -> Option<(f64, u32)> {
    if off + 4 > buf.len() {
        return None;
    }
    let frames = (buf[off] as u32 * 60 + buf[off + 1] as u32) * SACD_TOC_FPS
        + buf[off + 2] as u32;
    Some((frames as f64 / SACD_TOC_FPS as f64, frames))
}

fn parse_frame_tc(b: &[u8]) -> u32 {
    (b[0] as u32 * 60 + b[1] as u32) * SACD_TOC_FPS + b[2] as u32
}

/// 解析 `SACDTTxt`：偏移表在 +8，每轨一个块；块内 `track_amount` 后是
/// (track_type, 0x20, NUL 结尾字符串) 序列。0x01 = 标题，0x02 = 演奏者。
fn parse_area_track_texts(
    buf: &[u8],
    txt: usize,
    count: usize,
) -> (Vec<String>, Vec<Option<String>>) {
    let mut titles = vec![String::new(); count];
    let mut performers = vec![None; count];
    for i in 0..count {
        let rel = read_u16_be(buf, txt + 8 + i * 2) as usize;
        if rel == 0 {
            continue;
        }
        let p = txt + rel;
        if p + 4 > buf.len() {
            continue;
        }
        let amount = (buf[p] as usize).min(16);
        let mut q = p + 4;
        for _ in 0..amount {
            if q + 2 > buf.len() {
                break;
            }
            let kind = buf[q];
            q += 2;
            if q >= buf.len() {
                break;
            }
            let s = read_sb_string(buf, q);
            while q < buf.len() && buf[q] != 0 {
                q += 1;
            }
            while q < buf.len() && buf[q] == 0 {
                q += 1;
            }
            match kind {
                0x01 if !s.is_empty() => titles[i] = s,
                0x02 if !s.is_empty() => performers[i] = Some(s),
                _ => {}
            }
        }
    }
    (titles, performers)
}

/// 按 sacd-ripper `scarletbook_process_frames` 的扇区/数据包规则组装 DST 帧，
/// 并用区 TOC 的起止时间码裁剪出单轨。DST 帧直接封装进 DFF 交给 FFmpeg 的
/// `dst` 解码器，避免把压缩比特流当裸 DSD 去交错成白噪。
fn collect_dst_frames(
    iso_path: &Path,
    start_lba: u64,
    end_lba: u64,
    start_frames: u32,
    duration_frames: u32,
) -> std::io::Result<Vec<Vec<u8>>> {
    let mut file = File::open(iso_path)?;
    let mut out = Vec::new();
    let mut frame: Vec<u8> = Vec::new();
    let mut frame_tc = 0u32;
    let mut frame_sector_count = 0i32;
    let mut frame_dst = false;
    let mut frame_started = false;
    let end_frame = start_frames.saturating_add(duration_frames);
    const SECTORS_PER_CHUNK: u64 = 64;
    let mut chunk = vec![0u8; SECTORS_PER_CHUNK as usize * SACD_SECTOR_SIZE as usize];
    let mut lba = start_lba;

    while lba < end_lba {
        let want = SECTORS_PER_CHUNK.min(end_lba - lba) as usize;
        let want_bytes = want * SACD_SECTOR_SIZE as usize;
        file.seek(SeekFrom::Start(lba * SACD_SECTOR_SIZE))?;
        let mut filled = 0usize;
        while filled < want_bytes {
            let n = file.read(&mut chunk[filled..want_bytes])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        let got = filled / SACD_SECTOR_SIZE as usize;
        if got == 0 {
            break;
        }
        for s in 0..got {
            let base = s * SACD_SECTOR_SIZE as usize;
            let sec_end = base + SACD_SECTOR_SIZE as usize;
            let h = chunk[base];
            let dst_encoded = (h & 1) != 0;
            let fi_count = ((h >> 2) & 7) as usize;
            let pi_count = ((h >> 5) & 7) as usize;
            let mut p = base + 1;
            let mut packets = Vec::with_capacity(pi_count);
            for _ in 0..pi_count {
                if p + 2 > sec_end {
                    break;
                }
                let b0 = chunk[p];
                let b1 = chunk[p + 1];
                p += 2;
                packets.push((
                    ((b0 >> 7) & 1) != 0,
                    (b0 >> 3) & 7,
                    (((b0 & 7) as usize) << 8) | b1 as usize,
                ));
            }
            let fi_step = if dst_encoded { 4 } else { 3 };
            let fi_base = p;
            p += fi_step * fi_count;
            let mut fi_idx = 0usize;
            for (frame_start, data_type, len) in packets {
                let audio = data_type == DATA_TYPE_AUDIO
                    && len > 0
                    && len as u64 <= MAX_PACKET_SIZE;
                if audio && frame_start {
                    if frame_started
                        && !frame.is_empty()
                        && frame_dst
                        && frame_sector_count == 0
                    {
                        emit_dst_frame(&mut out, &frame, frame_tc, start_frames, end_frame);
                    }
                    frame.clear();
                    frame_dst = dst_encoded;
                    if fi_idx < fi_count {
                        let fi = fi_base + fi_idx * fi_step;
                        if fi + fi_step <= sec_end {
                            let flags = chunk[fi + fi_step - 1];
                            frame_sector_count = ((flags >> 2) & 0x1f) as i32;
                            frame_tc = parse_frame_tc(&chunk[fi..fi + 3]);
                        } else {
                            frame_sector_count = 0;
                            frame_tc = 0;
                        }
                        fi_idx += 1;
                    } else {
                        frame_sector_count = 0;
                        frame_tc = 0;
                    }
                    frame_started = true;
                }
                if audio && frame_started {
                    let end = (p + len).min(sec_end);
                    if end > p && frame.len() + (end - p) <= MAX_DST_FRAME_SIZE {
                        frame.extend_from_slice(&chunk[p..end]);
                        if dst_encoded {
                            frame_sector_count -= 1;
                        }
                    }
                }
                p = p.saturating_add(len).min(sec_end + 1);
            }
        }
        lba += got as u64;
        if (got as u64) < want as u64 {
            break;
        }
    }
    if frame_started && !frame.is_empty() && frame_dst && frame_sector_count == 0 {
        emit_dst_frame(&mut out, &frame, frame_tc, start_frames, end_frame);
    }
    Ok(out)
}

fn emit_dst_frame(
    out: &mut Vec<Vec<u8>>,
    frame: &[u8],
    tc: u32,
    start: u32,
    end: u32,
) {
    if !frame.is_empty() && tc >= start && tc < end {
        out.push(frame.to_vec());
    }
}

/// 写标准 DSDIFF(DFF) 文件：FRM8/DSD → FVER → PROP(SND/FS/CHNL/CMPR/LSCO)
/// → DST(FRTE + 若干 DSTF)。chunk 长度为 8 字节大端（DSDIFF 与 IFF 不同）。
fn write_dff(path: &Path, channels: u16, frames: &[Vec<u8>]) -> std::io::Result<()> {
    use std::io::Write;

    let mut dst_body = Vec::new();
    let mut frte = Vec::new();
    frte.extend_from_slice(&(frames.len() as u32).to_be_bytes());
    frte.extend_from_slice(&(SACD_TOC_FPS as u16).to_be_bytes());
    dff_chunk(&mut dst_body, b"FRTE", &frte);
    for f in frames {
        dst_body.extend_from_slice(b"DSTF");
        dst_body.extend_from_slice(&(f.len() as u64).to_be_bytes());
        dst_body.extend_from_slice(f);
        if f.len() % 2 == 1 {
            dst_body.push(0);
        }
    }

    let mut prop = Vec::new();
    prop.extend_from_slice(b"SND ");
    dff_chunk(&mut prop, b"FS  ", &DFF_SAMPLE_RATE.to_be_bytes());
    let mut chnl = Vec::new();
    chnl.extend_from_slice(&channels.to_be_bytes());
    for id in dff_channel_ids(channels) {
        chnl.extend_from_slice(&id);
    }
    dff_chunk(&mut prop, b"CHNL", &chnl);
    let mut cmpr = Vec::new();
    cmpr.extend_from_slice(b"DST ");
    cmpr.push(11);
    cmpr.extend_from_slice(b"DST Encoded");
    dff_chunk(&mut prop, b"CMPR", &cmpr);
    dff_chunk(
        &mut prop,
        b"LSCO",
        &(if channels >= 6 { 4u16 } else { 0u16 }).to_be_bytes(),
    );

    let mut form = Vec::new();
    form.extend_from_slice(b"DSD ");
    dff_chunk(&mut form, b"FVER", &0x01050000u32.to_be_bytes());
    dff_chunk(&mut form, b"PROP", &prop);
    dff_chunk(&mut form, b"DST ", &dst_body);

    let mut out = Vec::with_capacity(DFF_CHUNK_HEADER + form.len());
    out.extend_from_slice(b"FRM8");
    out.extend_from_slice(&(form.len() as u64).to_be_bytes());
    out.extend_from_slice(&form);
    let mut file = File::create(path)?;
    file.write_all(&out)?;
    Ok(())
}

/// DFF 局部 chunk：4 字节 id + 8 字节大端长度 + 数据（奇数长度补 0，长度取偶数）。
fn dff_chunk(buf: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
    buf.extend_from_slice(id);
    let size = (data.len() + (data.len() & 1)) as u64;
    buf.extend_from_slice(&size.to_be_bytes());
    buf.extend_from_slice(data);
    if data.len() & 1 == 1 {
        buf.push(0);
    }
}

fn dff_channel_ids(channels: u16) -> Vec<[u8; 4]> {
    match channels {
        2 => vec![*b"SLFT", *b"SRGT"],
        5 => vec![*b"MLFT", *b"MRGT", *b"C   ", *b"LS  ", *b"RS  "],
        6 => vec![*b"MLFT", *b"MRGT", *b"C   ", *b"LFE ", *b"LS  ", *b"RS  "],
        n => (0..n)
            .map(|i| {
                [
                    b'C',
                    b'0' + (i / 100) as u8,
                    b'0' + ((i / 10) % 10) as u8,
                    b'0' + (i % 10) as u8,
                ]
            })
            .collect(),
    }
}

/// 检测音频区是否为标准 Sony ScarletBooks 布局（未压缩裸 DSD）。
///
/// 采样该轨起始扇区及其后若干扇区，任一扇区命中签名（`buf[1] == 0x18` 且
/// `buf[0]` 为 0x40/0x44 类帧头）即视为标准布局；全部不命中则判定为 DST 压缩
/// 或非标准抓轨（无法按裸 DSD 导出）。
///
/// 实测判据（真实 ISO）：
///  - 未压缩 DSD（Sandy Lam SACD）：扇区头 `44 18 18 97 e0 00 02 …` / `40 18 1b 17 …`，命中；
///  - DST 压缩（Fourplay Energy 2ch/5.1 区）：`fd 90 0b 90 …` / `21 17 fd 22 …`，不命中。
fn sacd_audio_has_sector_signature(iso_path: &Path, first_lba: u64) -> bool {
    let Ok(mut file) = File::open(iso_path) else {
        return true; // 读不到时不阻断，沿用旧行为
    };
    // 检查起始扇区 + 其后 3 个轨内扇区（曲目间隙/边界处可能是数据而非头）
    for step in 0..4u64 {
        let sector = first_lba + step * 64;
        if sector * SACD_SECTOR_SIZE >= file.metadata().map(|m| m.len()).unwrap_or(0) {
            break;
        }
        if file.seek(SeekFrom::Start(sector * SACD_SECTOR_SIZE)).is_err() {
            continue;
        }
        let mut head = [0u8; 8];
        if file.read_exact(&mut head).is_err() {
            continue;
        }
        if head[1] == 0x18 && (0x40..=0x7f).contains(&head[0]) {
            return true;
        }
    }
    false
}

/// 生成 SACD 轨 ID。`multich` 区分立体声区与多声道区（同曲目号在两区各有一轨）。
fn sacd_track_id(iso: &Path, num: u32, multich: bool) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sacd|");
    if multich {
        hasher.update(b"mch|");
    }
    hasher.update(iso.to_string_lossy().as_bytes());
    hasher.update(b"|");
    hasher.update(num.to_string().as_bytes());
    let r = hasher.finalize();
    r.iter().take(8).map(|b| format!("{:02x}", b)).collect()
}

/// 定位随包分发的 sacd_extract（DST/多声道区外部解码器）。
///
/// 查找顺序与 ffmpeg 一致（开发期源码树 `bin/`、安装包资源 `bin/`、系统 PATH）：
/// 1. 沿可执行文件祖先目录的 `bin/`（安装版：安装目录/bin/sacd_extract.exe）；
/// 2. 系统 PATH。
fn resolve_sacd_extract() -> Option<PathBuf> {
    crate::player::engine::resolve_bin_tool("sacd_extract")
}

/// 为 `sacd_extract` 子进程注入可用的 libxml2。
///
/// 随包分发的 `sacd_extract` 链接的是旧 soname `libxml2.so.2`，而较新的发行版
/// （如 Ubuntu 26.10）只提供 `libxml2.so.16`——直接运行会以退出码 127 报
/// `libxml2.so.2: cannot open shared object file`，导致整张 DST 压缩的 SACD
/// （如 Fourplay《Energy》的 2ch / 6ch 双区，共 20 首）完全无法播放。
///
/// 这里不写死任何版本或路径：运行时在系统库目录里查找任意可用的 `libxml2.so.*`，
/// 若缺少 `.so.2` 就在临时目录建一个指向现成版本的兼容 symlink，并通过
/// `LD_LIBRARY_PATH` 注入。原生已有 `.so.2`、或系统上根本没有 libxml2 时不干预，
/// 由子进程自行报错（避免掩盖真实原因）。
#[cfg(target_os = "linux")]
fn apply_sacd_extract_env(cmd: &mut std::process::Command) {
    if let Some(dir) = libxml2_compat_dir() {
        let existing = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        let value = if existing.is_empty() {
            dir.to_string_lossy().into_owned()
        } else {
            format!("{}:{}", dir.to_string_lossy(), existing)
        };
        cmd.env("LD_LIBRARY_PATH", value);
    }
}

#[cfg(not(target_os = "linux"))]
fn apply_sacd_extract_env(_cmd: &mut std::process::Command) {}

/// 返回需要前置到 `LD_LIBRARY_PATH` 的兼容目录；无需兼容层时返回 None。
#[cfg(target_os = "linux")]
fn libxml2_compat_dir() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var("LD_LIBRARY_PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    dirs.extend([
        PathBuf::from("/usr/lib/x86_64-linux-gnu"),
        PathBuf::from("/usr/lib/aarch64-linux-gnu"),
        PathBuf::from("/usr/lib64"),
        PathBuf::from("/usr/lib"),
        PathBuf::from("/lib/x86_64-linux-gnu"),
        PathBuf::from("/lib64"),
        PathBuf::from("/usr/local/lib"),
        PathBuf::from("/lib"),
    ]);

    // 原生就有 .so.2 → 无需兼容层
    if dirs.iter().any(|d| d.join("libxml2.so.2").exists()) {
        return None;
    }

    // 否则挑一个版本号最高的现成实现（libxml2 各 soname 间核心 XML API 兼容）
    let mut best: Option<(u32, PathBuf)> = None;
    for d in &dirs {
        if let Ok(entries) = std::fs::read_dir(d) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if let Some(rest) = name.strip_prefix("libxml2.so.") {
                    if let Ok(ver) = rest.parse::<u32>() {
                        if best.as_ref().map(|(v, _)| ver > *v).unwrap_or(true) {
                            best = Some((ver, e.path()));
                        }
                    }
                }
            }
        }
    }
    let (_ver, target) = best?;

    let dir = std::env::temp_dir().join("tplayer-sacd-libs");
    std::fs::create_dir_all(&dir).ok()?;
    let link = dir.join("libxml2.so.2");
    if link.symlink_metadata().is_ok() {
        let _ = std::fs::remove_file(&link);
    }
    std::os::unix::fs::symlink(&target, &link).ok()?;
    Some(dir)
}

/// 调 `sacd_extract -P` 取每轨真实时长。
///
/// `-P` 只解析 ISO 的区 TOC（不读音频数据），单碟耗时约几十毫秒，仅扫描期调用。
fn probe_durations_via_external(iso: &Path) -> Option<Vec<f64>> {
    // MSIX/Store 版跳过外部时长复核，直接回退到 ISO TOC 时长（纯 Rust 解析）。
    if crate::deps::external_tools_forbidden() {
        return None;
    }
    let exe = resolve_sacd_extract()?;
    let mut cmd = crate::util::hidden_command(&exe);
    apply_sacd_extract_env(&mut cmd);
    cmd.arg("-P")
        .arg("-i")
        .arg(iso)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_probe_output(&String::from_utf8_lossy(&out.stdout))
}

/// 解析 `-P` 输出：按 `Area Information [N]` 分段收集 `Duration: MM:SS:FF`。
///
/// 优先取 `Speaker config: 2 Channel` 的区（曲目顺序与 SACDTRL1 一致，
/// 多声道区与之逐轨对应）；无 2ch 区时取第一个非空区。
fn parse_probe_output(text: &str) -> Option<Vec<f64>> {
    let mut areas: Vec<(bool, Vec<f64>)> = Vec::new();
    let mut cur: Option<(bool, Vec<f64>)> = None;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with("Area Information [") {
            if let Some(c) = cur.take() {
                areas.push(c);
            }
            cur = Some((false, Vec::new()));
        } else if l.starts_with("Speaker config:") {
            if let Some(c) = cur.as_mut() {
                c.0 = l.contains("2 Channel");
            }
        } else if let Some(rest) = l.strip_prefix("Duration:") {
            if let Some(c) = cur.as_mut() {
                if let Some(secs) = parse_msf(rest.trim()) {
                    c.1.push(secs);
                }
            }
        }
    }
    if let Some(c) = cur.take() {
        areas.push(c);
    }
    areas
        .iter()
        .find(|(is_2ch, v)| *is_2ch && !v.is_empty())
        .or_else(|| areas.iter().find(|(_, v)| !v.is_empty()))
        .map(|(_, v)| v.clone())
}

/// `05:52:06 [mins:secs:frames]` → 秒（SACD 帧率 75 fps）
fn parse_msf(s: &str) -> Option<f64> {
    let token = s.split_whitespace().next()?;
    let mut it = token.split(':');
    let mins: f64 = it.next()?.parse().ok()?;
    let secs: f64 = it.next()?.parse().ok()?;
    let frames: f64 = it.next().unwrap_or("0").parse().unwrap_or(0.0);
    Some(mins * 60.0 + secs + frames / 75.0)
}

/// 在目录树中查找第一个 .dsf 文件（sacd_extract 输出 <专辑>/<Stereo|6ch>/NN - Title.dsf）。
fn find_first_dsf(dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("dsf"))
            {
                return Some(path);
            }
        }
    }
    None
}

/// 获取 SACD ISO 临时 DSF 缓存目录（每张 ISO 一个目录，按 mtime 校验缓存有效性）。
/// 缓存位于 `crate::paths::cache_dir()` 下的 tplayer-sacd-<版本>/ 子目录
///（版本号见 SACD_CACHE_VERSION）；Android 上该根目录是应用私有 cacheDir，
/// 绝不能用 std::env::temp_dir()（/data/local/tmp 对应用不可写，会导致分轨无法导出）。
pub fn sacd_cache_dir(iso_path: &Path) -> Option<PathBuf> {
    let mut h = Sha256::new();
    h.update(iso_path.to_string_lossy().as_bytes());
    let digest: String = h
        .finalize()
        .iter()
        .take(8)
        .map(|b| format!("{:02x}", b))
        .collect();
    let tmp = crate::paths::cache_dir()
        .join(format!("tplayer-sacd-{SACD_CACHE_VERSION}"))
        .join(digest);
    std::fs::create_dir_all(&tmp).ok()?;
    Some(tmp)
}

/// 获取某一轨的 DSF 缓存路径；不存在时返回 None，调用方应调用 export 生成。
pub fn cached_dsf_path(iso_path: &Path, track_index: usize) -> Option<PathBuf> {
    let dir = sacd_cache_dir(iso_path)?;
    Some(dir.join(format!("track_{:03}.dsf", track_index)))
}

/// DST 压缩轨导出为 DFF 时的缓存路径（与 DSF 分开，避免互相误判缓存有效）。
pub fn cached_dff_path(iso_path: &Path, track_index: usize) -> Option<PathBuf> {
    let dir = sacd_cache_dir(iso_path)?;
    Some(dir.join(format!("track_{:03}.dff", track_index)))
}

/// SACD 缓存版本戳：导出逻辑版本变化时整体清空缓存目录（丢弃可能含早期错误解包
/// 数据的历史文件），保证后续解包仅产生/读取当前正确参数导出的 DSF。
const SACD_CACHE_STAMP: &str = ".export-stamp";

/// 进程内已校验过版本戳的缓存目录。版本戳内容是编译期常量（SACD_CACHE_VERSION），
/// 运行期不会变化，同一目录无需每轨重复 read_to_string + stat；一张 ISO 多轨时收益明显。
/// key 为具体目录（每张 ISO 独立），避免误跳过其他 ISO 的校验。
static FRESH_CACHE_DIRS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

/// 确保 SACD 缓存目录为「当前导出逻辑版本」：若版本戳不符（首次或逻辑变更），
/// 整体删除旧目录并重建，从而清除历史解包文件，避免读取到旧的错误 DSD 数据。
/// 应在每次解包（导出某轨）前调用；进程内同一目录只做一次磁盘校验。
pub fn ensure_sacd_cache_fresh(dir: &Path) {
    let checked = FRESH_CACHE_DIRS.get_or_init(|| Mutex::new(HashSet::new()));
    {
        let mut set = checked.lock().unwrap_or_else(|e| e.into_inner());
        if set.contains(dir) {
            return;
        }
        set.insert(dir.to_path_buf());
    }

    let stamp = dir.join(SACD_CACHE_STAMP);
    let fresh = std::fs::read_to_string(&stamp)
        .map(|s| s.trim() == SACD_CACHE_VERSION)
        .unwrap_or(false);
    if !fresh {
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(&stamp, SACD_CACHE_VERSION);
    }
}

/// 扫描期预导出：把 ISO 内指定「两区合并索引」的虚拟轨导出为缓存 DSF（仅导出，不含解码）。
///
/// 与 `engine.rs::spawn_sacd_decoder` 的导出逻辑保持一致（含 `use_external` 判定与缓存校验）；
/// 导出后**不做**白噪校验——播放链路的 `guard_sacd_dsf` 会兜底校验，并在异常时改由外部
/// 解码重导，因此此处导出的 DSF 即使偶发异常也不会被当作白噪轰到声卡。
///
/// 返回缓存 DSF 路径；导出失败（如 sacd_extract 缺失 / 解码失败）返回 `Err`（调用方应容忍
/// 单轨失败，不影响其余轨与整体拆轨）。
pub(crate) fn pre_export_sacd_dsf(
    iso_path: &Path,
    disc: &SacdDisc,
    idx: usize,
) -> Result<PathBuf, String> {
    let stereo_len = disc.tracks.len();
    if idx >= stereo_len && idx - stereo_len >= disc.multich_track_count {
        return Err(format!(
            "SACD 曲目索引越界：{}/{}",
            idx,
            stereo_len + disc.multich_track_count
        ));
    }
    let is_dst_meta = if idx < stereo_len {
        disc.tracks[idx].is_dst
    } else {
        disc.multich_tracks
            .get(idx - stereo_len)
            .is_some_and(|t| t.is_dst)
    };
    // 全平台统一：SACD ISO 解包由本仓库纯 Rust SACD 解码库完成，
    // 不依赖外部 sacd_extract.exe（MSIX/Store 包内不含任何第三方解码二进制）。
    // DST 压缩区导出标准 DFF，由自编译 libavcodec 的 dst 解码器在进程内解码；
    // 未压缩区（含多声道）导出 DSF（export_track_to_dsf 支持两区合并索引）。
    // 桌面与 Android 共用同一套 TOC 参数、缓存目录与命名，避免平台间不一致。
    if is_dst_meta {
        let dff_path = cached_dff_path(iso_path, idx)
            .ok_or_else(|| "无法创建 SACD 临时缓存目录".to_string())?;
        if let Some(dir) = dff_path.parent() {
            ensure_sacd_cache_fresh(dir);
        }
        let valid = dff_path.metadata().map(|m| m.len() > 64).unwrap_or(false);
        if !valid {
            let _ = std::fs::remove_file(&dff_path);
            disc.export_track_to_dff(idx, &dff_path)
                .map_err(|e| format!("导出 SACD 分轨为 DFF 失败: {e}"))?;
        }
        return Ok(dff_path);
    }
    let dsf_path = cached_dsf_path(iso_path, idx)
        .ok_or_else(|| "无法创建 SACD 临时缓存目录".to_string())?;
    if let Some(dir) = dsf_path.parent() {
        ensure_sacd_cache_fresh(dir);
    }
    let cache_valid = dsf_path
        .metadata()
        .map(|m| m.len() > DSF_HEADER_BYTES)
        .unwrap_or(false);
    if !cache_valid {
        let _ = std::fs::remove_file(&dsf_path);
        disc.export_track_to_dsf(idx, &dsf_path)
            .map_err(|e| format!("导出 SACD 分轨为 DSF 失败: {e}"))?;
    }
    Ok(dsf_path)
}

#[cfg(test)]
mod sacd_export_tests {
    use super::*;
    use std::io::Write;
    use std::process::Command;

    /// `-P` 输出解析：优先 2 Channel 区，MSF 帧按 75fps 换算
    #[test]
    fn probe_output_prefers_stereo_area_and_parses_msf() {
        let text = "\r\nAlbum Information:\r\n\tTitle: Energy\r\n\r\nArea count: 2\r\n\
            \tArea Information [0]:\r\n\r\n\tTrack Count: 2\r\n\
            \tTotal play time: 09:59:81 [mins:secs:frames]\r\n\
            \tSpeaker config: 2 Channel\r\n\tTrack list [0]:\r\n\
            \t\tTitle[0]: Fortune Teller\r\n\t\tDuration: 05:52:06 [mins:secs:frames]\r\n\r\n\
            \t\tTitle[1]: Argentina\r\n\t\tDuration: 04:07:75 [mins:secs:frames]\r\n\r\n\
            \tArea Information [1]:\r\n\r\n\tTrack Count: 2\r\n\
            \tSpeaker config: 6 Channel\r\n\tTrack list [1]:\r\n\
            \t\tTitle[0]: Fortune Teller\r\n\t\tDuration: 05:52:00 [mins:secs:frames]\r\n";
        let d = parse_probe_output(text).expect("应解析出 2ch 区时长");
        assert_eq!(d.len(), 2);
        assert!((d[0] - (5.0 * 60.0 + 52.0 + 6.0 / 75.0)).abs() < 1e-6);
        // 75 帧 = 1 秒 → 4:08
        assert!((d[1] - (4.0 * 60.0 + 8.0)).abs() < 1e-6);
    }

    /// 真实 ISO 端到端：DST 压缩区时长必须由区 TOC 的 MM:SS:FF 时长码给出，
    /// 与 Windows `sacd_extract -P` 同源；不再按压缩后的数据量推算。
    /// 设置 `SACD_TEST_ISO` 环境变量后运行；无外部工具（Android/CI）同样可跑。
    #[test]
    fn probe_real_iso_durations_when_available() {
        let Ok(iso) = std::env::var("SACD_TEST_ISO") else {
            return;
        };
        let Some(mut disc) = SacdDisc::open(Path::new(&iso)) else {
            return;
        };
        disc.probe_durations();
        let tracks = disc.to_tracks();
        let durations: Vec<f64> = tracks.iter().map(|t| t.duration).collect();
        eprintln!("tracks={} durations={:?}", tracks.len(), durations);
        assert!(
            tracks.iter().all(|t| t.duration > 60.0),
            "每轨时长应大于 1 分钟（DST 区若按数据量推算会缩到约 40%）：{durations:?}"
        );
        // 总时长应与 -P 的 "Total play time" 量级一致（Energy ≈ 50 分钟）
        let total: f64 = durations.iter().take(disc.tracks.len()).sum();
        assert!(total > 1800.0, "立体声区总时长应在 30 分钟以上：{total}");

        // 权威时长码与按 TOC 帧数推算值必须一致；压缩标志直接来自 frame_format。
        let derived = disc.tracks[0].frames as f64 / (DSD_FRAMES_PER_SEC as f64);
        eprintln!(
            "track0: derived={derived:.2}s probed={:.2}s format={} compressed={}",
            tracks[0].duration,
            tracks[0].format,
            disc.track_is_compressed(0)
        );
        assert!(
            (tracks[0].duration - derived).abs() < 1e-6,
            "时长与区 TOC 帧数推算值应一致（不再用压缩数据量推算）"
        );
        assert!(disc.track_is_compressed(0), "DST 区应识别为压缩");
        assert_eq!(tracks[0].format, "iso-dst", "DST 区应标记为 iso-dst");
    }

    /// 只有 6 Channel 区的碟：回退为第一个非空区
    #[test]
    fn probe_output_falls_back_to_first_area() {
        let text = "Area Information [0]:\n\tSpeaker config: 6 Channel\n\
            \t\tDuration: 03:00:00 [mins:secs:frames]\n";
        let d = parse_probe_output(text).expect("应解析出多声道区时长");
        assert_eq!(d, vec![180.0]);
    }

    /// ffmpeg 是否可用（缺少则回归测试跳过解码校验，仅做结构校验）。
    fn ffmpeg_ok() -> bool {
        Command::new("ffmpeg")
            .args(["-hide_banner", "-version"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    /// 用 ffmpeg 把 DSF 解码为指定频段的 f32le 原始 PCM（取前 5 秒）。
    fn decode_band(dsf: &Path, af: &str) -> Option<Vec<f32>> {
        let raw = std::env::temp_dir().join("tplayer_sacd_band.raw");
        let status = Command::new("ffmpeg")
            .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
            .arg(dsf)
            .args(["-t", "5", "-af", &format!("aresample=44100,{af}"), "-f", "f32le"])
            .arg(&raw)
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        let bytes = std::fs::read(&raw).ok()?;
        let n = bytes.len() / 4;
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            v.push(f32::from_le_bytes([
                bytes[4 * i],
                bytes[4 * i + 1],
                bytes[4 * i + 2],
                bytes[4 * i + 3],
            ]));
        }
        Some(v)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// 针对真实 ScarletBooks 样本的抽取回归（需设置环境变量 SACD_TEST_ISO 指向样本 .iso）。
    /// 端到端校验：导出第 1 轨为 DSF 后，用 ffmpeg 解码并比较低/高频能量比——
    /// 正确立体声（音乐）低/高频比 > 0.4；噪声（位序错 / 声道错乱 / 块头未正确剥离）比 ≈ 0.1。
    /// ISO 或 ffmpeg 缺失时优雅跳过（不报错），便于 CI 与离线环境。
    #[test]
    fn scarletbooks_export_regression() {
        let iso = match std::env::var("SACD_TEST_ISO") {
            Ok(p) if Path::new(&p).exists() => p,
            _ => {
                eprintln!("SACD_TEST_ISO 未设置或文件不存在 -> 跳过");
                return;
            }
        };
        if !ffmpeg_ok() {
            eprintln!("ffmpeg 不可用 -> 跳过解码校验");
            return;
        }

        let disc = match SacdDisc::open(Path::new(&iso)) {
            Some(d) => d,
            None => {
                eprintln!("SACD ISO 解析失败 -> 跳过");
                return;
            }
        };
        // 本用例只针对未压缩裸 DSD 区（Sandy Lam 16 轨样本）；DST 压缩碟由
        // energy_* 用例走 DFF 校验，不能拿压缩比特流做裸 DSD 去交错。
        if disc.unsupported || disc.tracks.first().is_some_and(|t| t.is_dst) {
            eprintln!("SACD_TEST_ISO 指向 DST 压缩碟 -> 跳过裸 DSD 导出回归");
            return;
        }
        assert!(disc.block_headers, "应识别为 ScarletBooks 立体声区（需去交错）");
        assert_eq!(disc.tracks.len(), 16, "应解析出 16 条音轨");

        let out = std::env::temp_dir().join("tplayer_sacd_regress.dsf");
        disc.export_track_to_dsf(0, &out).expect("导出第 1 轨");
        // v11：载荷长度按真实音频包确定并回填 DSF 头，故改为自校验
        // （文件实际大小 == 其自身 DSF 头声明的 file_size），而非与估算值比对。
        let len = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
        let declared = dsf_declared_file_size(&out).expect("DSF 头可读");
        assert_eq!(len, declared, "导出文件大小与其 DSF 头声明不一致");
        assert!(
            len > DSF_HEADER_BYTES,
            "导出载荷为空（len={len}）：扇区/数据包解析有误"
        );

        let low = decode_band(&out, "lowpass=f=10000").expect("解码低频段");
        let high = decode_band(&out, "highpass=f=10000").expect("解码高频段");
        let ratio = rms(&low) / rms(&high).max(1e-9);
        println!("导出 DSF 低/高频能量比 = {ratio:.3}（音乐应 > 0.4，噪声 ≈ 0.1）");
        let _ = std::fs::remove_file(&out);
        assert!(
            ratio > 0.4,
            "导出 DSF 解码为噪声（低/高频比={ratio:.3} < 0.4）：位序(bits_per_sample)或去交错/64KB 块头逻辑有误"
        );
    }

    /// 诊断：用真实 ISO 抽出第 1 轨原始 DSD，对比多种「去交错方式 × 位反转」变换，
    /// 各自解码算低/高频能量比（音乐 > 0.4，噪声 ≈ 0.1），找出正确组合。
    /// 需 SACD_ISO 指向样本 .iso 且 ffmpeg 可用，否则跳过。
    #[test]
    fn sacd_diag_iso() {
        let iso = match std::env::var("SACD_ISO") {
            Ok(p) if Path::new(&p).exists() => p,
            _ => {
                eprintln!("SACD_ISO 未设置或不存在 -> 跳过");
                return;
            }
        };
        if !ffmpeg_ok() {
            eprintln!("ffmpeg 不可用 -> 跳过");
            return;
        }
        let disc = match SacdDisc::open(Path::new(&iso)) {
            Some(d) => d,
            None => {
                eprintln!("SACD ISO 解析失败 -> 跳过");
                return;
            }
        };
        eprintln!(
            "DIAG ALBUM={} SR={} block_headers={} ntracks={} audio_end_byte={}",
            disc.album, disc.dsd_sample_rate, disc.block_headers, disc.tracks.len(), disc.audio_end_byte
        );
        let tmp = Path::new(r"E:\TPlayerNext\sacd_diag");
        let _ = std::fs::create_dir_all(tmp);
        let sr = disc.dsd_sample_rate;

        // 跨多轨对比 parity_rev 与 frame_rev：正确的去交错应在各轨都得到「正常立体声」
        // （正 envCorr、低平坦度），而非单声道(corr~1)或反相关(envCorr<0)/噪声(高平坦度)。
        let mut tracks: Vec<usize> = vec![0, 1, 2, 7, 15];
        tracks.retain(|&i| i < disc.tracks.len());
        if tracks.is_empty() {
            tracks.push(0);
        }
        for &idx in &tracks {
            let t = &disc.tracks[idx];
            let start = t.start_lba * SACD_SECTOR_SIZE;
            let end = if idx + 1 < disc.tracks.len() {
                disc.tracks[idx + 1].start_lba * SACD_SECTOR_SIZE
            } else {
                disc.audio_end_byte.max(start + 1)
            };
            // 对齐到 DSD 帧边界（1176 字节），避免半截帧导致 L/R 平面长度不等、解码错位
            let cap = (((end - start).min(6_000_000)) / DSD64_FRAME_BYTES) * DSD64_FRAME_BYTES;
            let mut file = File::open(&disc.iso_path).unwrap();
            file.seek(SeekFrom::Start(start)).unwrap();
            let mut raw = vec![0u8; cap as usize];
            file.read_exact(&mut raw).unwrap();
            for deint in ["parity", "frame"] {
                let out = tmp.join(format!("v_t{}_{}_rev.dsf", idx, deint));
                build_dsf_variant(&out, &raw, deint, true, sr);
            }
            if idx == 0 {
                let out = tmp.join("v_current.dsf");
                let _ = disc.export_track_to_dsf(idx, &out);
            }
            eprintln!("  track {} (frames={}) -> parity_rev/frame_rev written", idx, t.frames);
        }
        eprintln!("DIAG DONE -> {}", tmp.display());
    }
/// 由原始 DSD 字节按指定「去交错方式 × 位反转」构造一个 DSF（双声道平面布局）。
/// - deint="parity": L,R 逐字节奇偶去交错（原实现假设）
/// - deint="block8": 每 16 字节为一组，前 8 字节属 L、后 8 字节属 R
/// - deint="half":  把原始字节直接对半拆为 L/R 平面（假设本就平面）
fn build_dsf_variant(out: &Path, raw: &[u8], deint: &str, rev: bool, sample_rate: u32) {
    let mut l_plane: Vec<u8> = Vec::new();
    let mut r_plane: Vec<u8> = Vec::new();
    match deint {
        "parity" => {
            for (i, &b) in raw.iter().enumerate() {
                let rb = if rev { reverse_bits(b) } else { b };
                if i % 2 == 0 {
                    l_plane.push(rb);
                } else {
                    r_plane.push(rb);
                }
            }
        }
        "block8" => {
            for chunk in raw.chunks(16) {
                if chunk.len() >= 8 {
                    for &b in &chunk[..8] {
                        let rb = if rev { reverse_bits(b) } else { b };
                        l_plane.push(rb);
                    }
                }
                if chunk.len() >= 16 {
                    for &b in &chunk[8..16] {
                        let rb = if rev { reverse_bits(b) } else { b };
                        r_plane.push(rb);
                    }
                }
            }
        }
        "frame" => {
            // 每 DSD 帧 = 588 字节 L + 588 字节 R（帧平面布局）
            for chunk in raw.chunks(1176) {
                let l = chunk.len().min(588);
                for &b in &chunk[..l] {
                    let rb = if rev { reverse_bits(b) } else { b };
                    l_plane.push(rb);
                }
                if chunk.len() > 588 {
                    for &b in &chunk[588..] {
                        let rb = if rev { reverse_bits(b) } else { b };
                        r_plane.push(rb);
                    }
                }
            }
        }
        "half" => {
            let mid = raw.len() / 2;
            for &b in &raw[..mid] {
                l_plane.push(if rev { reverse_bits(b) } else { b });
            }
            for &b in &raw[mid..] {
                r_plane.push(if rev { reverse_bits(b) } else { b });
            }
        }
        _ => {}
    }
    let payload = (l_plane.len() + r_plane.len()) as u64;
    let mut f = match File::create(out) {
        Ok(f) => f,
        Err(_) => return,
    };
    let _ = write_dsf_header(&mut f, payload / DSD64_FRAME_BYTES, 2, sample_rate, payload);
    let blk = 4096usize;
    let mut li = 0;
    let mut ri = 0;
    while li + blk <= l_plane.len() && ri + blk <= r_plane.len() {
        let _ = f.write_all(&l_plane[li..li + blk]);
        let _ = f.write_all(&r_plane[ri..ri + blk]);
        li += blk;
        ri += blk;
    }
    let _ = f.write_all(&l_plane[li..]);
    let _ = f.write_all(&r_plane[ri..]);
}

    /// 权威区 TOC 时长码：与 Windows `sacd_extract -P` 的 MM:SS:FF 同源。
    #[test]
    fn parse_msf_bytes_matches_75fps() {
        let (secs, frames) = parse_msf_bytes(&[5, 52, 6, 0], 0).unwrap();
        assert_eq!(frames, 352 * 75 + 6);
        assert!((secs - (352.0 + 6.0 / 75.0)).abs() < 1e-9);
        // 帧号 60/68/75 等边界不能被误当十进制秒处理
        assert_eq!(parse_msf_bytes(&[4, 57, 60, 0], 0).unwrap().1, 297 * 75 + 60);
    }

    /// DSDIFF 局部 chunk：4 字节 id + 8 字节大端长度 + 奇数补齐。
    #[test]
    fn dff_chunk_uses_64bit_big_endian_size() {
        let mut buf = Vec::new();
        dff_chunk(&mut buf, b"TEST", &[1, 2, 3]);
        assert_eq!(&buf[0..4], b"TEST");
        assert_eq!(u64::from_be_bytes(buf[4..12].try_into().unwrap()), 4);
        assert_eq!(&buf[12..16], &[1, 2, 3, 0]);
    }

    /// 真实样本（Fourplay Energy）：双区各 10 轨，时长/压缩标志/命名逐轨对齐 Windows。
    /// 设置 `SACD_TEST_ISO` 指向该 ISO 后运行；未设置则跳过。
    #[test]
    fn energy_toc_matches_windows_reference() {
        let Ok(iso) = std::env::var("SACD_TEST_ISO") else {
            return;
        };
        let path = Path::new(&iso);
        if !path.exists() {
            return;
        }
        let disc = SacdDisc::open(path).expect("应解析出 SACD ISO");
        // Windows `sacd_extract -P` 的 2 Channel 区 Duration（MM:SS:FF @75fps）
        let expected = [
            5.0 * 60.0 + 52.0 + 6.0 / 75.0,
            5.0 * 60.0 + 25.0 + 6.0 / 75.0,
            4.0 * 60.0 + 17.0 + 13.0 / 75.0,
            4.0 * 60.0 + 57.0 + 60.0 / 75.0,
            5.0 * 60.0 + 7.0 + 7.0 / 75.0,
            3.0 * 60.0 + 9.0,
            6.0 * 60.0 + 35.0 + 29.0 / 75.0,
            5.0 * 60.0 + 21.0 + 15.0 / 75.0,
            4.0 * 60.0 + 54.0 + 68.0 / 75.0,
            4.0 * 60.0 + 45.0 + 40.0 / 75.0,
        ];
        assert_eq!(disc.tracks.len(), 10, "立体声区轨数");
        assert_eq!(disc.multich_tracks.len(), 10, "多声道区轨数");
        assert!(disc.unsupported, "该碟两区均为 DST");
        assert!(disc.tracks.iter().all(|t| t.is_dst));
        let probed = disc.probed_durations.as_ref().expect("TOC 权威时长");
        for (i, &want) in expected.iter().enumerate() {
            assert!(
                (probed[i] - want).abs() < 1e-6,
                "stereo track {i}: {} vs {want}",
                probed[i]
            );
        }
        let tracks = disc.to_tracks();
        assert_eq!(tracks.len(), 20, "两区合并分轨数");
        assert!(tracks.iter().all(|t| t.format == "iso-dst"));
        assert!(
            !tracks[0].title.starts_with("Track "),
            "应解析出区 TOC 的真实曲名，而非占位名：{}",
            tracks[0].title
        );
        assert_eq!(tracks[0].sacd_track_index, 0);
        assert_eq!(tracks[10].sacd_track_index, 10);
        assert!(tracks[10].title.ends_with("[5.1]"));
        // MCh 末轨 04:46:60 与立体声末轨 04:45:40 不同，证明不再复用立体声时长
        let want_mch_last = 4.0 * 60.0 + 46.0 + 60.0 / 75.0;
        assert!(
            (tracks[19].duration - want_mch_last).abs() < 1e-6,
            "mch last duration: {} vs {want_mch_last}",
            tracks[19].duration
        );
    }

    /// 真实样本 DST 轨导出 DFF：结构合法、帧数与权威时长一致。
    #[test]
    fn energy_dff_export_is_well_formed() {
        let Ok(iso) = std::env::var("SACD_TEST_ISO") else {
            return;
        };
        let path = Path::new(&iso);
        if !path.exists() {
            return;
        }
        let disc = SacdDisc::open(path).expect("应解析出 SACD ISO");
        let dir = std::env::temp_dir().join("tplayer-sacd-test");
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("energy_t01.dff");
        let _ = std::fs::remove_file(&out);
        disc.export_track_to_dff(0, &out)
            .expect("DST 轨应能导出 DFF");
        let data = std::fs::read(&out).unwrap();
        assert_eq!(&data[0..4], b"FRM8");
        assert_eq!(&data[12..16], b"DSD ");
        let declared = u64::from_be_bytes(data[4..12].try_into().unwrap()) as usize;
        assert_eq!(declared + 12, data.len(), "FRM8 声明长度");
        assert!(data.windows(4).any(|w| w == b"DST "), "CMPR/DST chunk");
        let frte = data
            .windows(4)
            .position(|w| w == b"FRTE")
            .expect("FRTE chunk");
        let num = u32::from_be_bytes(data[frte + 12..frte + 16].try_into().unwrap());
        let want = (352.0 * 75.0 + 6.0) as u32;
        assert!(
            (num as i64 - want as i64).abs() <= 2,
            "DST 帧数 {num} vs 权威时长 {want}"
        );
        if std::env::var_os("SACD_TEST_KEEP_DFF").is_some() {
            eprintln!("DFF kept at {}", out.display());
        } else {
            let _ = std::fs::remove_file(&out);
        }
    }

    /// 逐字节回归：把 SACD 第 1 轨导出的 DSF 与「另法提取的参考 DSF」逐字节比对。
    ///
    /// 这是 SACD 白噪问题最可靠的判据（比低/高频比 >0.4 强得多）：
    /// 扇区 32B 块头剥离 + 逐字节 L/R 去交错 + 位反转任一环节错，逐字节比对立刻失败。
    /// 参考样本（用户实测）：G:\\AITEMP\\SANDYLAM\\SANDY LAM - SACD BEST COLLECTION 16\\*.dsf
    /// 设置 SACD_TEST_ISO 与 SACD_TEST_REFERENCE_DIR（目录含 16 个参考 .dsf）后运行；
    /// 任一缺失或环境不具备时优雅跳过，不影响常规测试与 CI。
    #[test]
    fn exported_dsf_matches_reference_byte_for_byte() {
        let Ok(iso) = std::env::var("SACD_TEST_ISO") else {
            eprintln!("SACD_TEST_ISO 未设置 -> 跳过逐字节回归");
            return;
        };
        let Ok(ref_dir) = std::env::var("SACD_TEST_REFERENCE_DIR") else {
            eprintln!("SACD_TEST_REFERENCE_DIR 未设置 -> 跳过逐字节回归");
            return;
        };
        let iso_path = Path::new(&iso);
        let ref_path = Path::new(&ref_dir);
        if !iso_path.exists() || !ref_path.exists() {
            eprintln!("ISO / 参考目录不存在 -> 跳过逐字节回归");
            return;
        }

        // 参考目录里按文件名排序取第 1 个 .dsf，对应 ISO 第 1 轨
        let mut references: Vec<PathBuf> = match std::fs::read_dir(ref_path) {
            Ok(rd) => rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("dsf"))
                })
                .collect(),
            Err(_) => return,
        };
        references.sort();
        let Some(reference) = references.first() else {
            eprintln!("参考目录无 .dsf -> 跳过逐字节回归");
            return;
        };

        let disc = SacdDisc::open(iso_path).expect("应解析出 SACD ISO");
        if disc.unsupported || disc.tracks.is_empty() {
            eprintln!("ISO 不可导出 -> 跳过逐字节回归");
            return;
        }

        let out = std::env::temp_dir().join("tplayer_sacd_bytecmp.dsf");
        let _ = std::fs::remove_file(&out);
        disc.export_track_to_dsf(0, &out).expect("导出第 1 轨");

        let mine = std::fs::read(&out).expect("读取导出 DSF");
        let theirs = std::fs::read(reference).expect("读取参考 DSF");

        // 参考 DSF 尾部有少量零填充（约 1.3KB），我方为真实音频；按公共前缀比对，
        // 允许尾部最多 4096 字节差异，其余必须逐字节一致。
        let common = mine.len().min(theirs.len());
        let mut first_diff: Option<usize> = None;
        for i in 0..common {
            if mine[i] != theirs[i] {
                first_diff = Some(i);
                break;
            }
        }
        match first_diff {
            None => {
                assert!(
                    mine.len().abs_diff(theirs.len()) <= 4096,
                    "前 {common} 字节一致但文件长度差过大：{} vs {}",
                    mine.len(),
                    theirs.len()
                );
            }
            Some(idx) => {
                let tail = common - idx;
                assert!(
                    tail <= 4096,
                    "逐字节比对在第 {idx} 字节不一致，且剩余 {tail} 字节 > 4096：\
                     去交错/块头/位反转逻辑可能回归（SACD 白噪根因）"
                );
            }
        }

        println!(
            "逐字节比对通过：公共前缀 {common} 字节，长度 {} vs {}",
            mine.len(),
            theirs.len()
        );
        let _ = std::fs::remove_file(&out);
    }

} // mod sacd_export_tests
