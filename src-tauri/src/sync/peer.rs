//! 无网同步 Phase 2：TCP 握手、配对与加密会话
//!
//! 握手安全模型：
//!   1. 双方各生成临时 X25519 密钥，长期 Ed25519 私钥对 `device_id || ephemeral_pub` 签名；
//!   2. 首次连接双方都从同一共享秘密派生 6 位 SAS，用户两侧确认后才落库配对；
//!   3. 已配对设备重连复用长期公钥验签，不再要求 SAS，直接建立新会话；
//!   4. 之后所有业务帧走 AES-GCM，序号进 AAD，重放/乱序帧直接拒绝。

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::{AppError, AppResult};
use crate::library::store::{SyncPairingRecord, SyncPeerRecord};

use super::crypto::{
    decode_b64, derive_sas, derive_session_keys, EphemeralKeyPair, SessionCipher, SessionKeys,
};
use super::discovery::{self, DiscoveredPeer, PeerMap, PEERS_CHANGED_EVENT, TCP_PORT};
use super::identity::DeviceIdentity;
use super::protocol::{self, Frame, FrameCodec, FrameKind, PROTOCOL_VERSION};
use super::session::{PlaybackSnapshotDto, ResumeOfferDto, APP_PLAYBACK_SNAPSHOT};

