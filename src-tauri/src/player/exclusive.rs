//! 独占输出（Exclusive Output）公共定义。
//!
//! 独占模式让声卡绕过系统混音器直接接收应用推送的 PCM，是 bit-perfect 播放的前提。
//! 各平台后端分别实现：
//! - Windows：[`crate::player::wasapi_exclusive`]（WASAPI `AUDCLNT_SHAREMODE_EXCLUSIVE`）
//! - Unix：[`crate::player::alsa_exclusive`]（ALSA，当前为占位实现）
//! - macOS：[`crate::player::coreaudio_hog`]（CoreAudio hog，当前为占位实现）
//!
//! 本模块只放跨平台共享的数据结构；实际分派入口见
//! [`crate::player::platform_backend`]。

/// 独占输出的目标采样格式。
///
/// 独占模式**不做**任何重采样或位深转换，声卡只接受原生格式，
/// 因此这里的参数必须与设备原生参数一致（`0` 表示"跟随设备"）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleFormat {
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 声道数（`0` 表示跟随设备原生值）。
    pub channels: u16,
    /// 每采样位深（bit，`0` 表示跟随设备原生值）。
    pub bits_per_sample: u16,
}
