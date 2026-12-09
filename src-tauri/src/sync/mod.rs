//! 实验室·无网同步（sync-resume）Rust 侧协议栈
//!
//! Phase 2 范围：UDP 发现、6 位码配对、X25519/HKDF/AES-GCM 加密 TCP 会话。
//! Phase 3 范围：加密会话内推送播放快照，接收端映射本地曲目并提示续播。
//! 运行时由 `config.lab.features["sync-resume"]` 门控，默认关闭。

pub mod crypto;
pub mod discovery;
pub mod identity;
pub mod peer;
pub mod protocol;
pub mod session;

pub use peer::{ConnectResultDto, ConnectionDto, PendingPairingDto, SyncManager};
pub use session::{PlaybackSnapshotDto, ResumeOfferDto};
