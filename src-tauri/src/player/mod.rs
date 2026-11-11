//! 播放模块：引擎、状态机、事件

pub mod analyser;
pub mod builtin;
pub mod decode_ring;
pub mod engine;
pub mod handle;
pub mod persist;
pub mod state;

// 进程内 ffmpeg 解码：启用 `ffmpeg-decode` feature 时编译（默认关闭，保留轻量 symphonia）。
// 桌面（Windows/Linux/macOS）与 Android 均可用。桌面端配合自编译 ffmpeg 库做播放测试时，
// 引擎路由改走本模块 FfmpegSource（进程内调用 libav*），**屏蔽外部 ffmpeg/ffprobe CLI 调用**
// （spawn_ffmpeg_decoder / resolve_ffmpeg / probe_* 等 CLI 代码完整保留、仅不被走）。
#[cfg(feature = "ffmpeg-decode")]
pub mod ffmpeg_decoder;

pub use engine::{spawn_engine, EngineCapabilities, EngineHandle};
pub use handle::{spawn_progress_clock, PlayerHandle};
pub use persist::PersistedPlayback;
pub use state::{
    PlayContext, PlayContextSource, PlayMode, PlaybackEvent, PlaybackSnapshot, PlaybackStatus,
};
