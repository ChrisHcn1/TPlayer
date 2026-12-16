//! 实验室·无网同步 Phase 2：Tauri 命令层
//!
//! 与 `sync_resume.rs` 共用 `lab.features["sync-resume"]` 运行时门控；
//! 关闭时所有命令直接失败，不启动 UDP / TCP 监听，也不产生任何局域网流量。
//! Phase 2 暴露设备发现、配对与加密连接；Phase 3 暴露播放快照推送与续播接管。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager, State};

use crate::error::{AppError, AppResult};
use crate::library::identity::{canonical_id_from_track, identity_keys_from_track};
use crate::library::playback_stats::PlaybackStats;
use crate::library::store::{SyncPairingRecord, SyncPeerRecord};
use crate::player::state::{PlayContext, PlayContextSource, PlayMode, PlaybackStatus};
use crate::player::trace;
use crate::sync::discovery::{self, DiscoveredPeer};
use crate::sync::identity::DeviceIdentityDto;
use crate::sync::session::{
    playback_offer_id, HandoffTrackDto, PlaybackSnapshotDto, PlaybackStatsDto, ResumeOfferDto,
};
use crate::sync::{ConnectResultDto, ConnectionDto, PendingPairingDto, SyncManager};
use crate::AppState;

use super::sync_resume::LAB_ID;

/// 交接窗口上限：当前曲目之后携带的候选曲目数。
/// 10~20 首足以覆盖"对端当前曲目缺失"的场景，又不会让快照帧过大。
const HANDOFF_WINDOW_LIMIT: usize = 20;

/// 播放历史保留天数：只统计最近 N 天内已收口的播放事件作为已播放集合。
const PLAYED_RETENTION_DAYS: i64 = 30;

fn play_mode_str(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::Order => "order",
        PlayMode::RepeatAll => "repeat-all",
        PlayMode::RepeatOne => "repeat-one",
        PlayMode::Shuffle => "shuffle",
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncOverviewDto {
    pub identity: DeviceIdentityDto,
    pub discovery_running: bool,
    pub listener_running: bool,
    pub peers: Vec<DiscoveredPeer>,
    pub connections: Vec<ConnectionDto>,
    pub pending_pairings: Vec<PendingPairingDto>,
    /// 已收到但用户尚未处理的续播提议（轻提示被忽略后仍可从设备面板接管）。
    pub offers: Vec<ResumeOfferDto>,
}

fn ensure_enabled(state: &AppState) -> AppResult<()> {
    let enabled = state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lab
        .is_enabled(LAB_ID);
    if enabled {
        Ok(())
    } else {
        Err(AppError::Sync("sync-resume 实验功能未启用".to_string()))
    }
}

fn overview(state: &AppState) -> SyncOverviewDto {
    SyncOverviewDto {
        identity: state.sync.identity_dto(),
        discovery_running: state.sync.is_discovery_running(),
        listener_running: state.sync.is_listener_running(),
        peers: state.sync.discovered_peers(),
        connections: state.sync.connections(),
        pending_pairings: state.sync.pending_pairings(),
        offers: state.sync.pending_offers(),
    }
}

/// 启动同步所需的三条常驻链路：发现（UDP 广播）、监听（TCP 入站）、已配对重连。
///
/// 已配对设备要灌进握手白名单，否则对方重启后直连会被当作首次配对要求 SAS。
async fn start_stack(state: &AppState) -> AppResult<()> {
    // 已配对设备先灌入握手白名单，对方重启后直连不会被当作首次配对要求 SAS。
    let pairings = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.sync_pairings()?
    };
    state.sync.restore_pairings(&pairings);
    state.sync.start_discovery().await?;
    state.sync.start_listener().await?;
    // 对已配对设备的记忆地址发起非阻塞单播探测：UDP 广播在热点/移动数据
    // 共享或 AP 隔离网络下常被丢弃，单播直连可快速把已配对对端拉入发现表，
    // 随后 reconnect 循环自动建立会话（类蓝牙自动回连）。探测失败不阻塞启动。
    let peers = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.sync_peers()?
    };
    let manager = state.sync.clone();
    tokio::spawn(async move {
        let mut probes = Vec::new();
        for record in peers {
            if record.address.is_empty() {
                continue;
            }
            let host = format!("{}:{}", record.address, record.tcp_port);
            let mgr = manager.clone();
            probes.push(tokio::spawn(async move {
                let _ = mgr.probe_peer(&host).await;
            }));
        }
        // 并发等所有探测结束（单个探测 5s 超时，不串行叠加）。
        for probe in probes {
            let _ = probe.await;
        }
    });
    Ok(())
}

/// 功能已开启时静默拉起同步链路（应用启动、开关切换时调用）。
///
/// 失败不阻断启动：端口被占用 / 无可用网卡只影响同步，不该让播放器打不开。
/// 之所以必须自动拉起而非等用户进实验室点「开启发现」：重启后两端都不会
/// 广播，既发现不到彼此，手动填 IP 也收不到 ack（ack 由发现循环回应）。
pub async fn sync_autostart(app: AppHandle) {
    let state = app.state::<AppState>();
    let enabled = {
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        config.lab.is_enabled(LAB_ID)
    };
    if !enabled {
        return;
    }
    if let Err(error) = start_stack(&state).await {
        eprintln!("[sync] 自动启动发现/监听失败: {error}");
    }
}

