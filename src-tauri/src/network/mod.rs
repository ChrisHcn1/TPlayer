//! 实验室·网络 NAS 支持（UPnP/DLNA + SMB2）。
//!
//! 整个模块由 Cargo feature `lab-network` 控制编译（默认编入正式包），
//! 运行时由 `config.lab` 的 `lab-network` 开关决定是否允许调用。提供：
//!   - SSDP M-SEARCH 发现局域网 DLNA 媒体服务器（miniDLNA / Jellyfin / Emby /
//!     Windows Media Player / Fritz!Box 等）
//!   - UPnP ContentDirectory SOAP Browse / Search
//!   - SMB2/3 share 枚举 + 目录列表（纯 Rust 无 FFI，Android 可用）
//!   - SMB 文件读取 → 缓存为本地临时文件后喂给 Rust 播放引擎
//!
//! 隔离约束：
//!   - 不与 library.rs / scan.rs / engine.rs 耦合，所有入口从 commands/network.rs 进来
//!   - feature 关闭时整个模块被编译器剔除，用于纯逻辑编译场景

pub mod dlna_content;
pub mod smb;
pub mod ssdp;
pub mod webdav;

use serde::{Deserialize, Serialize};

/// 网络模块统一错误（ssdp / dlna / smb 各自原始错误收敛于此）
#[derive(Debug, Clone)]
pub enum Error {
    Http(String),
    Smb(String),
    Dlna(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(s) => write!(f, "HTTP: {s}"),
            Self::Smb(s) => write!(f, "SMB: {s}"),
            Self::Dlna(s) => write!(f, "DLNA: {s}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// 统一返回的媒体源条目（SMB 文件系统 / DLNA Browse 结果同构化）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaNode {
    /// 统一资源标识：DLNA 用 `upnp://<uuid>/<object_id>`，SMB 用 `smb://server/share/path`
    pub uri: String,
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub duration_ms: u64,
    /// mime 类型（SMB 从扩展名猜，DLNA 从 res@protocolInfo 解析）
    #[serde(default)]
    pub mime: String,
    /// 源协议："upnp" / "smb" / "webdav"
    pub source: String,
    pub browsable: bool,
    /// DLNA 播放用的 HTTP URL（SMB 直接读文件不走 HTTP）
    #[serde(default)]
    pub stream_url: Option<String>,
    /// SMB share 名（DLNA 为空）
    #[serde(default)]
    pub share: Option<String>,
    /// share 相对路径；DLNA 为 object id
    #[serde(default)]
    pub path: Option<String>,
}

/// 发现到的媒体服务器（DLNA / SMB host 统一抽象）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaServer {
    pub id: String,
    pub name: String,
    pub source: String, // "upnp" / "smb"
    pub host: String,   // IP 或主机名
    #[serde(default)]
    pub port: u16,
    /// UPnP 用：设备描述 URL（SSDP location，用于读取 friendlyName / controlURL）
    #[serde(default)]
    pub description_url: Option<String>,
    /// UPnP 用：ContentDirectory 服务控制 URL（后续 Browse 需要）
    #[serde(default)]
    pub control_url: Option<String>,
    #[serde(default)]
    pub uuid: Option<String>,
}
