//! 曲库模块：模型、SQLite 存储、增量扫描

// CUE 分轨解析：Release 与开发构建均编译。分轨功能已可用，
// 扫描 / 拖拽 / 播放全链路支持（与 SACD ISO 分轨一致）。
pub mod cue;
pub mod db;
pub mod duplicates;
pub mod history;
pub mod identity;
/// 标签文本编码修复（ID3v1 / ID3v2.3 的 GBK 中文被 lofty Latin-1 化）
pub mod encoding;
pub mod filename;
/// 支持格式的唯一权威定义（扫描索引白名单 + 内置播放白名单，同源防错位）
pub mod formats;
pub mod models;
pub mod persist;
/// 播放次数统计（多端续播阶段 1）：四元组 DTO + 确定性合并/排序纯函数
pub mod playback_stats;
pub mod scan;
// Linux 扫描平台适配（NTFS 分区路径/编码/权限）：仅 Linux 目标编译，
// Windows 构建完全不包含本模块及其依赖。
#[cfg(target_os = "linux")]
pub mod scan_linux;
// Android 系统目录访问（SAF）插件桥接：仅 Android 目标编译。
#[cfg(target_os = "android")]
pub mod saf;
// Android 系统栏占位查询（状态栏 / 手势条避让）：仅 Android 目标编译。
#[cfg(target_os = "android")]
pub mod insets;
pub mod store;
pub mod verify;

pub mod sacd;

pub use models::{Album, Artist, LibraryStats, Playlist, RecentEntry, ScanProgress, ScanStage, Track};
pub use scan::{scan_directory, ScanResult};
pub use store::LibraryStore;
pub use cue::parse_cue;