const HEARTBEAT_SECS: u64 = 5;
/// 单端连接超时：热点/移动数据共享网络下直连可能延迟较高，3s 足够；
/// reconnect 循环对多个已配对设备并发尝试，避免单个超时阻塞整批重连。
const CONNECT_TIMEOUT_SECS: u64 = 3;
/// 等待两侧 SAS 确认的上限：超时后清理 pending，避免界面一直挂着无效配对。
const PAIRING_TIMEOUT_SECS: u64 = 180;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPairingDto {
    pub pairing_id: String,
    pub peer_id: String,
    pub peer_name: String,
    pub sas: String,
    pub confirmed: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionDto {
    pub peer_id: String,
    pub peer_name: String,
    pub address: SocketAddr,
    pub connected_since: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectResultDto {
    /// `paired` 表示已信任设备直接连上；`pairing_required` 表示需要用 SAS 确认
    pub status: String,
    pub pairing_id: Option<String>,
    pub sas: Option<String>,
}

#[derive(Clone)]
struct PairedPeer {
    device_id: String,
    name: String,
    public_key: Vec<u8>,
    paired_at: i64,
}

#[derive(Clone)]
struct PendingPairing {
    peer_id: String,
    peer_name: String,
    peer_public_key: Vec<u8>,
    my_ephemeral_pub: Vec<u8>,
    peer_ephemeral_pub: Vec<u8>,
    shared_secret: Vec<u8>,
    sas: String,
    control: mpsc::UnboundedSender<ControlMessage>,
}

enum ControlMessage {
    Confirm {
        keys: SessionKeys,
        pairing: PairedPeer,
    },
}

/// 会话任务的输出队列：序号与 AES-GCM 状态只属于该任务，避免跨线程共享 SessionCipher。
#[derive(Debug, Clone)]
struct OutboundMessage {
    kind: u8,
    payload: Vec<u8>,
}

/// 同一配对、同一曲目的续播提议再次弹窗的最小间隔。
///
/// 发送端每 2s 推送一次播放快照；没有这个去重，接收端会每 2s 弹一次确认框。
const OFFER_EMIT_DEDUP_MS: i64 = 5 * 60_000;

/// 接受交接后，对端全部快照的抑制时长（避免两端来回弹窗；按对端而非
/// 单曲抑制，接管后对端切歌也不会在本机重新提示，直到下次连接）。
const HANDOFF_SUPPRESS_MS: i64 = 30 * 60_000;

/// 应用启动后允许「是否续播」弹窗的时间窗。
///
/// 需求：只在设备启动后提示一次；运行期间对端切歌不再逐首询问，只静默停播本机。
const STARTUP_PROMPT_WINDOW_MS: i64 = 120_000;

/// 错过启动窗口后，同一配对再次推送「可接管」轻提示的最小间隔。
///
/// 现运行期默认静默同步（不再逐首提示），本常量仅保留供历史行为/手动接管入口
/// 参考；`decide_offer_prompt` 在启动窗口外一律返回 Silent，不产生轻提示。
const OFFER_QUIET_COOLDOWN_MS: i64 = 60_000;

/// 静默合并对端播放统计的最小间隔：快照每 2s 到达，但统计合并写库按 10 分钟
/// 节流（对应「每 10 分钟静默同步一次播放进度统计」）。首次收到快照立即合并。
const SILENT_STATS_SYNC_INTERVAL_MS: i64 = 10 * 60_000;

/// 模态询问「是否在这台设备继续播放」（启动窗口内，一次启动最多打断一次）。
pub const RESUME_OFFER_EVENT: &str = "sync://resume-offer";
/// 非阻断轻提示：启动窗口之外收到的续播提议，用户仍可一键接管。
pub const RESUME_QUIET_EVENT: &str = "sync://resume-quiet";

/// 一条新快照到达后，前端应当以何种方式打扰用户。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferPrompt {
    /// 模态确认框
    Modal,
    /// 轻提示（toast + 动作），不打断当前操作
    Quiet,
    /// 仅更新存储的提议，绝不打扰
    Silent,
}

/// [`decide_offer_prompt`] 的输入：全部为已判定完的标志，便于单测覆盖矩阵。
#[derive(Debug, Clone, Copy)]
struct OfferPromptFlags {
    /// 对端处于播放态（暂停态不值得打断，接管意图也不明确）
    remote_playing: bool,
    /// 仍在启动询问窗口内
    in_startup_window: bool,
    /// 启动窗口内该曲目已弹过模态框（快照每 2s 刷新一次）
    duplicate: bool,
    /// 刚在本机接受过该对端同一曲目（防两端来回弹窗）
    suppressed: bool,
    /// 该曲目刚从本机交给对端（防回弹）
    echoed: bool,
    /// 冷却期内已为该曲目提示过
    quiet_recent: bool,
}

fn decide_offer_prompt(flags: &OfferPromptFlags) -> OfferPrompt {
    // 乒乓防护优先级最高：这两种情况下连轻提示都不给。
    if flags.suppressed || flags.echoed {
        return OfferPrompt::Silent;
    }
    if !flags.remote_playing {
        return OfferPrompt::Silent;
    }
    // 唯一的用户可见接管入口：启动后 2 分钟窗口内弹一次模态框。
    if flags.in_startup_window && !flags.duplicate {
        return OfferPrompt::Modal;
    }
    // 运行期（含启动窗口内重复曲目、窗口外）一律静默：快照继续 2s 推送用于
    // 快速互斥（暂停本机），但不再逐首轻提示。可接管提议仍静默写入 offers，
    // 用户可从实验室面板主动接管（见 pending_offers / sync_resume_accept）。
    OfferPrompt::Silent
}

struct SyncInner {
    peers: PeerMap,
    pairings: HashMap<String, PairedPeer>,
    pending: HashMap<String, PendingPairing>,
    connections: HashMap<String, ConnectionDto>,
    discovery: Option<JoinHandle<()>>,
    discovery_cancel: Option<Arc<AtomicBool>>,
    listener: Option<JoinHandle<()>>,
    listener_cancel: Option<Arc<AtomicBool>>,
    reconnect: Option<JoinHandle<()>>,
    connection_tasks: HashMap<String, JoinHandle<()>>,
    /// 每条加密会话的输入端；命令层只投递消息，不持有密钥。
    senders: HashMap<String, mpsc::UnboundedSender<OutboundMessage>>,
    /// 配对维度的续播提议：会话重连后仍可确认，断开/忘记设备时清理。
    offers: HashMap<String, ResumeOfferDto>,
    /// 最近一次向前端弹出的提议（配对 ID → 曲目身份 + 时刻）。
    /// 同一曲目的快照每 2s 到达一次，没有它会让接收端每 2s 弹一次确认框。
    last_emitted: HashMap<String, (String, i64)>,
    /// 最近一次「可接管」轻提示（配对 ID → 曲目身份 + 时刻），见 OFFER_QUIET_COOLDOWN_MS。
    last_quiet: HashMap<String, (String, i64)>,
    /// 刚在对方设备上接受过的交接（对端 ID → 抑制截止时刻）。
    /// 抑制按对端全面生效：接管后对端切歌也不会在本机重新提示，直到
    /// 下次建立连接。抑制期间仅静默更新提议，不弹窗。
    handoff_suppress: HashMap<String, i64>,
    /// 对端级提示抑制（对端 ID 集合）：本机让出播放（对端接管）或本机接受
    /// 交接后，该对端的续播提示全部静默（Modal/Quiet 都不弹），提议仍静默
    /// 更新、快照照常同步；直到下次连接（新 run_session 建立）才恢复提示。
    yield_hold: HashSet<String>,
    /// 最近一次投递给对端的快照时刻（对端 ID → 时刻）。
    /// 对端接管后会推回同曲目快照，据此避免把刚交出去的歌再弹回给自己。
    /// 按对端全面生效：接管后 30 分钟内对端推回任何歌曲均不弹回。
    last_sent: HashMap<String, i64>,
    /// 启动提示截止时刻（毫秒）：仅在应用启动后短暂窗口内询问「是否续播」。
    startup_prompt_until: i64,
    /// 最近一次静默合并对端播放统计的时刻（毫秒），按 SILENT_STATS_SYNC_INTERVAL_MS 节流。
    last_silent_stats_sync: i64,
    app: AppHandle,
    local_device_id: String,
}

impl SyncInner {
    fn new(app: AppHandle, local_device_id: String) -> Self {
        Self {
            peers: Arc::new(Mutex::new(HashMap::new())),
            pairings: HashMap::new(),
            pending: HashMap::new(),
            connections: HashMap::new(),
            discovery: None,
            discovery_cancel: None,
            listener: None,
            listener_cancel: None,
            reconnect: None,
            connection_tasks: HashMap::new(),
            senders: HashMap::new(),
            offers: HashMap::new(),
            last_emitted: HashMap::new(),
            last_quiet: HashMap::new(),
            handoff_suppress: HashMap::new(),
            yield_hold: HashSet::new(),
            last_sent: HashMap::new(),
            startup_prompt_until: chrono::Utc::now().timestamp_millis()
                + STARTUP_PROMPT_WINDOW_MS,
            last_silent_stats_sync: 0,
            app,
            local_device_id,
        }
    }
}

#[derive(Clone)]
pub struct SyncManager {
    pub identity: Arc<DeviceIdentity>,
    inner: Arc<Mutex<SyncInner>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HelloPayload {
    version: u8,
    device_id: String,
    name: String,
    tcp_port: u16,
    public_key: String,
    ephemeral_pub: String,
    signature: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairRequiredPayload {
    pairing_id: String,
    sas: String,
    device_id: String,
    name: String,
    public_key: String,
    ephemeral_pub: String,
    /// 对 `device_id || ephemeral_pub` 的长期身份签名，防止配对请求被中间人替换。
    signature: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionReadyPayload {
    device_id: String,
    name: String,
    public_key: String,
    ephemeral_pub: String,
    signature: String,
}

fn signed_message(device_id: &str, ephemeral_pub: &[u8]) -> Vec<u8> {
    let mut out = device_id.as_bytes().to_vec();
    out.extend_from_slice(ephemeral_pub);
    out
}

fn pairing_id_for(a: &str, b: &str) -> String {
    if a <= b {
        format!("{a}-{b}")
    } else {
        format!("{b}-{a}")
    }
}

/// 对端开始播放时静默暂停本机播放。
///
/// 需求：配对后不再逐首询问是否续播，只保证同一时刻只有一台设备出声。
/// 只锁播放器（不与 library 交叉），失败仅记日志，不能影响网络会话线程。
/// 让本机为对端播放让位（静默暂停）。返回是否真的发生了让位
/// （本机原本在播放且暂停成功）——调用方据此判定「对端已接管」。
fn pause_local_for_peer(app: &AppHandle) -> bool {
    let state = app.state::<crate::AppState>();
    let mut player = state.player.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(
        player.snapshot.status,
        crate::player::state::PlaybackStatus::Playing
    ) {
        if let Err(err) = player.pause(app) {
            crate::player::trace::log(format!("[sync] 对端开始播放，暂停本机失败: {err}"));
            return false;
        }
        return true;
    }
    false
}

/// 静默合并对端快照携带的播放统计到本机曲库（每 10 分钟一次节流）。
///
/// 目的：即使本机从不主动点「接管」，两端播放次数/已播放集合也能长期对齐，
/// 避免续播队列停留在初始曲目、同一批曲目来回重播。只写库、不碰播放器、
/// 不弹任何提示；排序键的刷新留到用户主动接管（apply_handoff）时进行。
fn silent_merge_peer_stats(app: &AppHandle, offer: &ResumeOfferDto) {
    use crate::library::playback_stats::PlaybackStats;

    let mut remote: Vec<PlaybackStats> = Vec::with_capacity(1 + offer.upcoming.len());
    if let Some(s) = &offer.stats {
        remote.push(PlaybackStats {
            canonical_id: offer.canonical_id.clone(),
            played_count: s.played_count,
            skip_count: s.skip_count,
            updated_at: s.updated_at,
        });
    }
    for item in &offer.upcoming {
        if let Some(s) = &item.stats {
            remote.push(PlaybackStats {
                canonical_id: item.canonical_id.clone(),
                played_count: s.played_count,
                skip_count: s.skip_count,
                updated_at: s.updated_at,
            });
        }
    }
    if remote.is_empty() {
        return;
    }
    let state = app.state::<crate::AppState>();
    let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(err) = library.merge_playback_stats(&remote) {
        crate::player::trace::log(format!("[sync] 静默合并对端播放统计失败: {err}"));
    }
}

/// 会话建立时把对端可达地址写进 `sync_peers`（含 `address` 列），
/// 重启后 `connect_peer` 按它回退直连。
///
/// 锁次序：先取 app 再释放 inner，之后才锁 library —— 绝不在持有
/// inner 时去拿 library，避免与命令层（library → sync）交叉死锁。
fn persist_session_address(
    inner: &Arc<Mutex<SyncInner>>,
    peer: &DiscoveredPeer,
    address: SocketAddr,
) {
    let app = {
        let guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.app.clone()
    };
    let state = app.state::<crate::AppState>();
    let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    let _ = library.sync_save_peer(&SyncPeerRecord {
        device_id: peer.device_id.clone(),
        name: peer.name.clone(),
        public_key: peer.public_key.clone(),
        tcp_port: peer.tcp_port,
        last_seen: chrono::Utc::now().timestamp(),
        address: address.ip().to_string(),
    });
}

/// 重连退避：500ms 起指数增长，上限 30s。
pub fn reconnect_backoff_ms(attempt: u32) -> u64 {
    if attempt == 0 {
        return 500;
    }
    500u64.saturating_mul(1u64 << attempt.min(6)).min(30_000)
}

impl SyncManager {
    pub fn new(identity_path: &Path, app: AppHandle) -> AppResult<Self> {
        let identity = Arc::new(DeviceIdentity::load_or_create(identity_path)?);
        let local_device_id = identity.device_id.clone();
        Ok(Self {
            identity,
            inner: Arc::new(Mutex::new(SyncInner::new(app, local_device_id))),
        })
    }

    pub fn identity_dto(&self) -> super::identity::DeviceIdentityDto {
        self.identity.dto()
    }

    /// 把本机播放快照投递给所有已建立的加密会话，返回实际投递的会话数。
    pub fn publish_playback_snapshot(&self, snapshot: PlaybackSnapshotDto) -> usize {
        let Ok(payload) = serde_json::to_vec(&snapshot) else {
            return 0;
        };
        let now = chrono::Utc::now().timestamp_millis();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut delivered = 0usize;
        let mut sent_to: Vec<String> = Vec::new();
        for (peer_id, sender) in guard.senders.iter() {
            if sender
                .send(OutboundMessage {
                    kind: APP_PLAYBACK_SNAPSHOT,
                    payload: payload.clone(),
                })
                .is_ok()
            {
                delivered += 1;
                sent_to.push(peer_id.clone());
            }
        }
        // 记住最近投递给对端的快照时刻：对端接管后会推送同曲目快照回来，
        // 据此抑制回弹弹窗（按对端，切歌也不重新提示）。
        for peer_id in sent_to {
            guard.last_sent.insert(peer_id, now);
        }
        delivered
    }

    /// 取出并消费续播提议；确认命令成功后应只消费一次。
    ///
    /// `offers` 以**配对 ID** 为键存储（同一配对只保留最新一条），
    /// 而前端回传的是载荷内的 `offer_id`，因此必须按值查找再删除。
    /// （曾因直接用 `offer_id` 作为键删除，导致确认永远取不到提议，
    /// 界面恒显示「本机未找到对应曲目」。）
    pub fn take_offer(&self, offer_id: &str) -> Option<ResumeOfferDto> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = inner
            .offers
            .iter()
            .find(|(_, offer)| offer.offer_id == offer_id)
            .map(|(key, _)| key.clone())?;
        inner.offers.remove(&key)
    }

    /// 用户跳过提议：仅清除内存态，不影响配对关系。
    pub fn dismiss_offer(&self, offer_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(key) = inner
            .offers
            .iter()
            .find(|(_, offer)| offer.offer_id == offer_id)
            .map(|(key, _)| key.clone())
        {
            inner.offers.remove(&key);
        }
    }

    /// 当前可接管的续播提议（按配对维度，最新在前）。
    ///
    /// 轻提示被用户忽略、或模态框随应用重启消失后，实验室设备面板靠它提供第二个接管入口。
    pub fn pending_offers(&self) -> Vec<ResumeOfferDto> {
        let mut out: Vec<ResumeOfferDto> = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .offers
            .values()
            .cloned()
            .collect();
        out.sort_by(|a, b| b.sent_at.cmp(&a.sent_at));
        out
    }

    /// 记录「刚从该对端接管了某曲目」。
    ///
    /// 接管后本机会立刻开始推送同曲目的快照，若不抑制，对端会再次收到
    /// 相同曲目的续播提议，形成两端来回弹窗。抑制期间仅静默更新提议，不弹窗。
    /// 同时进入对端级提示抑制（yield_hold）：接管后对端随后推回的**任何**
    /// 曲目都不再提示，直到下次连接。
    pub fn note_handoff_accepted(&self, peer_id: &str) {
        let until = chrono::Utc::now().timestamp_millis() + HANDOFF_SUPPRESS_MS;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.handoff_suppress.insert(peer_id.to_string(), until);
        inner.yield_hold.insert(peer_id.to_string());
    }

    /// 启动时把数据库里已配对设备灌入握手白名单。
    pub fn restore_pairings(&self, records: &[SyncPairingRecord]) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for record in records {
            let Ok(public_key) = STANDARD.decode(record.public_key.as_bytes()) else {
                continue;
            };
            inner.pairings.insert(
                record.device_id.clone(),
                PairedPeer {
                    device_id: record.device_id.clone(),
                    name: record.name.clone(),
                    public_key,
                    paired_at: record.paired_at,
                },
            );
        }
    }

    pub fn discovered_peers(&self) -> Vec<DiscoveredPeer> {
        let peers = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.peers.clone()
        };
        let mut out: Vec<_> = peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|peer| discovery::is_fresh(peer))
            .cloned()
            .collect();
        out.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        out
    }

    pub fn pending_pairings(&self) -> Vec<PendingPairingDto> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<_> = inner
            .pending
            .iter()
            .map(|(id, pending)| PendingPairingDto {
                pairing_id: id.clone(),
                peer_id: pending.peer_id.clone(),
                peer_name: pending.peer_name.clone(),
                sas: pending.sas.clone(),
                confirmed: false,
            })
            .collect();
        out.sort_by(|a, b| a.pairing_id.cmp(&b.pairing_id));
        out
    }

    pub fn connections(&self) -> Vec<ConnectionDto> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<_> = inner.connections.values().cloned().collect();
        out.sort_by(|a, b| a.peer_id.cmp(&b.peer_id));
        out
    }

    pub fn is_discovery_running(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .discovery
            .is_some()
    }

    pub fn is_listener_running(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .listener
            .is_some()
    }

    pub async fn start_discovery(&self) -> AppResult<()> {
        let (cancel, already_running) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.discovery.is_some() {
                (None, true)
            } else {
                let cancel = Arc::new(AtomicBool::new(false));
                inner.discovery_cancel = Some(cancel.clone());
                (Some(cancel), false)
            }
        };
        if already_running {
            return Ok(());
        }
        let cancel = cancel.expect("未运行时必然构造取消标志");
        let (peers, app) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (inner.peers.clone(), inner.app.clone())
        };
        // 记忆地址（上次会话成功连接的 IP）：发现循环每轮对其主动单播探测，
        // 广播被 AP 隔离 / 热点网络丢弃时仍能互相发现（问题4）。
        let known = {
            let state = app.state::<crate::AppState>();
            let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library
                .sync_peers()?
                .into_iter()
                .filter_map(|record| {
                    let ip: std::net::IpAddr = record.address.parse().ok()?;
                    Some(SocketAddr::new(ip, discovery::DISCOVERY_PORT))
                })
                .collect::<Vec<_>>()
        };
        let handle = discovery::start(
            self.identity.clone(),
            peers,
            cancel,
            discovery::DISCOVERY_PORT,
            Some(app),
            known,
        )?;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.discovery = Some(handle);
        Ok(())
    }

    /// 直连探测指定地址（广播被网络隔离时的兜底入口）。
    ///
    /// 探测到的设备写入同一份发现表，后续连接 / SAS 配对与广播发现完全一致。
    pub async fn probe_peer(&self, host: &str) -> AppResult<DiscoveredPeer> {
        let peer = discovery::probe_peer(host, &self.identity).await?;
        let (app, current) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            {
                let mut peers = inner.peers.lock().unwrap_or_else(|e| e.into_inner());
                peers.insert(peer.device_id.clone(), peer.clone());
            }
            let now = chrono::Utc::now().timestamp();
            let current: Vec<(String, String)> = inner
                .peers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .filter(|p| now - p.last_seen <= discovery::PEER_TTL_SECS)
                .map(|p| (p.device_id.clone(), p.name.clone()))
                .collect();
            (inner.app.clone(), current)
        };
        let _ = app.emit(PEERS_CHANGED_EVENT, &current);
        Ok(peer)
    }

    pub fn stop_discovery(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cancel) = inner.discovery_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(handle) = inner.discovery.take() {
            handle.abort();
        }
    }

    pub async fn start_listener(&self) -> AppResult<()> {
        let already = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.listener.is_some()
        };
        if already {
            return Ok(());
        }
        let listener = TcpListener::bind(("0.0.0.0", TCP_PORT))
            .await
            .map_err(|e| AppError::Sync(format!("监听 TCP {} 端口失败: {e}", TCP_PORT)))?;
        let identity = self.identity.clone();
        let inner = self.inner.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let listener_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            loop {
                if listener_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let Ok((stream, _addr)) = listener.accept().await else {
                    break;
                };
                let identity = identity.clone();
                let inner = inner.clone();
                tokio::spawn(async move {
                    let _ = handle_inbound(stream, identity, inner).await;
                });
            }
        });
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.listener = Some(handle);
        guard.listener_cancel = Some(cancel);
        drop(guard);
        self.spawn_reconnect();
        Ok(())
    }

    pub fn stop_listener(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cancel) = inner.listener_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(handle) = inner.listener.take() {
            handle.abort();
        }
        if let Some(handle) = inner.reconnect.take() {
            handle.abort();
        }
        for handle in inner.connection_tasks.values() {
            handle.abort();
        }
        inner.connection_tasks.clear();
        inner.connections.clear();
        inner.pending.clear();
        inner.senders.clear();
        inner.offers.clear();
    }

    /// 主动连接已发现设备。返回是否需要 SAS 配对确认。
    pub async fn connect_peer(&self, device_id: &str) -> AppResult<ConnectResultDto> {
        let discovered = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let peers = inner.peers.lock().unwrap_or_else(|e| e.into_inner());
            peers
                .get(device_id)
                .filter(|p| discovery::is_fresh(p))
                .cloned()
        };
        // 发现列表里没有新鲜条目时回退到记忆地址（sync_peers.address）：
        // 重启后 / 广播不通时仍按上次成功连接的 IP 直连，配合重连循环实现
        // 「退出再启动默认自动连接」（类蓝牙回连）。握手仍用库表里的长期
        // 公钥验签，地址被换成别的设备也无法冒充。
        let peer = match discovered {
            Some(peer) => peer,
            None => self.persisted_peer(device_id)?,
        };

        let address = SocketAddr::new(peer.address.ip(), peer.tcp_port);
        let mut stream = tokio::time::timeout(
            Duration::from_secs(CONNECT_TIMEOUT_SECS),
            TcpStream::connect(address),
        )
        .await
        .map_err(|_| AppError::Sync(format!("连接对端超时: {address}")))?
        .map_err(|e| AppError::Sync(format!("连接对端失败: {e}")))?;
        let ephemeral = EphemeralKeyPair::generate()?;
        let my_ephemeral_pub = ephemeral.public().to_vec();
        let hello = HelloPayload {
            version: PROTOCOL_VERSION,
            device_id: self.identity.device_id.clone(),
            name: self.identity.name.clone(),
            tcp_port: TCP_PORT,
            public_key: STANDARD.encode(&self.identity.public_key),
            ephemeral_pub: ephemeral.public_b64(),
            signature: STANDARD.encode(self.identity.sign(&signed_message(
                &self.identity.device_id,
                ephemeral.public(),
            ))),
        };
        let payload = serde_json::to_vec(&hello)
            .map_err(|e| AppError::Sync(format!("编码握手包失败: {e}")))?;
        write_frame(&mut stream, FrameKind::Hello, false, 0, &payload).await?;

        let mut codec = FrameCodec::new();
        let mut queue = VecDeque::new();
        let frame = read_frame(&mut stream, &mut codec, &mut queue).await?;
        let peer_public_key = decode_b64(&peer.public_key, "对端长期公钥")?;
        let peer_name = peer.name.clone();

        match frame.kind {
            FrameKind::SessionReady => {
                let ready: SessionReadyPayload = serde_json::from_slice(&frame.payload)
                    .map_err(|e| AppError::Sync(format!("解码会话就绪包失败: {e}")))?;
                if ready.device_id != device_id || ready.public_key != peer.public_key {
                    return Err(AppError::Sync("对端身份与发现信息不一致".to_string()));
                }
                let ready_eph = decode_b64(&ready.ephemeral_pub, "对端临时公钥")?;
                if !DeviceIdentity::verify(
                    &peer_public_key,
                    &signed_message(&ready.device_id, &ready_eph),
                    &decode_b64(&ready.signature, "对端签名")?,
                ) {
                    return Err(AppError::Sync("对端长期身份签名无效".to_string()));
                }
                let shared = ephemeral.into_shared_secret(&ready_eph)?;
                let keys = derive_session_keys(
                    &shared,
                    &my_ephemeral_pub,
                    &ready_eph,
                    &self.identity.device_id,
                    device_id,
                )?;
                let cipher = SessionCipher::new(&keys, true)?;
                self.spawn_session(stream, peer, cipher);
                Ok(ConnectResultDto {
                    status: "paired".to_string(),
                    pairing_id: None,
                    sas: None,
                })
            }
            FrameKind::PairRequired => {
                let required: PairRequiredPayload = serde_json::from_slice(&frame.payload)
                    .map_err(|e| AppError::Sync(format!("解码配对请求失败: {e}")))?;
                if required.device_id != device_id {
                    return Err(AppError::Sync("配对请求设备 ID 不一致".to_string()));
                }
                if required.public_key != peer.public_key {
                    return Err(AppError::Sync("配对请求公钥与发现信息不一致".to_string()));
                }
                let peer_eph = decode_b64(&required.ephemeral_pub, "对端临时公钥")?;
                if !DeviceIdentity::verify(
                    &peer_public_key,
                    &signed_message(&required.device_id, &peer_eph),
                    &decode_b64(&required.signature, "配对请求签名")?,
                ) {
                    return Err(AppError::Sync("配对请求签名无效".to_string()));
                }
                let shared = ephemeral.into_shared_secret(&peer_eph)?;
                let sas = derive_sas(&shared, &my_ephemeral_pub, &peer_eph)?;
                if sas != required.sas {
                    return Err(AppError::Sync("配对码校验失败".to_string()));
                }
                let pairing_id = required.pairing_id.clone();
                let (control, receiver) = mpsc::unbounded_channel();
                {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner.pending.insert(
                        pairing_id.clone(),
                        PendingPairing {
                            peer_id: device_id.to_string(),
                            peer_name: peer_name.clone(),
                            peer_public_key,
                            my_ephemeral_pub: my_ephemeral_pub.clone(),
                            peer_ephemeral_pub: peer_eph,
                            shared_secret: shared,
                            sas: sas.clone(),
                            control,
                        },
                    );
                }
                let inner = self.inner.clone();
                let id = pairing_id.clone();
                let handle = tokio::spawn(async move {
                    let _ = run_pending(stream, codec, queue, receiver, id, inner, true).await;
                });
                {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner.connection_tasks.insert(device_id.to_string(), handle);
                }
                Ok(ConnectResultDto {
                    status: "pairing_required".to_string(),
                    pairing_id: Some(pairing_id),
                    sas: Some(sas),
                })
            }
            other => Err(AppError::Sync(format!("握手阶段收到意外帧: {:?}", other))),
        }
    }

    /// 发现列表不可用时的回退来源：`sync_peers` 表里最近一次成功连接的
    /// 记忆地址。没有记录 / 地址为空或非法时返回「设备不在线」错误。
    fn persisted_peer(&self, device_id: &str) -> AppResult<DiscoveredPeer> {
        let app = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.app.clone()
        };
        // 注意锁次序：先释放 inner 再取 library，避免与命令层
        // （library → sync）形成交叉持锁。
        let record = {
            let state = app.state::<crate::AppState>();
            let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library.sync_peer(device_id)
        };
        let record = record
            .filter(|r| !r.address.is_empty())
            .ok_or_else(|| AppError::Sync("设备不在线或已过期，请重新发现".to_string()))?;
        let ip: std::net::IpAddr = record
            .address
            .parse()
            .map_err(|_| AppError::Sync("设备记忆地址无效，请重新发现".to_string()))?;
        Ok(DiscoveredPeer {
            device_id: record.device_id,
            name: record.name,
            public_key: record.public_key,
            tcp_port: record.tcp_port,
            address: SocketAddr::new(ip, record.tcp_port),
            last_seen: record.last_seen,
        })
    }

    /// 用户确认 SAS 后派生会话密钥并通知连接任务切换为加密态。
    /// 返回的记录由命令层写入数据库；临时共享秘密不落盘。
    pub fn confirm_pairing(&self, pairing_id: &str, sas: &str) -> AppResult<SyncPairingRecord> {
        let pending = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.pending.get(pairing_id).cloned()
        }
        .ok_or_else(|| AppError::Sync("配对请求不存在或已过期".to_string()))?;
        if pending.sas != sas {
            return Err(AppError::Sync("配对码不匹配".to_string()));
        }
        let keys = derive_session_keys(
            &pending.shared_secret,
            &pending.my_ephemeral_pub,
            &pending.peer_ephemeral_pub,
            &self.identity.device_id,
            &pending.peer_id,
        )?;
        let paired = PairedPeer {
            device_id: pending.peer_id.clone(),
            name: pending.peer_name.clone(),
            public_key: pending.peer_public_key.clone(),
            paired_at: chrono::Utc::now().timestamp_millis(),
        };
        pending
            .control
            .send(ControlMessage::Confirm {
                keys: keys.clone(),
                pairing: paired.clone(),
            })
            .map_err(|_| AppError::Sync("配对连接已断开".to_string()))?;

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.pending.remove(pairing_id);
        inner
            .pairings
            .insert(pending.peer_id.clone(), paired.clone());
        // 连接状态由 run_session 真正建立加密会话后登记，避免对端未确认时
        // 前端误显示“已连接”。
        Ok(SyncPairingRecord {
            device_id: paired.device_id,
            name: paired.name,
            public_key: STANDARD.encode(&paired.public_key),
            paired_at: paired.paired_at,
        })
    }

    pub fn disconnect_peer(&self, device_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = inner.connection_tasks.remove(device_id) {
            handle.abort();
        }
        inner.connections.remove(device_id);
        inner
            .pending
            .retain(|_, pending| pending.peer_id != device_id);
        inner.senders.remove(device_id);
        inner.offers.retain(|_, offer| offer.peer_id != device_id);
        // 断开后清除去重记录：下次连接重新允许提醒（抑制记录保留，避免重连后回弹）
        let pairing_id = pairing_id_for(&inner.local_device_id, device_id);
        inner.last_emitted.remove(&pairing_id);
        inner.last_sent.remove(device_id);
    }

    pub fn forget_pairing(&self, device_id: &str) {
        self.disconnect_peer(device_id);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.pairings.remove(device_id);
        inner.handoff_suppress.remove(device_id);
        inner.yield_hold.remove(device_id);
    }

    fn spawn_session(&self, stream: TcpStream, peer: DiscoveredPeer, cipher: SessionCipher) {
        let inner = self.inner.clone();
        let peer_id = peer.device_id.clone();
        let task_peer_id = peer_id.clone();
        let handle = tokio::spawn(async move {
            let _ = run_session(stream, cipher, peer, inner.clone()).await;
            forget_connection(&inner, &task_peer_id);
        });
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = guard.connection_tasks.insert(peer_id, handle) {
            old.abort();
        }
    }

    fn spawn_reconnect(&self) {
        let previous = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reconnect
            .take();
        if let Some(handle) = previous {
            handle.abort();
        }
        let manager = self.clone();
        let handle = tokio::spawn(async move {
            let mut attempt = 0u32;
            loop {
                tokio::time::sleep(Duration::from_millis(reconnect_backoff_ms(attempt))).await;
                let targets: Vec<String> = {
                    let inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner
                        .pairings
                        .keys()
                        .filter(|id| !inner.connections.contains_key(*id))
                        .cloned()
                        .collect()
                };
                let mut connected = false;
                // 对所有已配对但未连接的设备并发尝试直连：热点/移动数据共享网络
                // 下单个超时不应阻塞整批重连，取第一个成功即可。
                let mut handles = Vec::new();
                for id in targets {
                    let mgr = manager.clone();
                    handles.push(tokio::spawn(async move {
                        let result = mgr.connect_peer(&id).await;
                        (id, result)
                    }));
                }
                for handle in handles {
                    if let Ok((_id, Ok(result))) = handle.await {
                        if result.status == "paired" {
                            connected = true;
                            break;
                        }
                    }
                }
                attempt = if connected {
                    0
                } else {
                    attempt.saturating_add(1)
                };
            }
        });
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.reconnect = Some(handle);
    }
}