fn manager(state: &AppState) -> &SyncManager {
    &state.sync
}

#[tauri::command]
pub fn sync_identity(state: State<'_, AppState>) -> AppResult<DeviceIdentityDto> {
    ensure_enabled(&state)?;
    Ok(state.sync.identity_dto())
}

#[tauri::command]
pub fn sync_local_ip() -> Option<String> {
    discovery::local_ipv4().map(|ip| ip.to_string())
}

#[tauri::command]
pub async fn sync_discovery_start(state: State<'_, AppState>) -> AppResult<SyncOverviewDto> {
    ensure_enabled(&state)?;
    start_stack(&state).await?;
    Ok(overview(&state))
}

#[tauri::command]
pub fn sync_discovery_stop(state: State<'_, AppState>) -> AppResult<SyncOverviewDto> {
    ensure_enabled(&state)?;
    state.sync.stop_discovery();
    state.sync.stop_listener();
    Ok(overview(&state))
}

/// 单播探测对端 IP（广播被发现网络阻断时的兜底）。
#[tauri::command]
pub async fn sync_probe_peer(
    state: State<'_, AppState>,
    host: String,
) -> AppResult<DiscoveredPeer> {
    ensure_enabled(&state)?;
    manager(&state).probe_peer(&host).await
}

#[tauri::command]
pub fn sync_peers(state: State<'_, AppState>) -> AppResult<Vec<DiscoveredPeer>> {
    ensure_enabled(&state)?;
    Ok(state.sync.discovered_peers())
}

#[tauri::command]
pub fn sync_known_peers(state: State<'_, AppState>) -> AppResult<Vec<SyncPeerRecord>> {
    ensure_enabled(&state)?;
    let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    library.sync_peers()
}

#[tauri::command]
pub async fn sync_connect(
    state: State<'_, AppState>,
    peer_id: String,
) -> AppResult<ConnectResultDto> {
    ensure_enabled(&state)?;
    let mut result = manager(&state).connect_peer(&peer_id).await?;
    // 发起方自动确认：用户点「连接」已表达配对意图，不再要求手输 6 位码；
    // 对方设备会在弹窗中展示同一配对码，点「确认」即完成（单端确认体验）。
    if let (Some(pairing_id), Some(sas)) = (result.pairing_id.clone(), result.sas.clone()) {
        let record = state.sync.confirm_pairing(&pairing_id, &sas)?;
        {
            let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library.sync_save_pairing(&record)?;
        }
        result.status = "waiting_peer".to_string();
        result.pairing_id = None;
        result.sas = None;
    }
    let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(peer) = state
        .sync
        .discovered_peers()
        .into_iter()
        .find(|p| p.device_id == peer_id)
    {
        let _ = library.sync_save_peer(&SyncPeerRecord {
            device_id: peer.device_id,
            name: peer.name,
            public_key: peer.public_key,
            tcp_port: peer.tcp_port,
            last_seen: peer.last_seen,
            address: peer.address.ip().to_string(),
        });
    }
    Ok(result)
}

#[tauri::command]
pub fn sync_pending_pairings(state: State<'_, AppState>) -> AppResult<Vec<PendingPairingDto>> {
    ensure_enabled(&state)?;
    Ok(state.sync.pending_pairings())
}

#[tauri::command]
pub fn sync_pair_confirm(
    state: State<'_, AppState>,
    pairing_id: String,
    sas: String,
) -> AppResult<SyncPairingRecord> {
    ensure_enabled(&state)?;
    let record = state.sync.confirm_pairing(&pairing_id, &sas)?;
    let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    library.sync_save_pairing(&record)?;
    Ok(record)
}

#[tauri::command]
pub fn sync_pairings(state: State<'_, AppState>) -> AppResult<Vec<SyncPairingRecord>> {
    ensure_enabled(&state)?;
    let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    library.sync_pairings()
}

#[tauri::command]
pub fn sync_connections(state: State<'_, AppState>) -> AppResult<Vec<ConnectionDto>> {
    ensure_enabled(&state)?;
    Ok(state.sync.connections())
}

#[tauri::command]
pub fn sync_disconnect(state: State<'_, AppState>, peer_id: String) -> AppResult<()> {
    ensure_enabled(&state)?;
    state.sync.disconnect_peer(&peer_id);
    Ok(())
}

#[tauri::command]
pub fn sync_forget_pairing(state: State<'_, AppState>, peer_id: String) -> AppResult<()> {
    ensure_enabled(&state)?;
    {
        let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.sync_remove_pairing(&peer_id)?;
    }
    state.sync.forget_pairing(&peer_id);
    Ok(())
}

