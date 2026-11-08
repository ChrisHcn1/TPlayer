//! Android 进程内 ffmpeg 音频解码（libavformat / libavcodec / libavutil / libswresample）。
//!
//! 定位：作为 `builtin`（symphonia）内置解码的**增强替代**——覆盖 symphonia 不支持的
//! 格式（APE / WavPack / TTA / TAK / DSD-DSF/DFF / MQA 等），并复用桌面端已长期验证的
//! ffmpeg 解码语义（桌面用 ffmpeg 子进程管道，本模块改为进程内调用 libav*，输出完全一致的
//! PCM）。ffmpeg 对字节序 / 位深对齐 / 各类容器的处理经过充分验证，可作为白噪问题的终极兜底。
//!
//! **仅 `feature = "ffmpeg-decode"` 时编译**（默认关闭，保留轻量 symphonia 路径）。
//! Android 构建需预先提供 4 个 ABI 的 ffmpeg 预编译库，并设置 `FFMPEG_DIR` 指向
//! （见 `scripts/build-ffmpeg-android.ps1`）。Windows / 桌面构建不受影响。
//!
//! 编译前提（用户落地时按 `ffmpeg-the-third` 0.4 文档对齐 API 细节）：
//!   - 已放置 armv7 / arm64 / i686 / x86_64-android 的 libav*.{so,a} 与头文件；
//!   - `FFMPEG_DIR=<预编译根>` 对各 ABI 正确设置（build 脚本见仓库 scripts）。

#![cfg(all(target_os = "android", feature = "ffmpeg-decode"))]

use std::collections::VecDeque;
use std::path::Path;

use rodio::Source;

use ffmpeg_the_third as ffmpeg;
use ffmpeg_the_third::ChannelLayout;
use ffmpeg_the_third::codec::Context as CodecContext;
use ffmpeg_the_third::codec::decoder::audio::Audio as AudioDecoder;
use ffmpeg_the_third::format::Sample as AvSample;
use ffmpeg_the_third::format::input;
use ffmpeg_the_third::frame::Audio as AudioFrame;
use ffmpeg_the_third::media::Type as MediaType;
use ffmpeg_the_third::software::resampling::Context as Resampler;

use crate::error::{AppError, AppResult};
use crate::player::builtin::{DECODE_FAILED, DECODE_UNSUPPORTED};

pub const FFMPEG_DECODE_FAILED: &str = DECODE_FAILED;
pub const FFMPEG_DECODE_UNSUPPORTED: &str = DECODE_UNSUPPORTED;

fn decode_error(reason: impl std::fmt::Display) -> AppError {
    eprintln!("[ffmpeg-decode] {reason}");
    AppError::Player(DECODE_FAILED.into())
}

pub struct FfmpegSource {
    input: ffmpeg::format::context::Input,
    decoder: AudioDecoder,
    resampler: Resampler,
    stream_index: usize,
    sample_rate: u32,
    buffer: VecDeque<i16>,
    drained: bool,
}

