//! 播放模块：引擎、状态机、事件

pub mod analyser;
pub mod builtin;
pub mod decode_ring;
pub mod engine;
pub mod handle;
pub mod persist;
pub mod state;

// 进程内 ffmpeg 解码：仅 Android + `ffmpeg-decode` feature 时启用（默认关闭，保留轻量 symphonia）。
#[cfg(all(target_os = "android", feature = "ffmpeg-decode"))]
pub mod ffmpeg_decoder;

pub use engine::{spawn_engine, EngineCapabilities, EngineHandle};
pub use handle::{spawn_progress_clock, PlayerHandle};
pub use persist::PersistedPlayback;
pub use state::{
    PlayContext, PlayContextSource, PlayMode, PlaybackEvent, PlaybackSnapshot, PlaybackStatus,
};