#[tauri::command]
pub fn sync_overview(state: State<'_, AppState>) -> AppResult<SyncOverviewDto> {
    ensure_enabled(&state)?;
    Ok(overview(&state))
}

/// 把本机当前播放状态推送给所有已配对且在线的设备。
/// 空闲 / 无曲目 / 无 canonical_id 时静默返回 0，不产生网络帧。
#[tauri::command]
pub async fn sync_publish_playback_snapshot(app: AppHandle) -> AppResult<usize> {
    {
        let state = app.state::<AppState>();
        ensure_enabled(&state)?;
    }
    let task_app = app.clone();
    let snapshot: Option<PlaybackSnapshotDto> =
        tauri::async_runtime::spawn_blocking(move || -> AppResult<Option<PlaybackSnapshotDto>> {
            let state = task_app.state::<AppState>().inner();
            let (snapshot, track_id, window_ids, play_mode) = {
                let player = state.player.lock().unwrap_or_else(|e| e.into_inner());
                (
                    player.snapshot.clone(),
                    player.snapshot.track_id.clone(),
                    player.handoff_window(HANDOFF_WINDOW_LIMIT),
                    play_mode_str(player.snapshot.mode),
                )
            };
            let status = match &snapshot.status {
                PlaybackStatus::Playing => "playing",
                PlaybackStatus::Paused => "paused",
                _ => return Ok(None),
            };
            let Some(track_id) = track_id else {
                return Ok(None);
            };
            let (track, upcoming, played, stats) = {
                let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
                let track = library.get_track(&track_id);
                // 交接窗口只携带可跨设备识别的身份（canonical_id + 展示信息），不含路径。
                let upcoming = window_ids
                    .iter()
                    .filter(|id| **id != track_id)
                    .filter_map(|id| library.get_track(id))
                    .filter_map(|t| {
                        let canonical_id = canonical_id_from_track(&t)?;
                        let stats = library.playback_stats(&canonical_id).map(|s| PlaybackStatsDto {
                            played_count: s.played_count,
                            skip_count: s.skip_count,
                            updated_at: s.updated_at,
                        });
                        Some(HandoffTrackDto {
                            canonical_id,
                            title: t.title.clone(),
                            artists: t.artists.clone(),
                            album: t.album.clone(),
                            duration_ms: (t.duration * 1000.0) as u64,
                            identity_keys: identity_keys_from_track(&t),
                            stats,
                        })
                    })
                    .collect::<Vec<_>>();
                // 本机已播放曲目 canonical_id 集合，随快照一并下发，供接收端做交集过滤。
                let played = library.played_track_canonical_ids(PLAYED_RETENTION_DAYS);
                let stats = track
                    .as_ref()
                    .and_then(|t| canonical_id_from_track(t))
                    .and_then(|cid| library.playback_stats(&cid).map(|s| PlaybackStatsDto {
                        played_count: s.played_count,
                        skip_count: s.skip_count,
                        updated_at: s.updated_at,
                    }));
                (track, upcoming, played, stats)
            };
            let Some(track) = track else {
                return Ok(None);
            };
            let Some(canonical_id) = canonical_id_from_track(&track) else {
                return Ok(None);
            };
            let sent_at = chrono::Utc::now().timestamp_millis();
            Ok(Some(PlaybackSnapshotDto {
                offer_id: playback_offer_id(&state.sync.identity.device_id, sent_at),
                device_id: state.sync.identity.device_id.clone(),
                device_name: state.sync.identity.name.clone(),
                canonical_id,
                title: track.title.clone(),
                artists: track.artists.clone(),
                album: track.album.clone(),
                position_ms: snapshot.position_ms,
                duration_ms: snapshot.duration_ms.max((track.duration * 1000.0) as u64),
                status: status.to_string(),
                sent_at,
                play_mode: play_mode.to_string(),
                upcoming,
                identity_keys: identity_keys_from_track(&track),
                played,
                stats,
            }))
        })
        .await
        .map_err(|e| AppError::Sync(format!("生成播放快照任务失败: {e}")))??;
    let Some(snapshot) = snapshot else {
        return Ok(0);
    };
    Ok(app
        .state::<AppState>()
        .inner()
        .sync
        .publish_playback_snapshot(snapshot))
}

/// 续播接管结果：区分「接管对端当前曲目」与「窗口内后续曲目兜底」。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResumeAcceptedDto {
    /// 是否命中对端正在播放的当前曲目
    pub resumed_current: bool,
    /// 实际接管的曲目标题（供前端提示）
    pub title: String,
}

/// 离线交接包版本（升级协议时递增，接收端拒绝未知版本）。
pub const HANDOFF_PACKAGE_VERSION: u8 = 1;
/// 二维码载荷中的窗口上限：过大时超出常见二维码容量。
pub const HANDOFF_QR_WINDOW_LIMIT: usize = 10;