fn forget_connection(inner: &Arc<Mutex<SyncInner>>, peer_id: &str) {
    let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
    guard.connections.remove(peer_id);
    guard.connection_tasks.remove(peer_id);
}

fn forget_pending(inner: &Arc<Mutex<SyncInner>>, pairing_id: &str) {
    inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pending
        .remove(pairing_id);
}

async fn write_frame(
    stream: &mut TcpStream,
    kind: FrameKind,
    encrypted: bool,
    seq: u32,
    payload: &[u8],
) -> AppResult<()> {
    let bytes = protocol::encode_frame(kind, encrypted, seq, payload)?;
    stream
        .write_all(&bytes)
        .await
        .map_err(|e| AppError::Sync(format!("发送协议帧失败: {e}")))
}

async fn read_frame(
    stream: &mut TcpStream,
    codec: &mut FrameCodec,
    queue: &mut VecDeque<Frame>,
) -> AppResult<Frame> {
    loop {
        if let Some(frame) = queue.pop_front() {
            return Ok(frame);
        }
        let mut buffer = [0u8; 4096];
        let len = stream
            .read(&mut buffer)
            .await
            .map_err(|e| AppError::Sync(format!("读取协议帧失败: {e}")))?;
        if len == 0 {
            return Err(AppError::Sync("对端已关闭连接".to_string()));
        }
        queue.extend(codec.push(&buffer[..len])?);
    }
}

