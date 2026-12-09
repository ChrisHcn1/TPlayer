//! CoreAudio hog 独占输出后端（macOS 占位实现）。
//!
//! Phase 3 将在此填入 `kAudioDevicePropertyHogMode` 的真实实现。
//! 当前阶段统一返回 `Err`，由调用方回退到共享模式，保证行为可预期。

use super::exclusive::SampleFormat;

/// CoreAudio hog 客户端句柄（占位）。
pub struct AudioClient;

/// 以 hog 模式独占 CoreAudio 输出设备（当前平台尚未实现）。
pub fn exclusive_init(_format: &SampleFormat) -> Result<AudioClient, String> {
    Err("unsupported".to_string())
}

/// 查询设备是否支持指定采样率的独占输出（当前平台尚未实现）。
pub fn is_sample_rate_supported(_rate: u32) -> bool {
    false
}

/// 本平台能否交付 DoP 直通（false = 不能，命令层据此把请求换算成 PCM）。
///
/// hog 模式尚未实现，共享输出会重采样并破坏 DoP 标记 → 如实返回 `false`。
pub fn dop_supported() -> bool {
    false
}
