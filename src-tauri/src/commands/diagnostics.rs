//! 诊断报告命令：把「解码 → DSP → 输出」各环节的真实可观测状态聚合成结构化数据。
//!
//! 与 `SignalChainPanel` 的纯前端状态展示不同，这里的数据优先来自播放引擎原子计数
//! 与 cpal 设备查询；无法确认的项目显式标 Unknown，绝不冒充 Bit-Perfect。

use cpal::traits::{DeviceTrait, HostTrait};
use serde::Serialize;

use crate::error::{AppError, AppResult};
use crate::player::engine::{
    LAST_DECODED_CHANNELS, LAST_DECODED_RATE, LAST_DECODED_RESAMPLED, LIMITER_CLIPPING,
    LIMITER_REDUCTION_BITS,
};
use crate::AppState;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedDiag {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: &'static str,
    pub resampled: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessingDiag {
    pub eq_enabled: bool,
    pub eq_bypass: bool,
    pub limiter_enabled: bool,
    pub limiter_reduction_db: f32,
    pub clipping: bool,
    pub replaygain_enabled: bool,
    pub crossfade_enabled: bool,
    pub crossfade_duration_ms: u64,
    pub crossfade_curve: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDiag {
    pub backend: &'static str,
    pub device_name: Option<String>,
    pub device_sample_rate: Option<u32>,
    pub device_channels: Option<u16>,
    pub device_sample_format: Option<String>,
    pub requested_sample_format: &'static str,
    pub shared_mixer: bool,
    pub bit_perfect: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryDiag {
    pub track_count: usize,
    pub sacd_cache_version: &'static str,
}

/// 性能档位与欠载近似观测（全平台）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceDiag {
    /// critical / low / medium / high
    pub tier: &'static str,
    pub tier_label: &'static str,
    /// 累计饥饿次数（回调间隔超阈值的次数，近似欠载）
    pub starvation_count: u64,
    /// 距上次饥饿的毫秒数（u64::MAX = 从未饥饿）
    pub last_starvation_ago_ms: u64,
    /// 观测窗口内最大回调间隔（微秒）
    pub max_call_gap_us: u64,
    /// 观测窗口内最低环形水位（样本数）
    pub min_ring_level: u64,
    /// 已学习到的曲目降级规则数（自适应预判）
    pub learned_rules: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsReport {
    pub generated_at: String,
    pub decoded: DecodedDiag,
    pub processing: ProcessingDiag,
    pub output: OutputDiag,
    pub library: LibraryDiag,
    pub performance: PerformanceDiag,
}

fn query_output_device() -> (Option<String>, Option<u32>, Option<u16>, Option<String>) {
    let device = match cpal::default_host().default_output_device() {
        Some(d) => d,
        None => return (None, None, None, None),
    };
    let name = device.name().ok();
    let cfg = device.default_output_config().ok();
    match cfg {
        Some(cfg) => (
            name,
            Some(cfg.sample_rate().0),
            Some(cfg.channels()),
            Some(format!("{:?}", cfg.sample_format())),
        ),
        None => (name, None, None, None),
    }
}

/// 聚合当前诊断快照。浏览器预览不经 Tauri，由前端自己构造同结构对象。
#[tauri::command]
pub async fn player_diagnostics(app: tauri::AppHandle) -> AppResult<DiagnosticsReport> {
    // 诊断涉及全表反序列化取曲目数 + 音频设备探测，都是重活，放阻塞线程池，
    // 不占 Tauri async runtime 工作线程。
    let (eq, limiter, replaygain, crossfade, track_count, device) =
        tauri::async_runtime::spawn_blocking(move || {
            use tauri::Manager;
            let state = app.state::<AppState>();
            // 分别短作用域读取 config / library，绝不同时持有两把锁：
            // library 侧存在 library→config 的加锁路径（歌词/收藏等），
            // 这里若 config→library 同时持锁即形成 AB-BA 死锁。
            let (eq, limiter, replaygain, crossfade) = {
                let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
                (
                    config.eq.clone(),
                    config.limiter.clone(),
                    config.replaygain.clone(),
                    config.crossfade.clone(),
                )
            };
            let track_count = {
                let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
                library.tracks().unwrap_or_else(|e| {
                    eprintln!("[diag] 读取曲目失败: {e}");
                    Vec::new()
                })
                .len()
            };
            let device = query_output_device();
            (eq, limiter, replaygain, crossfade, track_count, device)
        })
        .await
        .map_err(|e| AppError::Library(format!("诊断任务执行失败: {e}")))?;
    let (device_name, device_rate, device_channels, device_format) = device;
    let reduction_bits = LIMITER_REDUCTION_BITS.load(std::sync::atomic::Ordering::Relaxed);
    let reduction_db = f32::from_bits(reduction_bits);

    Ok(DiagnosticsReport {
        generated_at: chrono::Local::now().to_rfc3339(),
        decoded: DecodedDiag {
            sample_rate: LAST_DECODED_RATE.load(std::sync::atomic::Ordering::Relaxed),
            channels: LAST_DECODED_CHANNELS.load(std::sync::atomic::Ordering::Relaxed),
            sample_format: "s16le",
            resampled: LAST_DECODED_RESAMPLED.load(std::sync::atomic::Ordering::Relaxed),
        },
        processing: ProcessingDiag {
            eq_enabled: eq.enabled,
            eq_bypass: eq.bypass,
            limiter_enabled: limiter.enabled,
            limiter_reduction_db: reduction_db,
            clipping: LIMITER_CLIPPING.load(std::sync::atomic::Ordering::Relaxed),
            replaygain_enabled: replaygain.enabled,
            crossfade_enabled: crossfade.enabled,
            crossfade_duration_ms: crossfade.duration_ms,
            crossfade_curve: format!("{:?}", crossfade.curve),
        },
        output: OutputDiag {
            backend: "rodio/cpal",
            device_name,
            device_sample_rate: device_rate,
            device_channels,
            device_sample_format: device_format,
            requested_sample_format: "s16le",
            shared_mixer: true,
            bit_perfect: false,
        },
        library: LibraryDiag {
            track_count,
            sacd_cache_version: crate::library::sacd::SACD_CACHE_VERSION,
        },
        performance: {
            use crate::player::performance as perf;
            let tier = perf::current_tier();
            PerformanceDiag {
                tier: tier.as_str(),
                tier_label: tier.label(),
                starvation_count: perf::starvation_count(),
                last_starvation_ago_ms: perf::last_starvation_ago_ms(),
                max_call_gap_us: perf::max_call_gap_us(),
                min_ring_level: perf::min_ring_level(),
                learned_rules: crate::player::adaptive::rule_count(),
            }
        },
    })
}
