//! 播放状态模型（与前端 src/types/player.ts 一一对应）

use serde::{Deserialize, Serialize};

/// 播放状态机状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackStatus {
    Idle,
    Loading,
    Playing,
    Paused,
    Stopped,
    Error,
}

impl PlaybackStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Loading => "loading",
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::Error => "error",
        }
    }
}

/// 播放模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlayMode {
    Order,
    RepeatAll,
    RepeatOne,
    Shuffle,
}

/// 播放上下文：决定"下一首"的语义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayContext {
    /// 上下文类型
    pub source: PlayContextSource,
    /// 上下文标识（专辑 ID / 歌单 ID 等，library 与 search 为 null）
    #[serde(rename = "sourceId")]
    pub source_id: Option<String>,
    /// 上下文曲目 ID 有序列表（本地可播曲目）
    #[serde(rename = "trackIds")]
    pub track_ids: Vec<String>,
    /// 同步续播：当前设备上不存在、但需保留以便回到原设备继续播放的曲目 canonical_id 占位列表
    #[serde(rename = "remoteOnly", default)]
    pub remote_only: Vec<String>,
    /// 同步续播：双方设备均已播放过的曲目 id 集合（播放时跳过但保留）
    #[serde(rename = "played", default)]
    pub played: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayContextSource {
    Library,
    Album,
    Artist,
    Playlist,
    Search,
    /// 跨设备交接生成的临时上下文（无网同步续播）
    Custom,
}

impl PlayContext {
    /// 播放上下文的稳定标识，用于冷却作用域隔离与上下文栈。
    pub fn context_key(&self) -> String {
        match self.source {
            PlayContextSource::Library => "library:__all__".to_string(),
            PlayContextSource::Album => {
                format!("album:{}", self.source_id.clone().unwrap_or_default())
            }
            PlayContextSource::Artist => {
                format!("artist:{}", self.source_id.clone().unwrap_or_default())
            }
            PlayContextSource::Playlist => {
                format!("playlist:{}", self.source_id.clone().unwrap_or_default())
            }
            PlayContextSource::Search => {
                format!("search:{}", self.source_id.clone().unwrap_or_default())
            }
            PlayContextSource::Custom => {
                format!("sync:{}", self.source_id.clone().unwrap_or_default())
            }
        }
    }
}

/// 播放快照（后端为唯一真相源，前端只读）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybackSnapshot {
    pub status: PlaybackStatus,
    /// 当前曲目 ID
    #[serde(rename = "trackId")]
    pub track_id: Option<String>,
    /// 当前播放位置（毫秒）
    #[serde(rename = "positionMs")]
    pub position_ms: u64,
    /// 总时长（毫秒，未知为 0）
    #[serde(rename = "durationMs")]
    pub duration_ms: u64,
    /// 音量 0.0 ~ 1.0
    pub volume: f32,
    pub muted: bool,
    /// 播放倍速（1.0 = 原速；有效区间 0.25 ~ 4.0）
    pub rate: f32,
    pub mode: PlayMode,
    /// 播放错误信息
    pub error: Option<String>,
    /// 播放错误码（供前端按码分支处理，如 DEPENDENCY_MISSING 触发安装引导）
    #[serde(rename = "errorCode", default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

impl Default for PlaybackSnapshot {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Idle,
            track_id: None,
            position_ms: 0,
            duration_ms: 0,
            volume: 1.0,
            muted: false,
            rate: 1.0,
            mode: PlayMode::Order,
            error: None,
            error_code: None,
        }
    }
}

/// 睡眠定时器查询结果（player_sleep_timer_status 返回）
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SleepTimerStatus {
    pub active: bool,
    #[serde(rename = "waitTrackEnd")]
    pub wait_track_end: bool,
    #[serde(rename = "endsAtMs")]
    pub ends_at_ms: Option<u64>,
}

impl Default for SleepTimerStatus {
    fn default() -> Self {
        Self {
            active: false,
            wait_track_end: false,
            ends_at_ms: None,
        }
    }
}

/// 播放事件（后端 -> 前端推送）
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "lowercase")]
pub enum PlaybackEvent {
    Status {
        status: PlaybackStatus,
    },
    Track {
        #[serde(rename = "trackId")]
        track_id: String,
        #[serde(rename = "durationMs")]
        duration_ms: u64,
    },
    Progress {
        #[serde(rename = "positionMs")]
        position_ms: u64,
    },
    Volume {
        volume: f32,
        muted: bool,
    },
    Mode {
        mode: PlayMode,
    },
    /// 播放倍速变更（1.0 = 原速）
    Rate {
        rate: f32,
    },
    Ended {
        #[serde(rename = "trackId")]
        track_id: String,
    },
    /// 睡眠定时器状态变更（设置 / 到期触发 / 取消）
    SleepTimer {
        active: bool,
        #[serde(rename = "waitTrackEnd")]
        wait_track_end: bool,
        /// 到期时刻（Unix epoch 毫秒）；"播完当前曲目"已到期等待时为 None
        #[serde(rename = "endsAtMs")]
        ends_at_ms: Option<u64>,
    },
    /// 播放队列变更（队列项移除等），payload 为最新播放上下文
    Queue {
        context: PlayContext,
    },
    Error {
        message: String,
        #[serde(rename = "trackId")]
        track_id: Option<String>,
    },
}
