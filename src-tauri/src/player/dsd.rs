//! DSD（DSF / DFF）原生读取与 DoP 打包。
//!
//! 背景：`.dsf` / `.dff` 目前在 FFmpeg 里被解码成 PCM（44.1kHz），并没有走原生 DSD。
//! 本模块提供「不经过解码器」的最小能力：
//!  - 解析 DSF / DFF 头，取得 DSD 采样率、声道数、数据区偏移与块大小；
//!  - 按 DSDIFF / DSF 规范流式读取 1-bit 数据（DSF 为 LSB-first，DFF 为 MSB-first）；
//!  - 把 DSD 位流打包成 DoP（DSD over PCM）24-bit 帧；
//!  - 提供字节环形缓冲，供 WASAPI 独占渲染线程 / ASIO 回调消费。
//!
//! 约束（诚实声明）：
//!  - DoP 仅支持 2 声道、未压缩 DSD；DST 压缩的 DFF 返回 `None`，由调用方保持 PCM 解码；
//!  - 本模块不做任何格式转换或响度处理：任何 DSP 都会破坏 DoP 标记；
//!  - 文件尾部不足一个块时补 0x00（静音），不会 panic / 越界。

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// DoP 标记字节（每帧交替出现）。
pub const DOP_MARKER_A: u8 = 0x05;
pub const DOP_MARKER_B: u8 = 0xFA;
/// 每个 DoP 帧的字节数：左声道 3 字节 + 右声道 3 字节。
pub const DOP_FRAME_BYTES: usize = 6;

/// DSD 封装类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DsdKind {
    Dsf,
    Dff,
}

/// DSD 容器信息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DsdInfo {
    pub kind: DsdKind,
    /// 每声道 1-bit 采样率（DSD64 = 2 822 400 Hz）。
    pub dsd_rate: u32,
    pub channels: u16,
    /// 每声道每块的字节数（DSF 常见 4096；DFF 固定 4096）。
    pub block_size: u32,
    /// 数据区在文件中的起始偏移。
    pub data_offset: u64,
    /// 数据区总字节数（所有声道合计）。
    pub data_len: u64,
    /// DSF 为 true（LSB-first），DFF 为 false（MSB-first）。
    pub lsb_first: bool,
}

impl DsdInfo {
    /// 播放时长（毫秒）。DSD 位率即每秒 bit 数。
    pub fn duration_ms(&self) -> u64 {
        if self.dsd_rate == 0 || self.channels == 0 {
            return 0;
        }
        let per_channel_bytes = self.data_len / self.channels as u64;
        per_channel_bytes.saturating_mul(8).saturating_mul(1000) / self.dsd_rate as u64
    }

    /// DoP 输出所需的 PCM 采样率：每个 DoP 帧携带 16 个 DSD bit。
    pub fn pcm_rate(&self) -> u32 {
        self.dsd_rate / 16
    }

    /// 展示名：DSD64 / DSD128 / DSD256 / DSD512，未知倍率返回 "DSD"。
    pub fn dsd_name(&self) -> String {
        const BASE: u32 = 2_822_400;
        if self.dsd_rate == 0 {
            return "DSD".to_string();
        }
        let mult = self.dsd_rate / BASE;
        if mult >= 1 && self.dsd_rate % BASE == 0 {
            format!("DSD{}", 64 * mult)
        } else {
            "DSD".to_string()
        }
    }
}

// DsdMode 是跨平台概念（要落 player_config.json），权威定义已移到
// `player/output_mode.rs`（与 OutputMode 同处一个已编译模块）。本模块与
// `asio.rs` 现已纳入 `player/mod.rs` 编译；这里保留再导出，避免调用方出现两份枚举。
pub use super::output_mode::DsdMode;

fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn be_u64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn le_u32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn le_u64(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn read_exact_at(file: &mut File, offset: u64, len: usize) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

/// 探测文件是否为可 DoP 的 DSD 源；不是 / 不支持时返回 `None`。
///
/// 任何 IO / 结构异常都按 `None` 处理（调用方回退 PCM），不 panic。
pub fn probe(path: &Path) -> Option<DsdInfo> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).ok()?;
    match &magic {
        b"DSD " => probe_dsf(&mut file, file_len),
        b"FRM8" => probe_dff(&mut file, file_len),
        _ => None,
    }
}

