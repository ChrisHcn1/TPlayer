//! 输出链路状态（供前端「信号链 / 设置页」读取）。
//!
//! 引擎每次装载播放链路后写入实际生效参数；前端通过命令读取，用于：
//!  - 设置页展示独占是否真正生效（而非仅保存了开关）；
//!  - 信号链面板展示 Bit-Perfect 判定与原因。
//!
//! 用全局 `Mutex` 而非引擎回执通道：状态是**只读快照**，且前端可能在引擎线程
//! 忙碌（解码/重采样）时拉取，回执通道会阻塞 UI。写入频率仅为每曲一次。

use std::sync::Mutex;

use serde::Serialize;

use super::output_mode::OutputMode;

/// 输出链路快照。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputStatus {
    /// 用户请求的输出模式
    pub requested_mode: String,
    /// 实际生效的输出模式（独占失败回退时为 shared）
    pub active_mode: String,
    /// 实际生效采样率（共享模式为设备混音率）
    pub sample_rate: u32,
    /// 实际生效位深
    pub bits_per_sample: u16,
    /// 实际生效声道数
    pub channels: u16,
    /// 是否达成 Bit-Perfect（独占 + 无 DSP + 采样率一致 + 音量 1.0）
    pub bit_perfect: bool,
    /// 未达成 Bit-Perfect 的原因（达成时为空）
    pub reason: String,
    /// 独占端已写入设备的帧数（诊断用：持续为 0 表示渲染线程没有真正输出）
    pub frames_written: u64,
    /// 当前平台的输出链路能否交付 DoP（设置页据此**禁用** DSD 开关并说明原因，
    /// 而不是让用户点下去才发现不支持）。由 `platform_backend::dop_supported()` 运行期探测。
    #[serde(rename = "dsdSupported")]
    pub dsd_supported: bool,
    /// 实际输出设备 / 驱动名（ASIO 驱动名；WASAPI / 共享输出为空）。
    pub device: String,
    /// 源 DSD 采样率（DSF/DFF 的 1-bit 速率，0 表示 PCM 源）。
    pub dsd_rate: u32,
    /// 当前是否以 DoP 直通输出（WASAPI 独占 24-bit 容器 / ASIO 直通）。
    pub dop: bool,
}

impl Default for OutputStatus {
    fn default() -> Self {
        Self {
            requested_mode: OutputMode::Shared.as_str().to_string(),
            active_mode: OutputMode::Shared.as_str().to_string(),
            sample_rate: 0,
            bits_per_sample: 0,
            channels: 0,
            bit_perfect: false,
            reason: "尚未开始播放".to_string(),
            frames_written: 0,
            dsd_supported: super::platform_backend::dop_supported(),
            device: String::new(),
            dsd_rate: 0,
            dop: false,
        }
    }
}

static STATUS: Mutex<Option<OutputStatus>> = Mutex::new(None);

/// 写入最新状态（引擎线程调用）。
pub fn set(status: OutputStatus) {
    if let Ok(mut guard) = STATUS.lock() {
        *guard = Some(status);
    }
}

/// 读取最新状态；从未播放过时返回默认值。
///
/// 独占端是异步渲染线程，打开成功不代表能出声（例如设备被其它独占程序占用、
/// 或缓冲长期拿不到空间）。这里把渲染线程记录的错误合并进状态，设置页每 2s
/// 轮询即可看到真实原因，而不是一直显示"独占已生效"却没声音。
pub fn get() -> OutputStatus {
    let mut status = STATUS
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_default();
    if status.active_mode == OutputMode::Exclusive.as_str() {
        status.frames_written = super::exclusive_sink::frames_written();
        if let Some(err) = super::exclusive_sink::last_error() {
            status.bit_perfect = false;
            status.reason = format!("独占渲染异常：{err}");
        }
    }
    status
}