async fn handle_inbound(
    stream: TcpStream,
    identity: Arc<DeviceIdentity>,
    inner: Arc<Mutex<SyncInner>>,
) -> AppResult<()> {
    let mut stream = stream;
    let mut codec = FrameCodec::new();
    let mut queue = VecDeque::new();
    let frame = read_frame(&mut stream, &mut codec, &mut queue).await?;
    if frame.kind != FrameKind::Hello {
        return Err(AppError::Sync("首个帧必须是 Hello".to_string()));
    }
    let hello: HelloPayload = serde_json::from_slice(&frame.payload)
        .map_err(|e| AppError::Sync(format!("解码 Hello 失败: {e}")))?;
    if hello.version != PROTOCOL_VERSION {
        return Err(AppError::Sync(format!(
            "不支持的对端协议版本: {}",
            hello.version
        )));
    }
    let peer_public_key = decode_b64(&hello.public_key, "对端长期公钥")?;
    let peer_eph = decode_b64(&hello.ephemeral_pub, "对端临时公钥")?;
    let signature = decode_b64(&hello.signature, "对端签名")?;
    if !DeviceIdentity::verify(
        &peer_public_key,
        &signed_message(&hello.device_id, &peer_eph),
        &signature,
    ) {
        return Err(AppError::Sync("对端长期身份签名无效".to_string()));
    }
    let address = stream
        .peer_addr()
        .map_err(|e| AppError::Sync(format!("读取对端地址失败: {e}")))?;
    let peer = DiscoveredPeer {
        device_id: hello.device_id.clone(),
        name: hello.name.clone(),
        public_key: hello.public_key.clone(),
        tcp_port: hello.tcp_port,
        address,
        last_seen: chrono::Utc::now().timestamp(),
    };
    {
        let guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut peers = guard.peers.lock().unwrap_or_else(|e| e.into_inner());
        peers.insert(peer.device_id.clone(), peer.clone());
    }

    let ephemeral = EphemeralKeyPair::generate()?;
    let my_ephemeral_pub = ephemeral.public().to_vec();
    let shared = ephemeral.into_shared_secret(&peer_eph)?;
    let trusted = {
        let guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .pairings
            .get(&hello.device_id)
            .is_some_and(|p| p.public_key == peer_public_key)
    };

    if trusted {
        let keys = derive_session_keys(
            &shared,
            &my_ephemeral_pub,
            &peer_eph,
            &identity.device_id,
            &hello.device_id,
        )?;
        let ready = SessionReadyPayload {
            device_id: identity.device_id.clone(),
            name: identity.name.clone(),
            public_key: STANDARD.encode(&identity.public_key),
            ephemeral_pub: STANDARD.encode(&my_ephemeral_pub),
            signature: STANDARD
                .encode(identity.sign(&signed_message(&identity.device_id, &my_ephemeral_pub))),
        };
        let payload = serde_json::to_vec(&ready)
            .map_err(|e| AppError::Sync(format!("编码会话就绪包失败: {e}")))?;
        write_frame(&mut stream, FrameKind::SessionReady, false, 0, &payload).await?;
        let cipher = SessionCipher::new(&keys, false)?;
        run_session(stream, cipher, peer, inner.clone()).await?;
        return Ok(());
    }

    let sas = derive_sas(&shared, &my_ephemeral_pub, &peer_eph)?;
    let pairing_id = pairing_id_for(&identity.device_id, &hello.device_id);
    let required = PairRequiredPayload {
        pairing_id: pairing_id.clone(),
        sas: sas.clone(),
        device_id: identity.device_id.clone(),
        name: identity.name.clone(),
        public_key: STANDARD.encode(&identity.public_key),
        ephemeral_pub: STANDARD.encode(&my_ephemeral_pub),
        signature: STANDARD
            .encode(identity.sign(&signed_message(&identity.device_id, &my_ephemeral_pub))),
    };
    let payload = serde_json::to_vec(&required)
        .map_err(|e| AppError::Sync(format!("编码配对请求失败: {e}")))?;
    write_frame(&mut stream, FrameKind::PairRequired, false, 0, &payload).await?;
    let (control, receiver) = mpsc::unbounded_channel();
    let (app, pending_dto) = {
        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending.insert(
            pairing_id.clone(),
            PendingPairing {
                peer_id: hello.device_id.clone(),
                peer_name: hello.name.clone(),
                peer_public_key,
                my_ephemeral_pub: my_ephemeral_pub.clone(),
                peer_ephemeral_pub: peer_eph,
                shared_secret: shared,
                sas: sas.clone(),
                control,
            },
        );
        (
            guard.app.clone(),
            PendingPairingDto {
                pairing_id: pairing_id.clone(),
                peer_id: hello.device_id.clone(),
                peer_name: hello.name.clone(),
                sas,
                confirmed: false,
            },
        )
    };
    // 让接收端全局弹窗展示 6 位配对码：用户点「确认」即完成配对。
    let _ = app.emit("sync://pairing-request", pending_dto);
    run_pending(stream, codec, queue, receiver, pairing_id, inner, false).await
}