/// 离线交接包（二维码 / 文本粘贴传输，不依赖网络）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffPackageDto {
    /// 载荷版本
    pub v: u8,
    pub created_at: i64,
    pub device_name: String,
    /// 对端当前曲目
    pub canonical_id: String,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub album: String,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub status: String,
    pub play_mode: String,
    pub upcoming: Vec<HandoffTrackDto>,
    /// 当前曲目的多策略身份键（旧版交接包无此字段）
    #[serde(default)]
    pub identity_keys: Vec<String>,
    /// 6 位十六进制确认码：由曲目身份 + 进度 + 窗口推导，两端导入后应一致
    pub code: String,
    /// 已播放曲目 canonical_id 列表
    #[serde(default)]
    pub played: Vec<String>,
    /// 当前曲目的播放次数四元组（旧版交接包不携带，反序列化为 None）。
    #[serde(default)]
    pub stats: Option<PlaybackStatsDto>,
}

impl HandoffPackageDto {
    /// 计算 6 位确认码（曲目身份 + 秒级进度 + 窗口顺序）。
    ///
    /// 24bit 只用于**人工核对**同一曲目同一位置，不承担完整身份；
    /// 完整载荷由二维码 / 文本承载。
    fn compute_code(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.canonical_id.as_bytes());
        hasher.update(b"|");
        hasher.update((self.position_ms / 1000).to_string().as_bytes());
        hasher.update(b"|");
        for item in &self.upcoming {
            hasher.update(item.canonical_id.as_bytes());
            hasher.update(b",");
        }
        let digest = hasher.finalize();
        digest[..3].iter().map(|b| format!("{b:02X}")).collect()
    }
}

/// 续播 / 交接的统一输入（加密会话快照与离线交接包共用同一套匹配逻辑）。
struct HandoffInput {
    canonical_id: String,
    title: String,
    artists: Vec<String>,
    album: String,
    position_ms: u64,
    duration_ms: u64,
    status: String,
    upcoming: Vec<HandoffTrackDto>,
    /// 当前曲目的多策略身份键（旧版对端为空，回落到 canonical_id）
    identity_keys: Vec<String>,
    /// 对端已播放曲目 canonical_id 列表（用于交集过滤）
    played: Vec<String>,
    /// 当前曲目的播放次数四元组（旧版对端不携带，反序列化为 None）。
    stats: Option<PlaybackStatsDto>,
}

impl HandoffInput {
    fn from_offer(offer: &ResumeOfferDto) -> Self {
        Self {
            canonical_id: offer.canonical_id.clone(),
            title: offer.title.clone(),
            artists: offer.artists.clone(),
            album: offer.album.clone(),
            position_ms: offer.position_ms,
            duration_ms: offer.duration_ms,
            status: offer.status.clone(),
            upcoming: offer.upcoming.clone(),
            identity_keys: offer.identity_keys.clone(),
            played: offer.played.clone(),
            stats: offer.stats.clone(),
        }
    }

    fn from_package(package: &HandoffPackageDto) -> Self {
        Self {
            canonical_id: package.canonical_id.clone(),
            title: package.title.clone(),
            artists: package.artists.clone(),
            album: package.album.clone(),
            position_ms: package.position_ms,
            duration_ms: package.duration_ms,
            status: package.status.clone(),
            upcoming: package.upcoming.clone(),
            identity_keys: package.identity_keys.clone(),
            played: package.played.clone(),
            stats: package.stats.clone(),
        }
    }
}

/// 带「待解析重试」的接管入口。
///
/// 刚扫描完 / 冷启动时，曲库可能仍是快速扫描占位条目：CUE 分轨与 SACD 虚拟分轨
/// 要等后台补解析落库后才存在，此时直接匹配会误报「本机未找到对应曲目」。
/// 这里在仍有待解析条目时短暂等待并重试两次，其余情况保持原行为（立即返回）。
fn apply_handoff_with_pending_retry(
    state: &AppState,
    app: &AppHandle,
    input: &HandoffInput,
) -> AppResult<Option<SyncResumeAcceptedDto>> {
    let mut accepted = apply_handoff(state, app, input)?;
    for attempt in 1..=2 {
        if accepted.is_some() {
            break;
        }
        let pending = {
            let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library.pending_tracks()?.len()
        };
        if pending == 0 {
            break;
        }
        trace::log(format!(
            "[sync] 曲库仍有 {pending} 条待解析（CUE / SACD 分轨可能尚未生成），{attempt}/2 次重试匹配"
        ));
        std::thread::sleep(std::time::Duration::from_millis(1500));
        accepted = apply_handoff(state, app, input)?;
    }
    Ok(accepted)
}

