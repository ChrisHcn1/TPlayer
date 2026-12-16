//! 播放模块：引擎、状态机、事件

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

pub mod analyser;
#[cfg(windows)]
pub mod asio;
pub mod builtin;
pub mod context_stack;
pub mod decode_ring;
pub mod dsd;
pub mod engine;
pub mod exclusive;
pub mod exclusive_sink;
pub mod fade_gain;
pub mod handle;
pub mod adaptive;
pub mod auto_eq;
pub mod limiter;
pub mod net_guard;
pub mod output_mode;
pub mod output_status;
pub mod performance;
pub mod persist;
pub mod shuffle;
pub mod state;
pub mod trace;

// —— 独占输出（Exclusive Output）后端 ——
// 三选一：Windows 用 WASAPI（真实实现），macOS 用 CoreAudio hog（占位），
// 其它 Unix 用 ALSA（占位）。三者对外暴露同一组接口：
// `AudioClient` / `exclusive_init(&SampleFormat)` / `is_sample_rate_supported(u32)`
// / `dop_supported()`（能否交付 DoP，见 commands/player.rs 的 DSD 命令）。
#[cfg(unix)]
pub mod alsa_exclusive;
#[cfg(target_os = "macos")]
pub mod coreaudio_hog;
#[cfg(windows)]
pub(crate) mod wasapi_device;
#[cfg(windows)]
pub mod wasapi_exclusive;
#[cfg(windows)]
pub(crate) mod wasapi_format;

/// 当前平台的独占输出后端（按目标平台分派）。
#[cfg(all(unix, not(target_os = "macos")))]
pub use self::alsa_exclusive as platform_backend;
#[cfg(target_os = "macos")]
pub use self::coreaudio_hog as platform_backend;
#[cfg(windows)]
pub use self::wasapi_exclusive as platform_backend;

// 进程内 ffmpeg 解码：启用 `ffmpeg-decode` feature 时编译（默认关闭，保留轻量 symphonia）。
// 桌面（Windows/Linux/macOS）与 Android 均可用。桌面端配合自编译 ffmpeg 库做播放测试时，
// 引擎路由改走本模块 FfmpegSource（进程内调用 libav*），**屏蔽外部 ffmpeg/ffprobe CLI 调用**
// （spawn_ffmpeg_decoder / resolve_ffmpeg / probe_* 等 CLI 代码完整保留、仅不被走）。
#[cfg(feature = "ffmpeg-decode")]
pub mod ffmpeg_decoder;

/// 注册表中发现的 ASIO 驱动（名称 / CLSID / 位数 / 是否当前进程可加载）。
/// 非 Windows 平台命令返回空数组，因此类型本身需始终可编译。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AsioDriverInfo {
    pub name: String,
    pub clsid: String,
    pub bits: u32,
    pub loadable: bool,
}

pub use engine::{spawn_engine, EngineCapabilities, EngineHandle};
pub use exclusive::SampleFormat;
pub use handle::{spawn_progress_clock, PlayerHandle};
pub use output_mode::{DsdMode, OutputMode, OUTPUT_MODE_CHANGED_EVENT};
pub use persist::PersistedPlayback;
pub use state::{
    PlayContext, PlayContextSource, PlayMode, PlaybackEvent, PlaybackSnapshot, PlaybackStatus,
};

/// 播放器域配置文件名（位于 appDataDir 下）
pub const PLAYER_CONFIG_FILE_NAME: &str = "player_config.json";

/// 播放器域配置
///
/// 为什么与 `AppConfig`（config.json）分开持久化：
/// `settings_save` 对应用配置是**整体替换**语义（`commands/settings.rs` 里
/// `*current = next`），前端没有携带的字段会在每次保存设置时回落默认值。
/// 若把音频输出模式塞进 `AppConfig`，用户每存一次设置就会把独占模式冲回共享。
/// 独立成文件后，输出模式只由播放器域的命令读写，与设置保存链路完全解耦。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlayerConfig {
    /// 音频输出模式（默认共享；独占由对应平台后端支持，失败自动回退）
    pub output_mode: OutputMode,
    /// DSD 输出模式（用户请求值；实际生效值由 `DsdMode::effective` 按平台能力换算）
    pub dsd_mode: DsdMode,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            output_mode: OutputMode::default(),
            dsd_mode: DsdMode::default(),
        }
    }
}