/// 等待两侧 SAS 确认；确认后切换到加密会话。
async fn run_pending(
    mut stream: TcpStream,
    mut codec: FrameCodec,
    mut queue: VecDeque<Frame>,
    mut control: mpsc::UnboundedReceiver<ControlMessage>,
    pairing_id: String,
    inner: Arc<Mutex<SyncInner>>,
    is_initiator: bool,
) -> AppResult<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(PAIRING_TIMEOUT_SECS);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                forget_pending(&inner, &pairing_id);
                return Err(AppError::Sync("配对确认超时，请重新连接".to_string()));
            }
            message = control.recv() => {
                match message {
                    Some(ControlMessage::Confirm { keys, pairing }) => {
                        let mut cipher = SessionCipher::new(&keys, is_initiator)?;
                        let (seq, data) = cipher.encrypt(
                            FrameKind::SessionReady as u8,
                            pairing_id.as_bytes(),
                        )?;
                        write_frame(
                            &mut stream,
                            FrameKind::Encrypted,
                            true,
                            seq,
                            &data,
                        ).await?;
                        let peer = DiscoveredPeer {
                            device_id: pairing.device_id.clone(),
                            name: pairing.name.clone(),
                            public_key: STANDARD.encode(&pairing.public_key),
                            tcp_port: TCP_PORT,
                            address: stream.peer_addr().unwrap_or_else(|_| {
                                SocketAddr::from(([127, 0, 0, 1], TCP_PORT))
                            }),
                            last_seen: chrono::Utc::now().timestamp(),
                        };
                        return run_session(stream, cipher, peer, inner).await;
                    }
                    None => break,
                }
            }
            frame = read_frame(&mut stream, &mut codec, &mut queue) => {
                // 对端确认比本端早到时先收下帧，等本端确认后再建立会话。
                let _ = frame?;
            }
        }
    }
    Ok(())
}