/// 按交接载荷接管播放（P0 匹配规则）。
///
/// 1. 先匹配对端当前曲目：canonical_id 精确命中 → 元数据模糊打分兜底；
/// 2. 当前曲目本机不存在：按交接窗口顺序找第一首本机存在的曲目接管；
/// 3. 窗口内也不存在：返回 `None`，不改动本机播放。
///
/// **绝不使用对端路径**：跨平台盘符 / 根路径 / 编码必然不同。
fn apply_handoff(
    state: &AppState,
    app: &AppHandle,
    input: &HandoffInput,
) -> AppResult<Option<SyncResumeAcceptedDto>> {
    let (track, context_ids, remote_only, resumed_current, played_excluded, remote_stats) = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        // 全量曲目只取一次：身份索引与模糊匹配共用，避免逐项全表扫描。
        // 用 `tracks_for_matching` 而非 `tracks`：后者会过滤 CUE 整碟镜像并去重
        // 「同一首歌」，可能把可播放的 CUE / SACD 分轨或本地副本藏起来。
        let mut tracks = library.tracks_for_matching()?;
        // 本机已播放曲目 canonical_id 集合（保留期内已收口事件）。
        let local_played: std::collections::HashSet<String> =
            library.played_track_canonical_ids(PLAYED_RETENTION_DAYS).into_iter().collect();
        // 已播放并集：本机已播放 ∪ 对端已播放。窗口候选中任一端已播放过的曲目
        // 都不进入接管队列，确保「每首仅播放一次」，避免两设备间来回重播同一批。
        // （原实现取交集，导致一端播过、另一端没播过的曲目仍会被重新加入队列。）
        let played_union: std::collections::HashSet<String> = input
            .played
            .iter()
            .cloned()
            .chain(local_played.iter().cloned())
            .collect();
        // 同一身份的多个副本：优先本地磁盘（网络共享可能不可用），保持原有入库顺序。
        tracks.sort_by_key(|t| {
            crate::library::scan::is_network_uri(&t.file_path)
                || t.file_path.starts_with("\\\\")
        });
        let identity = crate::library::identity::build_identity_map(&tracks);

        // 阶段 3：把远端播放次数四元组合并到本地 track_playback_stats 表，
        // 实现两设备静默同步、不停在对接初始曲目位置。
        // 当前曲目 + 交接窗口每首曲目的 stats 都会合并；旧版对端 stats 为 None 时跳过。
        let mut remote_stats: Vec<PlaybackStats> =
            Vec::with_capacity(1 + input.upcoming.len());
        if let Some(s) = &input.stats {
            remote_stats.push(PlaybackStats {
                canonical_id: input.canonical_id.clone(),
                played_count: s.played_count,
                skip_count: s.skip_count,
                updated_at: s.updated_at,
            });
        }
        for item in &input.upcoming {
            if let Some(s) = &item.stats {
                remote_stats.push(PlaybackStats {
                    canonical_id: item.canonical_id.clone(),
                    played_count: s.played_count,
                    skip_count: s.skip_count,
                    updated_at: s.updated_at,
                });
            }
        }
        // merge_playback_stats 需 &mut self，而闭包内 `library` 仅不可变借用；
        // 合并改在闭包结束后再取可变库锁执行（见下方）。

        // 候选序列：第 0 项是对端当前曲目，其后是交接窗口。
        let mut candidates: Vec<HandoffCandidate<'_>> =
            Vec::with_capacity(1 + input.upcoming.len());
        candidates.push(HandoffCandidate {
            canonical_id: &input.canonical_id,
            identity_keys: &input.identity_keys,
            title: &input.title,
            artists: &input.artists,
            album: &input.album,
            duration_ms: input.duration_ms,
        });
        for item in &input.upcoming {
            candidates.push(HandoffCandidate {
                canonical_id: &item.canonical_id,
                identity_keys: &item.identity_keys,
                title: &item.title,
                artists: &item.artists,
                album: &item.album,
                duration_ms: item.duration_ms,
            });
        }

        let mut selected: Option<(usize, String)> = None;
        let mut context_ids: Vec<String> = Vec::new();
        let mut remote_only: Vec<String> = Vec::new();
        let mut played_excluded: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (index, candidate) in candidates.iter().enumerate() {
            if candidate.canonical_id.is_empty() && candidate.identity_keys.is_empty() {
                continue;
            }
            // 1) 旧版对端的 canonical_id；2) 新版多策略身份键（顺序即优先级）。
            let mut matched_key = "canonical";
            let mut local_id = identity
                .get(candidate.canonical_id)
                .and_then(|ids| ids.first().cloned());
            if local_id.is_none() {
                for key in candidate.identity_keys {
                    if let Some(id) = identity.get(key).and_then(|ids| ids.first()) {
                        local_id = Some(id.clone());
                        matched_key = key.split(':').next().unwrap_or("key");
                        break;
                    }
                }
            }
            if local_id.is_some() && matched_key != "canonical" {
                trace::log(format!(
                    "[sync] 身份键命中 key={matched_key} index={index} offer=\"{}\"",
                    candidate.title
                ));
            }
            // 元数据模糊匹配只对当前曲目做一次：窗口项均已带身份键，
            // 逐首模糊匹配 N × 全库的开销不值得，也容易误配。
            if local_id.is_none() && index == 0 {
                let (best, ranked) = best_metadata_match(
                    &tracks,
                    candidate.title,
                    candidate.artists,
                    candidate.album,
                    candidate.duration_ms,
                );
                if let Some(id) = best {
                    local_id = Some(id);
                    trace::log(format!(
                        "[sync] canonical 未命中，元数据匹配成功 offer=\"{}\" 候选={:?}",
                        candidate.title,
                        ranked.iter().take(3).collect::<Vec<_>>()
                    ));
                } else {
                    trace::log(format!(
                        "[sync] 本机无当前曲目 offer=\"{}\" artists={:?} album=\"{}\" duration={}ms canonical={} keys={} 曲库={}首 最佳候选={:?}",
                        candidate.title,
                        candidate.artists,
                        candidate.album,
                        candidate.duration_ms,
                        candidate.canonical_id,
                        candidate.identity_keys.len(),
                        tracks.len(),
                        ranked.iter().take(3).collect::<Vec<_>>()
                    ));
                }
            }
            let Some(id) = local_id else {
                // 本机不存在：保留占位，回到原设备仍可继续播放
                if !candidate.canonical_id.is_empty()
                    && !remote_only.contains(&candidate.canonical_id.to_string())
                {
                    remote_only.push(candidate.canonical_id.to_string());
                }
                continue;
            };
            // 窗口候选（非当前曲目）若在「任一端已播放」集合里，则排除本次接管队列，
            // 但保留在 played 里，回到原设备时仍可继续播放。对端当前曲目（index==0）
            // 是用户明确要接管的目标，不受此过滤。
            if index > 0
                && !candidate.canonical_id.is_empty()
                && played_union.contains(candidate.canonical_id)
            {
                played_excluded.push(candidate.canonical_id.to_string());
                continue;
            }
            if selected.is_none() {
                selected = Some((index, id.clone()));
            }
            if seen.insert(id.clone()) {
                context_ids.push(id);
            }
        }

        let Some((selected_index, selected_id)) = selected else {
            trace::log("[sync] 对端当前曲目与交接窗口在本机均不存在，放弃接管");
            return Ok(None);
        };
        let track = tracks.into_iter().find(|t| t.id == selected_id);
        if selected_index > 0 {
            trace::log(format!(
                "[sync] 当前曲目本机缺失，按交接窗口接管第 {selected_index} 首 id={selected_id}"
            ));
        }
        (track, context_ids, remote_only, selected_index == 0, played_excluded, remote_stats)
    };

    if !remote_stats.is_empty() {
        let merged = {
            let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library.merge_playback_stats(&remote_stats)
        };
        // 合并后刷新播放器内存统计：shuffle 排序键依赖它，不刷新则本次会话
        // 仍用旧键，可能把刚同步为「已播放」的曲目排到前面形成回绕小循环。
        // 遵守锁顺序：library 锁已释放，再取 player 锁。
        if let Ok(count) = merged {
            if count > 0 {
                let all_stats = {
                    let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
                    library.all_playback_stats()
                };
                let mut player = state.player.lock().unwrap_or_else(|e| e.into_inner());
                player.set_playback_stats(all_stats);
            }
        }
    }

    let Some(track) = track else {
        return Ok(None);
    };
    let title = track.title.clone();
    let context = PlayContext {
        source: PlayContextSource::Custom,
        source_id: Some(format!("sync:{}", input.canonical_id)),
        track_ids: context_ids,
        remote_only,
        played: played_excluded,
        start_index: None,
    };
    // 兜底接管窗口内后续曲目时从 0 开始；只有命中当前曲目才沿用对端进度。
    let position_ms = if resumed_current { input.position_ms } else { 0 };
    let mut player = state.player.lock().unwrap_or_else(|e| e.into_inner());
    player.resume_from_peer(
        &track,
        context,
        position_ms,
        input.status == "playing",
        app,
    )?;
    Ok(Some(SyncResumeAcceptedDto {
        resumed_current,
        title,
    }))
}