/// DSF：`DSD ` 头（28 字节）→ `fmt `（52 字节）→ `data`。
fn probe_dsf(file: &mut File, file_len: u64) -> Option<DsdInfo> {
    // 0..28: "DSD " + chunk size(28) + file size + metadata offset
    let header = read_exact_at(file, 0, 28).ok()?;
    if &header[0..4] != b"DSD " {
        return None;
    }
    let total = le_u64(&header[12..20]);
    let file_len = if total > 0 {
        total.min(file_len).max(28)
    } else {
        file_len
    };

    // 28..80: "fmt " + size(52) + 字段
    let fmt = read_exact_at(file, 28, 52).ok()?;
    if &fmt[0..4] != b"fmt " {
        return None;
    }
    let bits = le_u32(&fmt[32..36]);
    let channels = le_u32(&fmt[24..28]);
    let rate = le_u32(&fmt[28..32]);
    let block = le_u32(&fmt[44..48]);
    if bits != 1 || channels == 0 || channels > 6 || rate == 0 {
        return None;
    }

    // 80..92: "data" + size
    let data_hdr = read_exact_at(file, 80, 12).ok()?;
    if &data_hdr[0..4] != b"data" {
        return None;
    }
    let declared = le_u64(&data_hdr[4..12]);
    let data_offset = 92u64;
    let available = file_len.saturating_sub(data_offset);
    let data_len = if declared >= 12 {
        (declared - 12).min(available)
    } else {
        available
    };
    if data_len == 0 {
        return None;
    }
    Some(DsdInfo {
        kind: DsdKind::Dsf,
        dsd_rate: rate,
        channels: channels as u16,
        block_size: if block > 0 { block } else { 4096 },
        data_offset,
        data_len,
        lsb_first: true,
    })
}

/// DFF（DSDIFF）：`FRM8` + size + `DSD `，chunk 列表里找 `PROP/SND ` 与 `DSD `。
///
/// `PROP` 内解析 `FS  `（采样率）、`CHNL`（声道数）、`CMPR`（压缩方式）。
/// `CMPR` 不是 `DSD `（即 DST 压缩）时返回 None，由调用方保持 PCM 解码。
fn probe_dff(file: &mut File, file_len: u64) -> Option<DsdInfo> {
    let header = read_exact_at(file, 0, 16).ok()?;
    if &header[0..4] != b"FRM8" || &header[12..16] != b"DSD " {
        return None;
    }
    let mut chunk_pos = 16u64;
    let mut rate = 0u32;
    let mut channels = 0u16;
    let mut compressed_other = false;
    let mut data_offset = 0u64;
    let mut data_len = 0u64;

    while chunk_pos + 12 <= file_len {
        let ch = read_exact_at(file, chunk_pos, 12).ok()?;
        let id = &ch[0..4];
        let size = be_u64(&ch[4..12]);
        let body = chunk_pos + 12;
        let end = if size == 0 {
            file_len
        } else {
            body.saturating_add(size).min(file_len)
        };
        match id {
            b"PROP" => {
                // PROP 体：form type(4) + 子 chunk
                if body + 4 <= end {
                    let form = read_exact_at(file, body, 4).ok()?;
                    if &form[..] == b"SND " {
                        let mut sub = body + 4;
                        while sub + 12 <= end {
                            let sh = read_exact_at(file, sub, 12).ok()?;
                            let sid = &sh[0..4];
                            let ssize = be_u64(&sh[4..12]);
                            let sbody = sub + 12;
                            let send = if ssize == 0 {
                                end
                            } else {
                                sbody.saturating_add(ssize).min(end)
                            };
                            match sid {
                                b"FS  " => {
                                    if sbody + 4 <= send {
                                        rate = be_u32(&read_exact_at(file, sbody, 4).ok()?);
                                    }
                                }
                                b"CHNL" => {
                                    if sbody + 2 <= send {
                                        let b = read_exact_at(file, sbody, 2).ok()?;
                                        channels = u16::from_be_bytes([b[0], b[1]]);
                                    }
                                }
                                b"CMPR" => {
                                    if sbody + 4 <= send {
                                        let b = read_exact_at(file, sbody, 4).ok()?;
                                        if &b[..] != b"DSD " {
                                            compressed_other = true;
                                        }
                                    }
                                }
                                _ => {}
                            }
                            let next = send + (ssize & 1);
                            if next <= sub {
                                break;
                            }
                            sub = next;
                        }
                    }
                }
            }
            b"DSD " => {
                data_offset = body;
                data_len = if size == 0 {
                    file_len.saturating_sub(body)
                } else {
                    size.min(file_len.saturating_sub(body))
                };
            }
            _ => {}
        }
        let next = end + (size & 1);
        if next <= chunk_pos {
            break;
        }
        chunk_pos = next;
    }

    if compressed_other || rate == 0 || channels == 0 || data_len == 0 {
        return None;
    }
    Some(DsdInfo {
        kind: DsdKind::Dff,
        dsd_rate: rate,
        channels,
        block_size: 4096,
        data_offset,
        data_len,
        lsb_first: false,
    })
}

