//! 无网同步 Phase 3：播放快照与续播提议的数据模型。
//!
//! 业务消息不新增外层 `FrameKind`，而是作为加密帧 payload 的首字节内层类型，
//! 旧版本对端解密后会把未知内层类型静默忽略，不会因协议升级断连。

use serde::{Deserialize, Serialize};

/// 内层应用消息：播放快照。数值刻意避开外层 FrameKind 的 1~6。
pub const APP_PLAYBACK_SNAPSHOT: u8 = 7;

/// 播放次数四元组的传输形态（不含 canonical_id，DTO 本身已携带身份）。
/// 接收端用 `merge_playback_stats` 把远端 stats 合并到本地 `track_playback_stats` 表。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackStatsDto {
    pub played_count: i64,
    pub skip_count: i64,
    pub updated_at: i64,
}

/// 由本机设备 ID + 发送时刻组成的提议 ID，接收端用它去重。
pub fn playback_offer_id(device_id: &str, sent_at: i64) -> String {
    format!("{device_id}:{sent_at}")
}

/// 交接窗口中的一首曲目（只携带跨设备可识别的身份，不含路径）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffTrackDto {
    pub canonical_id: String,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub album: String,
    pub duration_ms: u64,
    /// 多策略身份键（标题 / 专辑+音轨号 / 时长桶变体），用于 CUE / SACD 跨设备匹配。
    /// 旧版对端忽略该字段，仍按 `canonical_id` 匹配。
    #[serde(default)]
    pub identity_keys: Vec<String>,
    /// 播放次数四元组：旧版对端不携带此字段，反序列化为 None，不影响接管匹配。
    #[serde(default)]
    pub stats: Option<PlaybackStatsDto>,
}

/// 加密链路上传输的当前播放状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackSnapshotDto {
    pub offer_id: String,
    pub device_id: String,
    pub device_name: String,
    pub canonical_id: String,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub album: String,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub status: String,
    pub sent_at: i64,
    /// 当前播放模式（order / repeat-all / repeat-one / shuffle）
    #[serde(default)]
    pub play_mode: String,
    /// 交接窗口：当前曲目之后最多 20 首（目标设备当前曲目缺失时按序接管）
    #[serde(default)]
    pub upcoming: Vec<HandoffTrackDto>,
    /// 当前曲目的多策略身份键（见 `HandoffTrackDto::identity_keys`）
    #[serde(default)]
    pub identity_keys: Vec<String>,
    /// 已播放曲目 canonical_id 列表（用于合并时标记已播放）
    #[serde(default)]
    pub played: Vec<String>,
    /// 当前曲目的播放次数四元组（旧版对端不携带，反序列化为 None）。
    #[serde(default)]
    pub stats: Option<PlaybackStatsDto>,
}

/// 接收端生成、供前端弹窗与确认命令使用的续播提议。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeOfferDto {
    pub offer_id: String,
    pub peer_id: String,
    pub peer_name: String,
    pub canonical_id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub status: String,
    pub sent_at: i64,
    pub play_mode: String,
    pub upcoming: Vec<HandoffTrackDto>,
    /// 当前曲目的多策略身份键：接收端依次尝试，解决 CUE / SACD 标题差异
    #[serde(default)]
    pub identity_keys: Vec<String>,
    /// 已播放曲目 canonical_id 列表
    #[serde(default)]
    pub played: Vec<String>,
    /// 当前曲目的播放次数四元组（旧版对端不携带，反序列化为 None）。
    #[serde(default)]
    pub stats: Option<PlaybackStatsDto>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_snapshot_roundtrip_keeps_canonical_id() {
        let dto = PlaybackSnapshotDto {
            offer_id: "device:1".into(),
            device_id: "device".into(),
            device_name: "Phone".into(),
            canonical_id: "canonical-1".into(),
            title: "Track".into(),
            artists: vec!["Artist".into()],
            album: "Album".into(),
            position_ms: 120_000,
            duration_ms: 240_000,
            status: "playing".into(),
            sent_at: 1,
            play_mode: "order".into(),
            upcoming: vec![HandoffTrackDto {
                canonical_id: "canonical-2".into(),
                title: "Next".into(),
                artists: vec![],
                album: String::new(),
                duration_ms: 180_000,
                identity_keys: vec!["full10:abc".into()],
                stats: None,
            }],
            identity_keys: vec!["full:def".into()],
            played: vec![],
            stats: None,
        };
        let bytes = serde_json::to_vec(&dto).expect("encode snapshot");
        let decoded: PlaybackSnapshotDto = serde_json::from_slice(&bytes).expect("decode snapshot");
        assert_eq!(decoded.canonical_id, "canonical-1");
        assert_eq!(decoded.offer_id, "device:1");
        assert_eq!(decoded.position_ms, 120_000);
        assert_eq!(decoded.upcoming.len(), 1);
        assert_eq!(decoded.upcoming[0].canonical_id, "canonical-2");
    }
}