impl PlayerConfig {
    /// 读取播放器配置。
    ///
    /// 文件缺失（首次启动）→ 默认值；内容损坏 → 先备份为 `player_config.json.bak`
    /// 再回落默认值，避免半写入 / 截断的配置被静默当作空配置。
    pub fn load(path: &PathBuf) -> Self {
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(_) => return Self::default(),
        };
        match serde_json::from_str::<PlayerConfig>(&content) {
            Ok(cfg) => cfg,
            Err(_) => {
                let backup = path.with_extension("json.bak");
                let _ = std::fs::copy(path, &backup);
                Self::default()
            }
        }
    }

    /// 原子写入：先写同目录临时文件，再 rename 覆盖目标，避免进程中断留下半截 JSON。
    pub fn save(&self, path: &PathBuf) -> AppResult<()> {
        let parent = path
            .parent()
            .ok_or_else(|| AppError::Config("播放器配置文件路径无父目录".to_string()))?;
        std::fs::create_dir_all(parent)
            .map_err(|e| AppError::Config(format!("创建播放器配置目录失败: {}", e)))?;

        let json = serde_json::to_string_pretty(self)
            .map_err(|e| AppError::Config(format!("序列化播放器配置失败: {}", e)))?;

        // 临时文件与目标同目录，保证 rename 是原子操作（跨盘符 rename 不保证原子）。
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &json)
            .map_err(|e| AppError::Config(format!("写入播放器配置临时文件失败: {}", e)))?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            AppError::Config(format!("替换 player_config.json 失败: {}", e))
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("tplayer-player-cfg-{}-{}", tag, std::process::id()))
    }

    /// 落盘 → 读取往返：输出模式与 DSD 模式保持不变。
    #[test]
    fn save_then_load_roundtrip_preserves_output_mode() {
        let path = temp_path("rt").join("player_config.json");
        let cfg = PlayerConfig {
            output_mode: OutputMode::Exclusive,
            dsd_mode: DsdMode::Dop,
        };
        cfg.save(&path).expect("保存应成功");

        let loaded = PlayerConfig::load(&path);
        assert_eq!(loaded.output_mode, OutputMode::Exclusive);
        assert!(loaded.output_mode.is_exclusive());
        assert_eq!(loaded.dsd_mode, DsdMode::Dop);

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// 旧版 player_config.json 没有 dsdMode 字段：serde(default) 必须回落 PCM 而非报错。
    #[test]
    fn load_legacy_config_without_dsd_mode() {
        let dir = temp_path("legacy");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("player_config.json");
        std::fs::write(&path, r#"{"outputMode":"exclusive"}"#).unwrap();

        let loaded = PlayerConfig::load(&path);
        assert_eq!(loaded.output_mode, OutputMode::Exclusive);
        assert_eq!(loaded.dsd_mode, DsdMode::Pcm);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 边界：文件不存在时回落默认（共享模式）。
    #[test]
    fn load_missing_file_falls_back_to_default() {
        let path = temp_path("none").join("player_config.json");
        let _ = std::fs::remove_file(&path);
        let loaded = PlayerConfig::load(&path);
        assert_eq!(loaded.output_mode, OutputMode::Shared);
    }

    /// 边界：损坏 JSON 回落默认且不 panic。
    #[test]
    fn load_corrupted_file_falls_back_to_default() {
        let dir = temp_path("bad");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("player_config.json");
        std::fs::write(&path, "{ not valid json").unwrap();

        let loaded = PlayerConfig::load(&path);
        assert_eq!(loaded.output_mode, OutputMode::Shared);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