/// DoP 环形缓冲的建议帧数：约 0.5 秒，按 PCM 采样率折算（避免用 i16 样本数当帧数导致内存放大）。
pub fn dop_ring_frames(pcm_rate: u32) -> usize {
    ((pcm_rate as usize) / 2).clamp(8_192, 192_000)
}

/// DSD 数据流读取器：按「每声道一块」的分组读取交织数据。
pub struct DsdReader {
    file: File,
    info: DsdInfo,
    /// 每声道每块字节数。
    block_bytes: usize,
    /// 一次读取的交织块组字节数 = block_bytes × channels。
    group_bytes: usize,
    /// 剩余总字节数。
    remaining: u64,
}

impl DsdReader {
    pub fn open(path: &Path) -> io::Result<(Self, DsdInfo)> {
        let info = probe(path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "不是可用的 DSD 源"))?;
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(info.data_offset))?;
        let block_bytes = info.block_size.max(1) as usize;
        let group_bytes = block_bytes * info.channels.max(1) as usize;
        Ok((
            Self {
                file,
                info,
                block_bytes,
                group_bytes,
                remaining: info.data_len,
            },
            info,
        ))
    }

    pub fn info(&self) -> DsdInfo {
        self.info
    }

    pub fn duration_ms(&self) -> u64 {
        self.info.duration_ms()
    }

    /// 按时间定位（按块对齐：DoP 帧必须保持相位连续）。
    pub fn seek_ms(&mut self, ms: u64) -> io::Result<()> {
        let channels = self.info.channels.max(1) as u64;
        let bits = ms as u128 * self.info.dsd_rate as u128 / 1000;
        let bytes_per_channel = (bits / 8) as u64;
        let block = self.block_bytes as u64;
        let aligned = (bytes_per_channel / block) * block;
        let offset = aligned.saturating_mul(channels).min(self.info.data_len);
        self.file
            .seek(SeekFrom::Start(self.info.data_offset + offset))?;
        self.remaining = self.info.data_len.saturating_sub(offset);
        Ok(())
    }

    /// 读取一个交织块组到 `buf`，返回是否还有数据。
    ///
    /// 文件末尾不足一块时用 0x00 补齐到完整块组，保证声道排列不串位。
    pub fn next_group(&mut self, buf: &mut Vec<u8>) -> io::Result<bool> {
        if self.remaining == 0 {
            return Ok(false);
        }
        let want = self.group_bytes.min(self.remaining as usize);
        buf.clear();
        buf.resize(want, 0);
        self.file.read_exact(&mut buf[..])?;
        self.remaining -= want as u64;
        if buf.len() < self.group_bytes {
            buf.resize(self.group_bytes, 0);
        }
        Ok(true)
    }
}

/// LSB-first 字节位反转表（DSF → DoP 的 MSB-first 有效载荷）。
fn reverse_bits(byte: u8) -> u8 {
    let mut b = byte;
    b = (b & 0xF0) >> 4 | (b & 0x0F) << 4;
    b = (b & 0xCC) >> 2 | (b & 0x33) << 2;
    b = (b & 0xAA) >> 1 | (b & 0x55) << 1;
    b
}

/// 把一组交织 DSD 块打包为 DoP 帧（6 字节/帧）。
///
/// 24-bit DoP 字 = `marker << 16 | b0 << 8 | b1`，小端内存布局为 `[b1, b0, marker]`，
/// 因此每 3 字节的第 3 个字节（偏移 2）就是 DAC 用于识别 DoP 的标记。
pub struct DopPacker {
    lsb_first: bool,
    block_bytes: usize,
    channels: usize,
    /// 下一帧使用 0xFA（否则 0x05）。
    marker_high: bool,
}

impl DopPacker {
    pub fn new(info: &DsdInfo) -> Self {
        Self {
            lsb_first: info.lsb_first,
            block_bytes: info.block_size.max(1) as usize,
            channels: info.channels as usize,
            marker_high: false,
        }
    }