impl FfmpegSource {
    /// 打开文件 → 探测 → 选解码器 → 配置重采样器（统一输出 s16 交织立体声）。
    /// `start_ms` 为可选起播偏移（CUE 分轨 / seek 重建时用于容器级定位），
    /// `_duration_ms` 预留为剩余时长限制（当前与播放一致，解码至文件末尾）。
    pub fn open(path: &Path, start_ms: u64, _duration_ms: Option<u64>) -> AppResult<Self> {
        ffmpeg::init().map_err(|e| decode_error(format!("init: {e}")))?;
        let mut input = input(path)
            .map_err(|e| decode_error(format!("open {}: {e}", path.display())))?;

        // 容器级定位：ffmpeg 的 seek 以 AV_TIME_BASE（微秒）为单位，值为 i64。
        if start_ms > 0 {
            let ts = (start_ms as i64) * 1000;
            input
                .seek(ts, ..)
                .map_err(|e| decode_error(format!("seek to {start_ms}ms: {e}")))?;
        }

        // 用块作用域结束 stream 对 input 的借用，随后才能把 input 移入 Self。
        let (stream_index, decoder, out_rate, resampler) = {
            let stream = input
                .streams()
                .best(MediaType::Audio)
                .ok_or_else(|| decode_error("no audio stream"))?;
            let index = stream.index();
            // FFmpeg 8 的 codecpar 不再直接暴露 Codec：先由参数构造 AVCodecContext，
            // 再按 codec id 查找解码器并打开为音频解码器。
            let context = CodecContext::from_parameters(stream.parameters())
                .map_err(|e| decode_error(format!("from_parameters: {e}")))?;
            let decoder = context
                .decoder()
                .audio()
                .map_err(|e| decode_error(format!("open decoder: {e}")))?;
            let rate = decoder.rate();
            // 统一 s16 交织立体声；采样率保持源，交给 rodio / cpal 适配设备。
            // resampler2 走 FFmpeg 7+ 的 AVChannelLayout，替代旧的 Context::get()。
            let resampler = decoder
                .resampler2(
                    AvSample::I16(ffmpeg::format::sample::Type::Packed),
                    ChannelLayout::STEREO,
                    rate,
                )
                .map_err(|e| decode_error(format!("resampler: {e}")))?;
            (index, decoder, rate, resampler)
        };

        Ok(Self {
            input,
            decoder,
            resampler,
            stream_index,
            sample_rate: out_rate,
            buffer: VecDeque::with_capacity(8192),
            drained: false,
        })
    }

    /// 用 ffmpeg 探测总时长（毫秒）。symphonia 探不到的 APE / DTS / DSD 等容器，
    /// 交给 libavformat 通常能直接取到，用于修正「duration_ms 为 0 → 进度条不动」。
    pub fn probe_duration(path: &Path) -> Option<u64> {
        ffmpeg::init().ok()?;
        let input = input(path).ok()?;
        let micros = input.duration(); // AV_TIME_BASE 单位（微秒）
        if micros > 0 {
            Some((micros / 1000) as u64)
        } else {
            None
        }
    }

    /// 从输入流拉包 → 送解码器 → 收帧 → 重采样 → 入缓冲；返回 false 表示流结束或不可恢复错误。
    fn refill(&mut self) -> bool {
        loop {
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
                    // 文件读尽：冲刷解码器与重采样器，导出剩余 PCM
                    let _ = self.decoder.send_eof();
                    self.drain_decoder();
                    let mut out = AudioFrame::empty();
                    while self.resampler.flush(&mut out).is_ok() {
                        self.push_frame(&out);
                        if !self.buffer.is_empty() {
                            return true;
                        }
                    }
                    self.drained = true;
                    return !self.buffer.is_empty();
                }
            }
        }
    }

    /// 从解码器收取全部已解码帧并送重采样；单帧解码错误跳过剩余（不致命）。
    fn drain_decoder(&mut self) -> bool {
        loop {
            let mut frame = AudioFrame::empty();
            match self.decoder.receive_frame(&mut frame) {
                Ok(()) => {
                    let mut out = AudioFrame::empty();
                    if self.resampler.run(&frame, &mut out).is_ok() {
                        self.push_frame(&out);
                    }
                }
                // FFmpeg 8 绑定中 EAGAIN 归为 Error::Other；Eof / 其它错误都停止收帧。
                Err(_) => break,
            }
        }
        true
    }

    /// 把重采样后的 s16 交织立体声帧压入缓冲（data(0) 为小端 i16 字节流）。
    fn push_frame(&mut self, frame: &AudioFrame) {
        let bytes = frame.data(0);
        let n = bytes.len() / 2;
        for i in 0..n {
            let v = i16::from_ne_bytes([bytes[2 * i], bytes[2 * i + 1]]);
            self.buffer.push_back(v);
        }
    }
}

impl Iterator for FfmpegSource {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        loop {
            if let Some(s) = self.buffer.pop_front() {
                return Some(s);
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