/// 用户确认续播提议：把加密会话推送的交接载荷映射成本地曲目并接管播放。
#[tauri::command]
pub async fn sync_resume_accept(
    app: AppHandle,
    offer_id: String,
) -> AppResult<Option<SyncResumeAcceptedDto>> {
    {
        let state = app.state::<AppState>();
        ensure_enabled(&state)?;
    }
    let offer = {
        let state = app.state::<AppState>();
        state.inner().sync.take_offer(&offer_id)
    };
    let Some(offer) = offer else {
        trace::log(format!(
            "[sync] 续播提议不存在或已被消费 offer_id={offer_id}"
        ));
        return Ok(None);
    };
    let accepted = tauri::async_runtime::spawn_blocking(
        move || -> AppResult<Option<SyncResumeAcceptedDto>> {
            let state = app.state::<AppState>().inner();
            let accepted = apply_handoff_with_pending_retry(
                state,
                &app,
                &HandoffInput::from_offer(&offer),
            )?;
            if accepted.is_some() {
                // 接管成功后，对端全部快照抑制 30 分钟（切歌也不重新提示），
                // 直到下次建立连接才恢复续播提示。
                state.sync.note_handoff_accepted(&offer.peer_id);
            }
            Ok(accepted)
        },
    )
    .await
    .map_err(|e| AppError::Sync(format!("续播接管任务失败: {e}")))??;
    Ok(accepted)
}