    /// 打包一个块组；仅支持 2 声道（调用方已校验）。返回生成帧数。
    pub fn pack(&mut self, group: &[u8], out: &mut Vec<u8>) -> usize {
        if self.channels != 2 || group.len() < self.block_bytes * 2 {
            return 0;
        }
        let frames = self.block_bytes / 2;
        out.reserve(frames * DOP_FRAME_BYTES);
        let right = self.block_bytes;
        for i in 0..frames {
            let mut a0 = group[i * 2];
            let mut a1 = group[i * 2 + 1];
            let mut b0 = group[right + i * 2];
            let mut b1 = group[right + i * 2 + 1];
            if self.lsb_first {
                a0 = reverse_bits(a0);
                a1 = reverse_bits(a1);
                b0 = reverse_bits(b0);
                b1 = reverse_bits(b1);
            }
            let marker = if self.marker_high {
                DOP_MARKER_B
            } else {
                DOP_MARKER_A
            };
            // [b1, b0, marker] = 24-bit 小端：marker 在最高字节。
            out.extend_from_slice(&[a1, a0, marker, b1, b0, marker]);
            self.marker_high = !self.marker_high;
        }
        frames
    }

    pub fn reset_phase(&mut self) {
        self.marker_high = false;
    }
}

struct DopShared {
    queue: VecDeque<u8>,
    done: bool,
    aborted: bool,
}

/// DoP 字节环形：生产端（DSD 读取 + 打包）背压写入，消费端（渲染线程 / ASIO 回调）按帧取出。
pub struct DopRing {
    inner: Mutex<DopShared>,
    can_write: Condvar,
    can_read: Condvar,
    capacity_bytes: usize,
    finished: AtomicBool,
}

impl DopRing {
    pub fn new(capacity_frames: usize) -> Self {
        let capacity_bytes = capacity_frames.max(16) * DOP_FRAME_BYTES;
        Self {
            inner: Mutex::new(DopShared {
                queue: VecDeque::with_capacity(capacity_bytes),
                done: false,
                aborted: false,
            }),
            can_write: Condvar::new(),
            can_read: Condvar::new(),
            capacity_bytes,
            finished: AtomicBool::new(false),
        }
    }

    /// 生产端写入；缓冲满时阻塞等待，被中止时返回 false。
    pub fn push(&self, bytes: &[u8]) -> bool {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let mut offset = 0usize;
        while offset < bytes.len() {
            if guard.aborted {
                return false;
            }
            let space = self.capacity_bytes.saturating_sub(guard.queue.len());
            if space == 0 {
                guard = match self
                    .can_write
                    .wait_timeout(guard, Duration::from_millis(50))
                {
                    Ok((g, _)) => g,
                    Err(e) => e.into_inner().0,
                };
                continue;
            }
            let take = space.min(bytes.len() - offset);
            guard.queue.extend(&bytes[offset..offset + take]);
            offset += take;
            self.can_read.notify_all();
        }
        true
    }

    /// 消费端按字节取（WASAPI 渲染线程可短暂阻塞）。
    pub fn pop_bytes(&self, out: &mut [u8]) -> usize {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        while guard.queue.is_empty() && !guard.done && !guard.aborted {
            let (g, _) = match self.can_read.wait_timeout(guard, Duration::from_millis(20)) {
                Ok(v) => v,
                Err(e) => e.into_inner(),
            };
            guard = g;
        }
        let mut n = 0;
        while n < out.len() {
            match guard.queue.pop_front() {
                Some(b) => {
                    out[n] = b;
                    n += 1;
                }
                None => break,
            }
        }
        self.can_write.notify_all();
        n
    }

    /// 消费端非阻塞取（ASIO 回调：拿不到锁就静音，绝不阻塞驱动线程）。
    pub fn try_pop_bytes(&self, out: &mut [u8]) -> usize {
        let mut guard = match self.inner.try_lock() {
            Ok(g) => g,
            Err(_) => return 0,
        };
        let mut n = 0;
        while n < out.len() {
            match guard.queue.pop_front() {
                Some(b) => {
                    out[n] = b;
                    n += 1;
                }
                None => break,
            }
        }
        self.can_write.notify_all();
        n
    }

