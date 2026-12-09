//! ALSA 独占输出后端（Unix 占位实现）。
//!
//! Phase 3 将在此填入 `snd_pcm_open` + `SND_PCM_EXCLUSIVE` 的真实实现。
//! 当前阶段统一返回 `Err`，由调用方回退到共享模式，保证行为可预期。

use super::exclusive::SampleFormat;

/// ALSA 独占客户端句柄（占位）。
pub struct AudioClient;

/// 以独占模式初始化 ALSA 输出（当前平台尚未实现）。
pub fn exclusive_init(_format: &SampleFormat) -> Result<AudioClient, String> {
    Err("unsupported".to_string())
}

/// 查询设备是否支持指定采样率的独占输出（当前平台尚未实现）。
pub fn is_sample_rate_supported(_rate: u32) -> bool {
    false
}

/// 本平台能否交付 DoP 直通（false = 不能，命令层据此把请求换算成 PCM）。
///
/// DoP 需要一条**不被系统重采样**的裸通路：ALSA 独占（`SND_PCM_EXCLUSIVE`）
/// 尚未实现（见本文件顶部），走 PulseAudio / PipeWire 共享输出时标记字节会被
/// 混音器破坏，因此这里必须如实返回 `false`，而不是让前端去试错。
/// 接通 `exclusive_init` + DoP 打包（`player/dsd.rs`）后改这里。
pub fn dop_supported() -> bool {
    false
}