/// 生成离线交接包：当前曲目 + 进度 + 窗口 + 6 位确认码。
/// 空闲 / 无曲目 / 无 canonical_id 时返回 `None`。
#[tauri::command]
pub async fn sync_handoff_export(app: AppHandle) -> AppResult<Option<HandoffPackageDto>> {
    {
        let state = app.state::<AppState>();
        ensure_enabled(&state)?;
    }
    let package = tauri::async_runtime::spawn_blocking(
        move || -> AppResult<Option<HandoffPackageDto>> {
            let state = app.state::<AppState>().inner();
            let (snapshot, track_id, window_ids, play_mode) = {
                let player = state.player.lock().unwrap_or_else(|e| e.into_inner());
                (
                    player.snapshot.clone(),
                    player.snapshot.track_id.clone(),
                    player.handoff_window(HANDOFF_QR_WINDOW_LIMIT),
                    play_mode_str(player.snapshot.mode),
                )
            };
            let status = match &snapshot.status {
                PlaybackStatus::Playing => "playing",
                PlaybackStatus::Paused => "paused",
                _ => return Ok(None),
            };
            let Some(track_id) = track_id else {
                return Ok(None);
            };
            let (track, upcoming, played, stats) = {
                let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
                let track = library.get_track(&track_id);
                let upcoming = window_ids
                    .iter()
                    .filter(|id| **id != track_id)
                    .filter_map(|id| library.get_track(id))
                    .filter_map(|t| {
                        let canonical_id = canonical_id_from_track(&t)?;
                        let stats = library.playback_stats(&canonical_id).map(|s| PlaybackStatsDto {
                            played_count: s.played_count,
                            skip_count: s.skip_count,
                            updated_at: s.updated_at,
                        });
                        Some(HandoffTrackDto {
                            canonical_id,
                            title: t.title.clone(),
                            artists: t.artists.clone(),
                            album: t.album.clone(),
                            duration_ms: (t.duration * 1000.0) as u64,
                            identity_keys: identity_keys_from_track(&t),
                            stats,
                        })
                    })
                    .collect::<Vec<_>>();
                let played = library.played_track_canonical_ids(PLAYED_RETENTION_DAYS);
                let stats = track
                    .as_ref()
                    .and_then(|t| canonical_id_from_track(t))
                    .and_then(|cid| library.playback_stats(&cid).map(|s| PlaybackStatsDto {
                        played_count: s.played_count,
                        skip_count: s.skip_count,
                        updated_at: s.updated_at,
                    }));
                (track, upcoming, played, stats)
            };
            let Some(track) = track else {
                return Ok(None);
            };
            let Some(canonical_id) = canonical_id_from_track(&track) else {
                return Ok(None);
            };
            let mut package = HandoffPackageDto {
                v: HANDOFF_PACKAGE_VERSION,
                created_at: chrono::Utc::now().timestamp_millis(),
                device_name: state.sync.identity.name.clone(),
                canonical_id,
                title: track.title.clone(),
                artists: track.artists.clone(),
                album: track.album.clone(),
                position_ms: snapshot.position_ms,
                duration_ms: snapshot.duration_ms.max((track.duration * 1000.0) as u64),
                status: status.to_string(),
                play_mode: play_mode.to_string(),
                upcoming,
                identity_keys: identity_keys_from_track(&track),
                played,
                stats,
                code: String::new(),
            };
            package.code = package.compute_code();
            Ok(Some(package))
        },
    )
    .await
    .map_err(|e| AppError::Sync(format!("生成离线交接包失败: {e}")))??;
    Ok(package)
}

/// 导入离线交接包并接管播放。
///
/// 先校验版本与 6 位确认码（防止手动复制不完整 / 被篡改），
/// 再走与在线续播完全相同的匹配规则。
#[tauri::command]
pub async fn sync_handoff_import(
    app: AppHandle,
    payload: String,
) -> AppResult<Option<SyncResumeAcceptedDto>> {
    {
        let state = app.state::<AppState>();
        ensure_enabled(&state)?;
    }
    let package: HandoffPackageDto = serde_json::from_str(&payload)
        .map_err(|e| AppError::Sync(format!("交接包格式错误: {e}")))?;
    if package.v != HANDOFF_PACKAGE_VERSION {
        return Err(AppError::Sync(format!(
            "不支持的交接包版本: {}",
            package.v
        )));
    }
    let expected = package.compute_code();
    if !package.code.eq_ignore_ascii_case(&expected) {
        return Err(AppError::Sync(
            "交接码校验失败：内容可能不完整或被修改".to_string(),
        ));
    }
    let input = HandoffInput::from_package(&package);
    let accepted = tauri::async_runtime::spawn_blocking(
        move || -> AppResult<Option<SyncResumeAcceptedDto>> {
            let state = app.state::<AppState>().inner();
            apply_handoff_with_pending_retry(state, &app, &input)
        },
    )
    .await
    .map_err(|e| AppError::Sync(format!("离线交接接管任务失败: {e}")))??;
    Ok(accepted)
}