    pub fn set_done(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.done = true;
            self.finished.store(true, Ordering::Relaxed);
        }
        self.can_read.notify_all();
    }

    pub fn abort(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.aborted = true;
            g.done = true;
            g.queue.clear();
        }
        self.finished.store(true, Ordering::Relaxed);
        self.can_read.notify_all();
        self.can_write.notify_all();
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn is_empty(&self) -> bool {
        self.inner
            .lock()
            .map(|g| g.queue.is_empty())
            .unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(tag: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("tplayer-dsd-{}-{}.bin", tag, std::process::id()));
        let mut f = File::create(&path).unwrap();
        f.write_all(bytes).unwrap();
        path
    }

    fn synth_dsf(rate: u32, channels: u32, block: u32, payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"DSD ");
        v.extend_from_slice(&28u64.to_le_bytes());
        let total = 92 + payload.len() as u64;
        v.extend_from_slice(&total.to_le_bytes());
        v.extend_from_slice(&0u64.to_le_bytes());
        v.extend_from_slice(b"fmt ");
        v.extend_from_slice(&52u64.to_le_bytes());
        v.extend_from_slice(&1u32.to_le_bytes()); // version
        v.extend_from_slice(&0u32.to_le_bytes()); // format id
        v.extend_from_slice(&0u32.to_le_bytes()); // channel type
        v.extend_from_slice(&channels.to_le_bytes());
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&1u32.to_le_bytes()); // bits per sample
        v.extend_from_slice(&(payload.len() as u64 * 8 / channels.max(1) as u64).to_le_bytes());
        v.extend_from_slice(&block.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(12 + payload.len() as u64).to_le_bytes());
        v.extend_from_slice(payload);
        v
    }

    #[test]
    fn probe_dsf_reads_header() {
        let payload = vec![0xAAu8; 4096 * 2];
        let path = temp_file("dsf", &synth_dsf(2_822_400, 2, 4096, &payload));
        let info = probe(&path).expect("DSF 头应可解析");
        assert_eq!(info.kind, DsdKind::Dsf);
        assert_eq!(info.dsd_rate, 2_822_400);
        assert_eq!(info.channels, 2);
        assert_eq!(info.block_size, 4096);
        assert_eq!(info.data_offset, 92);
        assert_eq!(info.data_len, payload.len() as u64);
        assert!(info.lsb_first);
        assert_eq!(info.pcm_rate(), 176_400);
        assert_eq!(info.dsd_name(), "DSD64");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn probe_rejects_non_dsd() {
        let path = temp_file("nope", b"RIFF....WAVE");
        assert!(probe(&path).is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn dop_marker_alternates_and_sits_at_offset_two() {
        let info = DsdInfo {
            kind: DsdKind::Dsf,
            dsd_rate: 2_822_400,
            channels: 2,
            block_size: 8,
            data_offset: 0,
            data_len: 16,
            lsb_first: true,
        };
        let mut packer = DopPacker::new(&info);
        let group = vec![0u8; 16];
        let mut out = Vec::new();
        let frames = packer.pack(&group, &mut out);
        assert_eq!(frames, 4);
        assert_eq!(out.len(), frames * DOP_FRAME_BYTES);
        for (i, frame) in out.chunks_exact(DOP_FRAME_BYTES).enumerate() {
            let expect = if i % 2 == 0 {
                DOP_MARKER_A
            } else {
                DOP_MARKER_B
            };
            assert_eq!(frame[2], expect, "左声道标记");
            assert_eq!(frame[5], expect, "右声道标记");
        }
    }

    #[test]
    fn dop_lsb_first_reverses_bits() {
        let info = DsdInfo {
            kind: DsdKind::Dsf,
            dsd_rate: 2_822_400,
            channels: 2,
            block_size: 4,
            data_offset: 0,
            data_len: 8,
            lsb_first: true,
        };
        let mut packer = DopPacker::new(&info);
        // 0x01 LSB-first 反转后为 0x80：应出现在输出第 1 字节（b0 位置）。
        let group = vec![0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        let mut out = Vec::new();
        assert_eq!(packer.pack(&group, &mut out), 2);
        assert_eq!(out[0], 0x00);
        assert_eq!(out[1], 0x80);
        assert_eq!(out[2], DOP_MARKER_A);
    }

    #[test]
    fn reader_seek_aligns_to_block() {
        let payload = vec![0u8; 4096 * 2 * 4];
        let path = temp_file("seek", &synth_dsf(2_822_400, 2, 4096, &payload));
        let (mut reader, info) = DsdReader::open(&path).expect("应可打开");
        // 4096 字节/声道 = 32768 个 DSD bit = 约 11.61ms；取 12ms 应对齐到第 1 块。
        reader.seek_ms(12).unwrap();
        let mut buf = Vec::new();
        assert!(reader.next_group(&mut buf).unwrap());
        assert_eq!(buf.len(), 8192);
        assert!(info.duration_ms() > 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn dsd_mode_parse() {
        assert_eq!(DsdMode::parse("dop"), DsdMode::Dop);
        assert_eq!(DsdMode::parse(" DOP "), DsdMode::Dop);
        assert_eq!(DsdMode::parse("pcm"), DsdMode::Pcm);
        assert_eq!(DsdMode::parse("bogus"), DsdMode::Pcm);
        assert_eq!(DsdMode::default(), DsdMode::Pcm);
    }
}