async fn run_session(
    mut stream: TcpStream,
    mut cipher: SessionCipher,
    peer: DiscoveredPeer,
    inner: Arc<Mutex<SyncInner>>,
) -> AppResult<()> {
    let mut codec = FrameCodec::new();
    let mut queue = VecDeque::new();
    let mut ticker = tokio::time::interval(Duration::from_secs(HEARTBEAT_SECS));
    let peer_id = peer.device_id.clone();
    let peer_name = peer.name.clone();
    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<OutboundMessage>();
    // 首次 SAS 确认与已配对重连都必须在这里登记连接：此前只有 confirm_pairing
    // 写 connections，导致重启后 SessionReady 快速路径虽已建链却显示“暂无连接”，
    // 重连任务还会重复 connect_peer。
    let address = stream.peer_addr().unwrap_or(peer.address);
    {
        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.senders.insert(peer_id.clone(), outbound_tx.clone());
        guard.connections.insert(
            peer_id.clone(),
            ConnectionDto {
                peer_id: peer_id.clone(),
                peer_name: peer_name.clone(),
                address,
                connected_since: chrono::Utc::now().timestamp_millis(),
            },
        );
        // 「下次连接」到达：解除该对端的全部提示抑制，恢复续播提示（需求2）。
        // 30 分钟超时是连接一直不断开时的兜底；一旦真的重连，立即恢复提示。
        guard.yield_hold.remove(&peer_id);
        guard.handoff_suppress.remove(&peer_id);
        guard.last_sent.remove(&peer_id);
    }
    // 记忆本次会话的可达地址：重启 / 广播不通时 connect_peer 按它回退直连（问题3）。
    persist_session_address(&inner, &peer, address);

    let result = loop {
        tokio::select! {
            message = outbound_rx.recv() => {
                let Some(message) = message else { break Ok(()) };
                let (seq, data) = cipher.encrypt(message.kind, &message.payload)?;
                write_frame(&mut stream, FrameKind::Encrypted, true, seq, &data).await?;
            }
            frame = read_frame(&mut stream, &mut codec, &mut queue) => {
                let frame = frame?;
                if frame.kind != FrameKind::Encrypted {
                    continue;
                }
                let data = cipher.decrypt(frame.seq, &frame.payload)?;
                match data.first().copied() {
                    Some(kind) if kind == FrameKind::Heartbeat as u8 => {
                        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(connection) = guard.connections.get_mut(&peer_id) {
                            connection.connected_since = chrono::Utc::now().timestamp_millis();
                        }
                    }
                    Some(APP_PLAYBACK_SNAPSHOT) => {
                        let Ok(snapshot) =
                            serde_json::from_slice::<PlaybackSnapshotDto>(&data[1..])
                        else {
                            continue;
                        };
                        if snapshot.canonical_id.is_empty() || snapshot.sent_at <= 0 {
                            continue;
                        }
                        let mut offer = ResumeOfferDto {
                            offer_id: snapshot.offer_id,
                            peer_id: peer_id.clone(),
                            peer_name: peer_name.clone(),
                            canonical_id: snapshot.canonical_id,
                            title: snapshot.title,
                            artists: snapshot.artists,
                            album: snapshot.album,
                            position_ms: snapshot.position_ms,
                            duration_ms: snapshot.duration_ms,
                            status: snapshot.status,
                            sent_at: snapshot.sent_at,
                            play_mode: snapshot.play_mode,
                            upcoming: snapshot.upcoming,
                            identity_keys: snapshot.identity_keys,
                            played: snapshot.played.clone(),
                            stats: snapshot.stats,
                        };
                        let remote_playing = offer.status == "playing";
                        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                        let pairing_id = pairing_id_for(&guard.local_device_id, &peer_id);
                        if guard
                            .offers
                            .get(&pairing_id)
                            .is_some_and(|old| old.sent_at >= offer.sent_at)
                        {
                            continue;
                        }
                        // 同一曲目的后续快照：保留当前弹窗持有的 offer_id。
                        // 否则每 2s 刷新一次 ID，用户点确认时该提议已被新 ID 覆盖，
                        // 后端按 offer_id 找不到 → 界面误报「本机未找到对应曲目」。
                        if let Some(existing) = guard.offers.get(&pairing_id) {
                            if existing.canonical_id == offer.canonical_id {
                                offer.offer_id = existing.offer_id.clone();
                            }
                        }
                        let now = chrono::Utc::now().timestamp_millis();
                        // 同一配对同一曲目 5 分钟内只弹一次模态框（防御性保留）。
                        let duplicate = guard
                            .last_emitted
                            .get(&pairing_id)
                            .is_some_and(|(canonical, at)| {
                                canonical == &offer.canonical_id
                                    && now.saturating_sub(*at) < OFFER_EMIT_DEDUP_MS
                            });
                        // 接管后对端推回的任何快照都不再弹（按对端抑制，切歌也不提示）。
                        let suppressed = guard
                            .handoff_suppress
                            .get(&peer_id)
                            .is_some_and(|&until| now < until);
                        // 本机刚交给对端的歌曲被推回时：同样不弹回（按对端抑制）。
                        let echoed = guard
                            .last_sent
                            .get(&peer_id)
                            .is_some_and(|&at| now.saturating_sub(at) < HANDOFF_SUPPRESS_MS);
                        // 冷却期内已为这首歌提示过：不再重复刷轻提示。
                        let quiet_recent =
                            guard.last_quiet.get(&pairing_id).is_some_and(|(canonical, at)| {
                                canonical == &offer.canonical_id
                                    && now.saturating_sub(*at) < OFFER_QUIET_COOLDOWN_MS
                            });
                        guard.offers.insert(pairing_id.clone(), offer.clone());
                        // 问题2：让位 / 接管后该对端的提示全面静默（到下次连接为止）。
                        // 提议仍按上面无条件更新 —— 后台快照照常同步，
                        // 实验室面板随时可手动接管，只是不再打扰用户。
                        let held = guard.yield_hold.contains(&peer_id);
                        // 启动窗口内问一次「是否续播」；窗口之外改走轻提示，
                        // 让用户在不重启应用的情况下仍能一键接管（此前静默停播＝看起来像同步坏了）。
                        let prompt = if held {
                            OfferPrompt::Silent
                        } else {
                            decide_offer_prompt(&OfferPromptFlags {
                                remote_playing,
                                in_startup_window: now < guard.startup_prompt_until,
                                duplicate,
                                suppressed,
                                echoed,
                                quiet_recent,
                            })
                        };
                        match prompt {
                            OfferPrompt::Modal => {
                                guard.startup_prompt_until = 0;
                                guard
                                    .last_emitted
                                    .insert(pairing_id.clone(), (offer.canonical_id.clone(), now));
                            }
                            OfferPrompt::Quiet => {
                                guard
                                    .last_quiet
                                    .insert(pairing_id.clone(), (offer.canonical_id.clone(), now));
                            }
                            OfferPrompt::Silent => {}
                        }
                        // 静默统计合并：每 10 分钟一次（首次立即）。无论是否弹提示，
                        // 都让两端播放次数/已播放集合长期对齐，避免队列停在初始曲目。
                        let should_merge_stats = now.saturating_sub(guard.last_silent_stats_sync)
                            >= SILENT_STATS_SYNC_INTERVAL_MS;
                        if should_merge_stats {
                            guard.last_silent_stats_sync = now;
                        }
                        let app = guard.app.clone();
                        drop(guard);
                        if should_merge_stats {
                            silent_merge_peer_stats(&app, &offer);
                        }
                        match prompt {
                            OfferPrompt::Modal => {
                                let _ = app.emit(RESUME_OFFER_EVENT, offer);
                            }
                            OfferPrompt::Quiet => {
                                let _ = app.emit(RESUME_QUIET_EVENT, offer);
                            }
                            OfferPrompt::Silent => {}
                        }
                        // 对端已在播放：静默暂停本机，保证同一时刻只有一台设备出声。
                        // 刚接受过交接的一端由 suppressed 抑制，避免接管后立刻被对端停掉。
                        if remote_playing && !suppressed && pause_local_for_peer(&app) {
                            // 本机正在播放却为对端让位 = 对端已接管：此后该对端
                            // 的所有提示静默到下次连接（问题2）。
                            let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                            guard.yield_hold.insert(peer_id.clone());
                        }
                    }
                    // 配对确认帧（内层 3）与旧版本未知类型都静默忽略。
                    _ => {}
                }
            }
            _ = ticker.tick() => {
                let now = chrono::Utc::now().timestamp_millis().to_be_bytes();
                let (seq, data) = cipher.encrypt(FrameKind::Heartbeat as u8, &now)?;
                write_frame(&mut stream, FrameKind::Encrypted, true, seq, &data).await?;
            }
        }
    };

    {
        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .senders
            .get(&peer_id)
            .is_some_and(|sender| sender.same_channel(&outbound_tx))
        {
            guard.senders.remove(&peer_id);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_is_capped() {
        assert_eq!(reconnect_backoff_ms(0), 500);
        assert_eq!(reconnect_backoff_ms(1), 1_000);
        assert_eq!(reconnect_backoff_ms(4), 8_000);
        assert_eq!(reconnect_backoff_ms(99), 30_000);
    }

    #[test]
    fn pairing_id_is_order_independent() {
        assert_eq!(pairing_id_for("a", "b"), pairing_id_for("b", "a"));
    }

    fn flags(remote_playing: bool, in_startup_window: bool) -> OfferPromptFlags {
        OfferPromptFlags {
            remote_playing,
            in_startup_window,
            duplicate: false,
            suppressed: false,
            echoed: false,
            quiet_recent: false,
        }
    }

    #[test]
    fn startup_window_prompts_modally_once() {
        assert_eq!(
            decide_offer_prompt(&flags(true, true)),
            OfferPrompt::Modal,
            "启动窗口内应对端播放的提议弹模态框"
        );
        let duplicate = OfferPromptFlags {
            duplicate: true,
            ..flags(true, true)
        };
        assert_eq!(
            decide_offer_prompt(&duplicate),
            OfferPrompt::Silent,
            "启动窗口内同一曲目重复快照静默，不再逐首提示"
        );
    }

    #[test]
    fn outside_startup_window_is_silent() {
        // 运行期对端切歌不再逐首提示：快照用于静默互斥，接管入口在实验室面板。
        assert_eq!(
            decide_offer_prompt(&flags(true, false)),
            OfferPrompt::Silent
        );
        let repeated = OfferPromptFlags {
            quiet_recent: true,
            ..flags(true, false)
        };
        assert_eq!(decide_offer_prompt(&repeated), OfferPrompt::Silent);
    }

    #[test]
    fn ping_pong_and_paused_peer_never_prompt() {
        let suppressed = OfferPromptFlags {
            suppressed: true,
            ..flags(true, true)
        };
        let echoed = OfferPromptFlags {
            echoed: true,
            ..flags(true, true)
        };
        assert_eq!(decide_offer_prompt(&suppressed), OfferPrompt::Silent);
        assert_eq!(decide_offer_prompt(&echoed), OfferPrompt::Silent);
        assert_eq!(
            decide_offer_prompt(&flags(false, true)),
            OfferPrompt::Silent,
            "对端只是暂停时不打扰用户"
        );
    }
}