/// 交接载荷中的一首候选曲目（仅借用，不复制）。
struct HandoffCandidate<'a> {
    canonical_id: &'a str,
    identity_keys: &'a [String],
    title: &'a str,
    artists: &'a [String],
    album: &'a str,
    duration_ms: u64,
}

/// 用户跳过续播提议：只清除内存态，不删除配对。
#[tauri::command]
pub fn sync_resume_dismiss(state: State<'_, AppState>, offer_id: String) -> AppResult<()> {
    ensure_enabled(&state)?;
    state.sync.dismiss_offer(&offer_id);
    Ok(())
}

/// 跨设备续播的元数据模糊匹配（**不依赖文件路径**）。
///
/// 对端与本机的路径必然不同（盘符 / 根路径 / 编码），弱键（标题+艺术家+时长桶）
/// 又可能因标签差异失配。这里对所有本地曲目打分，取最高分：
/// - 标题：字符 bigram Dice 相似度，比对前统一剥掉 CUE / SACD 分轨的「01 - 」前缀；
/// - 艺术家：双方都存在时取最大相似度；任一缺失则不作为否决条件；
/// - 专辑：双方都存在时按相似度计分（CUE / SACD 同碟分轨的强信号）；
/// - 时长：差异越小得分越高，>90s 直接视为不同录音。
///
/// 返回 `(最佳曲目 id, 排序后的候选列表)`。候选列表只用于诊断日志，
/// 用户回报"本机未找到"时可据此看出是哪个维度不吻合。
fn best_metadata_match(
    tracks: &[crate::library::models::Track],
    offer_title: &str,
    offer_artists: &[String],
    offer_album: &str,
    offer_duration_ms: u64,
) -> (Option<String>, Vec<(f64, String, String)>) {
    use crate::library::duplicates::{normalize_artists, normalize_text};
    use crate::library::identity::normalize_title_for_match;

    let offer_title = normalize_title_for_match(offer_title);
    if offer_title.is_empty() {
        return (None, Vec::new());
    }
    let offer_artists: Vec<String> = normalize_artists(offer_artists).into_iter().collect();
    let offer_album = normalize_text(offer_album);
    let offer_duration = offer_duration_ms as f64 / 1000.0;

    let mut ranked: Vec<(f64, String, String)> = Vec::new();
    for track in tracks {
        let title = normalize_title_for_match(&track.title);
        if title.is_empty() {
            continue;
        }
        let title_sim = crate::library::verify::similarity(&title, &offer_title);
        // 预筛：标题连一半都不像的曲目没有必要继续算
        if title_sim < 0.55 {
            continue;
        }
        let local_artists: Vec<String> = normalize_artists(&track.artists).into_iter().collect();
        let artist_sim = if offer_artists.is_empty() || local_artists.is_empty() {
            None
        } else {
            Some(
                offer_artists
                    .iter()
                    .flat_map(|a| local_artists.iter().map(move |b| (a, b)))
                    .map(|(a, b)| crate::library::verify::similarity(a, b))
                    .fold(0.0_f64, f64::max),
            )
        };
        let local_album = normalize_text(&track.album);
        let album_sim = if offer_album.is_empty() || local_album.is_empty() {
            None
        } else if local_album == offer_album {
            Some(1.0)
        } else {
            Some(crate::library::verify::similarity(&local_album, &offer_album))
        };
        // 双方都有艺术家但完全不沾边：同名不同曲的常见情形，直接排除。
        // 例外：专辑高度一致（CUE / SACD 同碟分轨）时艺术家标签差异很常见
        // （群星 vs 单曲艺人），不能据此否决，否则会把可播曲目排除掉。
        if matches!(artist_sim, Some(sim) if sim < 0.45)
            && !matches!(album_sim, Some(sim) if sim >= 0.9)
        {
            continue;
        }
        let duration_sim = if offer_duration <= 1.0 || track.duration <= 1.0 {
            None
        } else {
            let delta = (track.duration - offer_duration).abs();
            if delta > 90.0 {
                continue;
            }
            Some(if delta <= 2.0 {
                1.0
            } else if delta <= 10.0 {
                0.9
            } else if delta <= 30.0 {
                0.7
            } else {
                0.45
            })
        };
        // 按可用维度归一化，避免"缺艺术家/缺时长"整体拉低分数
        let mut total = title_sim * 0.5;
        let mut weight = 0.5;
        if let Some(sim) = artist_sim {
            total += sim * 0.2;
            weight += 0.2;
        }
        if let Some(sim) = album_sim {
            total += sim * 0.15;
            weight += 0.15;
        }
        if let Some(sim) = duration_sim {
            total += sim * 0.15;
            weight += 0.15;
        }
        let score = if weight > 0.0 { total / weight } else { 0.0 };
        if score >= 0.72 {
            ranked.push((score, track.title.clone(), track.id.clone()));
        }
    }

    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    ranked.truncate(5);
    (ranked.first().map(|(_, _, id)| id.clone()), ranked)
}
