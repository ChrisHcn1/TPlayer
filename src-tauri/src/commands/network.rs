//! 实验室·网络 NAS 支持命令（UPnP/DLNA + SMB2）。
//!
//! 能力随正式包编入（Cargo feature `lab-network` 默认开启），
//! 是否可用由 `config.lab.features["network-nas"]` 运行时门控：
//! 用户在实验室面板打开开关即可生效，无需重新构建。
//!
//! 命令对外使用本文件定义的 `NetworkServer` / `NetworkNode` DTO，
//! 避免 feature 关闭时公开签名引用被裁剪的 `crate::network` 类型。

#[cfg(feature = "lab-network")]
use std::collections::HashMap;
#[cfg(feature = "lab-network")]
use std::io::Write as _;
#[cfg(feature = "lab-network")]
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
#[cfg(feature = "lab-network")]
use sha2::{Digest as _, Sha256};
#[cfg(feature = "lab-network")]
use smb2::SmbClient;
use tauri::{AppHandle, State};
#[cfg(feature = "lab-network")]
use tauri::{Emitter, Manager};

#[cfg(feature = "lab-network")]
use crate::commands::lab::LabGuard;
use crate::error::{AppError, AppResult};
use crate::library::models::Track;
use crate::player::state::PlayContext;
#[cfg(feature = "lab-network")]
use crate::player::state::PlayContextSource;
#[cfg(feature = "lab-network")]
use crate::player::trace;
use crate::AppState;

// 与 src/lab/registry.ts 的功能 id 必须一致；Cargo feature 仍叫 lab-network。
const LAB_ID: &str = "network-nas";

/// SMB 连接参数（SMB 命令用）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmbConnectRequest {
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
}

/// SMB share 浏览参数
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmbBrowseRequest {
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    pub share: String,
    #[serde(default)]
    pub path: String,
}

/// WebDAV 连接参数（目录浏览与播放共用）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDavConnectRequest {
    /// 完整目录 URL，例如 https://172.18.0.21:5006/music/
    pub url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// 群晖等 NAS 常用自签证书；默认关闭，用户显式勾选后才放行
    #[serde(default)]
    pub allow_insecure: bool,
}

/// 发现到的媒体服务器（与 `crate::network::MediaServer` 同构）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkServer {
    pub id: String,
    pub name: String,
    pub source: String,
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub description_url: Option<String>,
    #[serde(default)]
    pub control_url: Option<String>,
    #[serde(default)]
    pub uuid: Option<String>,
}

/// 媒体目录条目（DLNA Browse / SMB 目录列表同构）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkNode {
    pub uri: String,
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub mime: String,
    pub source: String,
    pub browsable: bool,
    #[serde(default)]
    pub stream_url: Option<String>,
    #[serde(default)]
    pub share: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
}

/// 网络曲目起播结果：临时曲目对象 + 单曲播放上下文。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabPlayResult {
    pub track: Track,
    pub context: PlayContext,
}

/// 网络曲目预加载结果（只缓存，不起播）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkPrepareResult {
    pub track_id: String,
    pub local_path: String,
    pub file_size: u64,
    /// true = 缓存命中，未重新下载
    pub cached: bool,
}

#[cfg(feature = "lab-network")]
impl From<crate::network::MediaServer> for NetworkServer {
    fn from(value: crate::network::MediaServer) -> Self {
        Self {
            id: value.id,
            name: value.name,
            source: value.source,
            host: value.host,
            port: value.port,
            description_url: value.description_url,
            control_url: value.control_url,
            uuid: value.uuid,
        }
    }
}

#[cfg(feature = "lab-network")]
impl From<NetworkServer> for crate::network::MediaServer {
    fn from(value: NetworkServer) -> Self {
        Self {
            id: value.id,
            name: value.name,
            source: value.source,
            host: value.host,
            port: value.port,
            description_url: value.description_url,
            control_url: value.control_url,
            uuid: value.uuid,
        }
    }
}

#[cfg(feature = "lab-network")]
impl From<crate::network::MediaNode> for NetworkNode {
    fn from(value: crate::network::MediaNode) -> Self {
        Self {
            uri: value.uri,
            title: value.title,
            artist: value.artist,
            album: value.album,
            duration_ms: value.duration_ms,
            mime: value.mime,
            source: value.source,
            browsable: value.browsable,
            stream_url: value.stream_url,
            share: value.share,
            path: value.path,
        }
    }
}

// ──────────────────────────────────────────────────────────────────
// Feature-disabled 桩：签名与真实实现完全一致，保证前端调用形态稳定
// ──────────────────────────────────────────────────────────────────
#[cfg(not(feature = "lab-network"))]
mod disabled {
    use super::*;

    #[tauri::command]
    pub fn lab_network_discover(_state: State<'_, AppState>) -> AppResult<Vec<NetworkServer>> {
        Err(AppError::LabFeatureDisabled(LAB_ID))
    }

    #[tauri::command]
    pub fn lab_network_browse(
        _state: State<'_, AppState>,
        _server: NetworkServer,
        _path: String,
    ) -> AppResult<Vec<NetworkNode>> {
        Err(AppError::LabFeatureDisabled(LAB_ID))
    }

    #[tauri::command]
    pub fn lab_network_search(
        _state: State<'_, AppState>,
        _server: NetworkServer,
        _query: String,
    ) -> AppResult<Vec<NetworkNode>> {
        Err(AppError::LabFeatureDisabled(LAB_ID))
    }

    #[tauri::command]
    pub async fn lab_smb_connect(
        _state: State<'_, AppState>,
        _req: SmbConnectRequest,
    ) -> AppResult<Vec<NetworkServer>> {
        Err(AppError::LabFeatureDisabled(LAB_ID))
    }

    #[tauri::command]
    pub async fn lab_smb_list_dir(
        _state: State<'_, AppState>,
        _req: SmbBrowseRequest,
    ) -> AppResult<Vec<NetworkNode>> {
        Err(AppError::LabFeatureDisabled(LAB_ID))
    }

    #[tauri::command]
    pub async fn lab_webdav_list_dir(
        _state: State<'_, AppState>,
        _req: WebDavConnectRequest,
    ) -> AppResult<Vec<NetworkNode>> {
        Err(AppError::LabFeatureDisabled(LAB_ID))
    }

    #[tauri::command]
    pub async fn lab_network_prepare(
        _state: State<'_, AppState>,
        _node: NetworkNode,
        _server: NetworkServer,
        _smb: Option<SmbConnectRequest>,
        _webdav: Option<WebDavConnectRequest>,
    ) -> AppResult<NetworkPrepareResult> {
        Err(AppError::LabFeatureDisabled(LAB_ID))
    }

    #[tauri::command]
    pub async fn lab_network_play(
        _app: AppHandle,
        _state: State<'_, AppState>,
        _node: NetworkNode,
        _server: NetworkServer,
        _smb: Option<SmbConnectRequest>,
        _webdav: Option<WebDavConnectRequest>,
        _context: Option<PlayContext>,
    ) -> AppResult<LabPlayResult> {
        Err(AppError::LabFeatureDisabled(LAB_ID))
    }
}

// ──────────────────────────────────────────────────────────────────
// Feature-enabled 真实实现
// ──────────────────────────────────────────────────────────────────
#[cfg(feature = "lab-network")]
mod enabled {
    use super::*;
    use crate::network;
    use lofty::file::{AudioFile as _, TaggedFileExt as _};

    type SmbSession = Arc<tokio::sync::Mutex<SmbClient>>;
    static SMB_SESSIONS: OnceLock<std::sync::Mutex<HashMap<String, SmbSession>>> = OnceLock::new();

    fn smb_sessions() -> &'static std::sync::Mutex<HashMap<String, SmbSession>> {
        SMB_SESSIONS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
    }

    fn effective_port(port: u16) -> u16 {
        if port == 0 {
            445
        } else {
            port
        }
    }

    fn session_key(host: &str, port: u16, username: &str) -> String {
        format!("{}@{}:{}", username, host, effective_port(port))
    }

    async fn smb_session(req: &SmbConnectRequest) -> AppResult<SmbSession> {
        let key = session_key(&req.host, req.port, &req.username);
        if let Some(existing) = smb_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
        {
            return Ok(existing);
        }

        let client = network::smb::connect(&req.host, req.port, &req.username, &req.password)
            .await
            .map_err(|e| AppError::Network(e.to_string()))?;
        let session = Arc::new(tokio::sync::Mutex::new(client));
        smb_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, session.clone());
        Ok(session)
    }

    #[tauri::command]
    pub async fn lab_network_discover(state: State<'_, AppState>) -> AppResult<Vec<NetworkServer>> {
        LabGuard::require(&state, LAB_ID)?;
        let servers = network::ssdp::discover_media_servers(5000)
            .await
            .map_err(|e| AppError::Network(e.to_string()))?;
        Ok(servers.into_iter().map(Into::into).collect())
    }

    #[tauri::command]
    pub async fn lab_network_browse(
        state: State<'_, AppState>,
        server: NetworkServer,
        path: String,
    ) -> AppResult<Vec<NetworkNode>> {
        LabGuard::require(&state, LAB_ID)?;
        let object_id = dlna_object_id(&path);
        let nodes = network::dlna_content::browse(&server.into(), &object_id, 0, 200)
            .await
            .map_err(|e| AppError::Network(e.to_string()))?;
        Ok(nodes.into_iter().map(Into::into).collect())
    }

    #[tauri::command]
    pub async fn lab_network_search(
        state: State<'_, AppState>,
        server: NetworkServer,
        query: String,
    ) -> AppResult<Vec<NetworkNode>> {
        LabGuard::require(&state, LAB_ID)?;
        // UPnP SearchCriteria 用双引号包裹字面量，先剔除会破坏语法的字符。
        let safe_query = query.replace(['"', '\\'], "");
        let nodes = network::dlna_content::search(&server.into(), &safe_query, 0, 100)
            .await
            .map_err(|e| AppError::Network(e.to_string()))?;
        Ok(nodes.into_iter().map(Into::into).collect())
    }

    #[tauri::command]
    pub async fn lab_smb_connect(
        state: State<'_, AppState>,
        req: SmbConnectRequest,
    ) -> AppResult<Vec<NetworkServer>> {
        LabGuard::require(&state, LAB_ID)?;
        let mut client = network::smb::connect(&req.host, req.port, &req.username, &req.password)
            .await
            .map_err(|e| AppError::Network(e.to_string()))?;
        let shares = network::smb::list_shares(&mut client, &req.host)
            .await
            .map_err(|e| AppError::Network(e.to_string()))?;
        let key = session_key(&req.host, req.port, &req.username);
        smb_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, Arc::new(tokio::sync::Mutex::new(client)));
        Ok(shares.into_iter().map(Into::into).collect())
    }

    #[tauri::command]
    pub async fn lab_smb_list_dir(
        state: State<'_, AppState>,
        req: SmbBrowseRequest,
    ) -> AppResult<Vec<NetworkNode>> {
        LabGuard::require(&state, LAB_ID)?;
        let connect = SmbConnectRequest {
            host: req.host.clone(),
            port: req.port,
            username: req.username.clone(),
            password: req.password.clone(),
        };
        let session = smb_session(&connect).await?;
        let mut client = session.lock().await;
        let nodes = network::smb::list_dir(&mut client, &req.host, &req.share, &req.path)
            .await
            .map_err(|e| AppError::Network(e.to_string()))?;
        Ok(nodes.into_iter().map(Into::into).collect())
    }

    #[tauri::command]
    pub async fn lab_webdav_list_dir(
        state: State<'_, AppState>,
        req: WebDavConnectRequest,
    ) -> AppResult<Vec<NetworkNode>> {
        LabGuard::require(&state, LAB_ID)?;
        let nodes =
            network::webdav::list_dir(&req.url, &req.username, &req.password, req.allow_insecure)
                .await
                .map_err(|e| AppError::Network(e.to_string()))?;
        Ok(nodes.into_iter().map(Into::into).collect())
    }

    #[tauri::command]
    pub async fn lab_webdav_scan(
        app: AppHandle,
        state: State<'_, AppState>,
        req: WebDavConnectRequest,
    ) -> AppResult<usize> {
        LabGuard::require(&state, LAB_ID)?;
        let mut pending = vec![req.url.clone()];
        let mut files: Vec<(String, String)> = Vec::new();
        while let Some(url) = pending.pop() {
            let nodes =
                network::webdav::list_dir(&url, &req.username, &req.password, req.allow_insecure)
                    .await
                    .map_err(|e| AppError::Network(e.to_string()))?;
            for node in nodes {
                // 群晖 #recycle / #snapshot / @eaDir 等目录在无网同步续播扫描时也走这里，
                // 必须和本地扫描使用同一套垃圾路径判定，否则会入库 250 首必失败的死曲目。
                if crate::library::scan::is_junk_path(std::path::Path::new(&node.uri)) {
                    continue;
                }
                if node.browsable {
                    if let Some(url) = node.stream_url.clone() {
                        if crate::library::scan::is_junk_path(std::path::Path::new(&url)) {
                            continue;
                        }
                        pending.push(url);
                    }
                } else {
                    files.push((node.uri.clone(), node.title.clone()));
                }
            }
        }

        let mut tracks = Vec::with_capacity(files.len());
        for (uri, title) in files {
            let ext = uri.rsplit('.').next().unwrap_or("").to_lowercase();
            if !crate::library::scan::ext_supported(std::path::Path::new(&format!("x.{ext}"))) {
                continue;
            }
            let id = {
                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                h.update(uri.as_bytes());
                format!("webdav-{:x}", h.finalize())
            };
            tracks.push(Track {
                id,
                title: if title.trim().is_empty() {
                    uri.rsplit('/')
                        .next()
                        .unwrap_or("Unknown Title")
                        .to_string()
                } else {
                    title
                },
                artists: vec![],
                album: String::new(),
                album_id: None,
                duration: 0.0,
                track_number: None,
                year: None,
                file_path: uri,
                file_size: 0,
                format: ext,
                bitrate: None,
                sample_rate: None,
                codec: None,
                codec_profile: None,
                rating: None,
                genre: None,
                composer: None,
                disc_number: None,
                has_cover: false,
                replaygain_db: None,
                replaygain_peak: None,
                replaygain_album_db: None,
                replaygain_album_peak: None,
                added_at: chrono::Utc::now().timestamp(),
                modified_at: 0,
                is_cue: false,
                cue_offset: None,
                cue_source: None,
                is_sacd: false,
                sacd_track_index: 0,
                sacd_area: None,
                sacd_dsd_rate: None,
                metadata_pending: true,
                iso_placeholder: false,
            });
        }

        let count = tracks.len();
        {
            let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library.apply_scan(&tracks, &[])?;
        }
        let _ = app;
        Ok(count)
    }

    #[tauri::command]
    pub async fn lab_smb_scan(
        app: AppHandle,
        state: State<'_, AppState>,
        req: SmbBrowseRequest,
    ) -> AppResult<usize> {
        LabGuard::require(&state, LAB_ID)?;
        let connect = SmbConnectRequest {
            host: req.host.clone(),
            port: req.port,
            username: req.username.clone(),
            password: req.password.clone(),
        };
        let session = smb_session(&connect).await?;
        let mut pending: Vec<(String, String)> = vec![(req.share.clone(), req.path.clone())];
        let mut files: Vec<(String, String)> = Vec::new();
        while let Some((share, path)) = pending.pop() {
            let mut client = session.lock().await;
            let nodes = network::smb::list_dir(&mut client, &req.host, &share, &path)
                .await
                .map_err(|e| AppError::Network(e.to_string()))?;
            drop(client);
            for node in nodes {
                if node.browsable {
                    pending.push((share.clone(), node.path.clone().unwrap_or_default()));
                } else {
                    files.push((node.uri.clone(), node.title.clone()));
                }
            }
        }

        let mut tracks = Vec::with_capacity(files.len());
        for (uri, title) in files {
            let ext = uri.rsplit('.').next().unwrap_or("").to_lowercase();
            if !crate::library::scan::ext_supported(std::path::Path::new(&format!("x.{ext}"))) {
                continue;
            }
            let id = {
                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                h.update(uri.as_bytes());
                format!("smb-{:x}", h.finalize())
            };
            tracks.push(Track {
                id,
                title: if title.trim().is_empty() {
                    uri.rsplit('/')
                        .next()
                        .unwrap_or("Unknown Title")
                        .to_string()
                } else {
                    title
                },
                artists: vec![],
                album: String::new(),
                album_id: None,
                duration: 0.0,
                track_number: None,
                year: None,
                file_path: uri,
                file_size: 0,
                format: ext,
                bitrate: None,
                sample_rate: None,
                codec: None,
                codec_profile: None,
                rating: None,
                genre: None,
                composer: None,
                disc_number: None,
                has_cover: false,
                replaygain_db: None,
                replaygain_peak: None,
                replaygain_album_db: None,
                replaygain_album_peak: None,
                added_at: chrono::Utc::now().timestamp(),
                modified_at: 0,
                is_cue: false,
                cue_offset: None,
                cue_source: None,
                is_sacd: false,
                sacd_track_index: 0,
                sacd_area: None,
                sacd_dsd_rate: None,
                metadata_pending: true,
                iso_placeholder: false,
            });
        }

        let count = tracks.len();
        {
            let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library.apply_scan(&tracks, &[])?;
        }
        let _ = app;
        Ok(count)
    }

    fn cleanup_network_cache(dir: std::path::PathBuf, max_bytes: u64) {
        let mut entries: Vec<(std::path::PathBuf, std::time::SystemTime, u64)> = Vec::new();
        let mut total: u64 = 0;
        if let Ok(read) = std::fs::read_dir(&dir) {
            for item in read.flatten() {
                let path = item.path();
                if !path.is_file() {
                    continue;
                }
                if let Ok(meta) = std::fs::metadata(&path) {
                    let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    total += meta.len();
                    entries.push((path, mtime, meta.len()));
                }
            }
        }
        if total <= max_bytes {
            return;
        }
        entries.sort_by_key(|e| e.1);
        let target = (max_bytes as f64 * 0.8) as u64;
        let mut current = total;
        for (path, _, size) in entries {
            if current <= target {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                current = current.saturating_sub(size);
            }
        }
    }

    #[tauri::command]
    pub async fn lab_network_prepare(
        state: State<'_, AppState>,
        node: NetworkNode,
        server: NetworkServer,
        smb: Option<SmbConnectRequest>,
        webdav: Option<WebDavConnectRequest>,
    ) -> AppResult<NetworkPrepareResult> {
        LabGuard::require(&state, LAB_ID)?;
        let started = std::time::Instant::now();
        trace::log(format!(
            "[prefetch] 开始 source={} title={} uri={}",
            node.source, node.title, node.uri
        ));
        let (path, file_size, cached) =
            prepare_local_file(&node, &server, smb.as_ref(), webdav.as_ref()).await?;
        trace::log(format!(
            "[prefetch] 完成 cached={} size={} 耗时 {}ms path={}",
            cached,
            file_size,
            started.elapsed().as_millis(),
            path.display()
        ));
        // 缓存 LRU：超过 2GB 时按 mtime 删除最旧文件，保留 80%。
        cleanup_network_cache(
            std::env::temp_dir().join("tplayer-lab-network"),
            2 * 1024 * 1024 * 1024,
        );
        Ok(NetworkPrepareResult {
            track_id: track_id_for(&node),
            local_path: path.to_string_lossy().to_string(),
            file_size,
            cached,
        })
    }

    #[tauri::command]
    pub async fn lab_network_play(
        app: AppHandle,
        state: State<'_, AppState>,
        node: NetworkNode,
        server: NetworkServer,
        smb: Option<SmbConnectRequest>,
        webdav: Option<WebDavConnectRequest>,
        context: Option<PlayContext>,
    ) -> AppResult<LabPlayResult> {
        LabGuard::require(&state, LAB_ID)?;
        let started = std::time::Instant::now();
        trace::log(format!(
            "[net-play] 开始 source={} title={} uri={}",
            node.source, node.title, node.uri
        ));
        let (local_path, file_size, _) =
            prepare_local_file(&node, &server, smb.as_ref(), webdav.as_ref()).await?;
        trace::log(format!(
            "[net-play] 缓存就绪 size={} 已用 {}ms path={}",
            file_size,
            started.elapsed().as_millis(),
            local_path.display()
        ));
        let track = build_track(&node, &local_path, file_size);
        // 前端从曲库列表起播时会带来真实队列；实验室单曲入口没有上下文，退回单曲。
        // 后端持有与前端一致的上下文后，playback://queue-refresh 才不会把队列缩成一首。
        let context = context.unwrap_or_else(|| PlayContext {
            source: PlayContextSource::Playlist,
            source_id: Some(LAB_ID.to_string()),
            track_ids: vec![track.id.clone()],
            remote_only: Vec::new(),
            played: Vec::new(),
            remote_only: Vec::new(),
            played: Vec::new(),
        });

        let track_for_player = track.clone();
        let context_for_player = context.clone();
        let app_for_player = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app_for_player.state::<AppState>().inner();
            let mut player = state.player.lock().unwrap_or_else(|e| e.into_inner());
            player.play_network_track(&track_for_player, context_for_player, &app_for_player)
        })
        .await
        .map_err(|e| AppError::Player(format!("网络播放任务执行失败: {e}")))??;

        // 队列已在后端切换，前端第二窗口（悬浮歌词 / 工作台）也要同步。
        let _ = app.emit("playback://queue-refresh", context.clone());

        Ok(LabPlayResult { track, context })
    }

    fn dlna_object_id(path: &str) -> String {
        if path.is_empty() {
            return "0".to_string();
        }
        if let Some(rest) = path.strip_prefix("upnp://") {
            return rest.rsplit('/').next().unwrap_or("0").to_string();
        }
        path.to_string()
    }

    fn parse_smb_uri(uri: &str) -> Option<(String, String, String)> {
        let rest = uri.strip_prefix("smb://")?;
        let mut parts = rest.splitn(3, '/');
        let host = parts.next()?.to_string();
        let share = parts.next()?.to_string();
        let path = parts.next().unwrap_or("").to_string();
        if host.is_empty() || share.is_empty() {
            return None;
        }
        Some((host, share, path))
    }

    /// 只接受白名单内的音频扩展名，避免把 DLNA 曲名或数字 object id 误当成扩展名。
    fn audio_ext_from_path(path: &str) -> Option<String> {
        let name = path.split(['?', '#']).next()?.rsplit('/').next()?;
        let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
        if (1..=8).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && crate::library::scan::SUPPORTED_EXT.contains(&ext.as_str())
        {
            Some(ext)
        } else {
            None
        }
    }

    fn extension_for(node: &NetworkNode, url: Option<&str>) -> String {
        if let Some(ext) = audio_ext_from_path(&node.uri)
            .or_else(|| url.and_then(audio_ext_from_path))
            .or_else(|| audio_ext_from_path(&node.title))
        {
            return ext;
        }
        match node.mime.as_str() {
            "audio/mpeg" => "mp3",
            "audio/flac" => "flac",
            "audio/wav" | "audio/x-wav" => "wav",
            "audio/mp4" | "audio/m4a" => "m4a",
            "audio/ogg" => "ogg",
            "audio/dsf" => "dsf",
            "audio/dff" => "dff",
            _ => "bin",
        }
        .to_string()
    }

    fn track_id_for(node: &NetworkNode) -> String {
        // 网络扫描入库与单曲播放必须使用同一 ID，否则预加载命中后队列会断链。
        let prefix = match node.source.as_str() {
            "webdav" => "webdav",
            "smb" => "smb",
            _ => "labnet",
        };
        let mut hasher = Sha256::new();
        hasher.update(node.uri.as_bytes());
        if prefix == "labnet" {
            if let Some(url) = node.stream_url.as_deref() {
                hasher.update(url.as_bytes());
            }
        }
        let digest = hasher.finalize();
        format!("{prefix}-{digest:x}")
    }

    fn now_secs() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    fn build_track(node: &NetworkNode, path: &std::path::Path, file_size: u64) -> Track {
        let now = now_secs();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_uppercase();

        // 探测已落盘的缓存文件：DLNA / SMB / WebDAV 扫描出的节点元数据常是占位值
        // （时长 0、艺术家/专辑为空），真正的信息在音频文件标签与流属性里。
        // 起播前探测一次，让返回的 Track 携带真实元数据供前端回填。
        let mut duration = node.duration_ms as f64 / 1000.0;
        let mut bitrate = None;
        let mut sample_rate = None;
        let mut codec = None;
        let mut has_cover = false;
        if let Ok(tagged) = lofty::read_from_path(path) {
            let props = tagged.properties();
            let probed = props.duration().as_secs_f64();
            if probed > 0.0 {
                duration = probed;
            }
            bitrate = props.audio_bitrate();
            sample_rate = props.sample_rate();
            has_cover = tagged
                .primary_tag()
                .map(|tag| !tag.pictures().is_empty())
                .unwrap_or(false);
        }
        // lofty 读不出时长（DSD/APE 等）时用 ffprobe 兜底
        if duration <= 0.0 {
            duration = crate::player::engine::probe_duration(path).unwrap_or(0.0);
        }
        if codec.is_none() && !ext.is_empty() {
            codec = Some(ext.to_ascii_lowercase());
        }

        Track {
            id: track_id_for(node),
            title: node.title.clone(),
            artists: if node.artist.trim().is_empty() {
                Vec::new()
            } else {
                vec![node.artist.clone()]
            },
            album: node.album.clone(),
            album_id: None,
            duration,
            track_number: None,
            year: None,
            file_path: path.to_string_lossy().to_string(),
            file_size,
            format: ext,
            bitrate,
            sample_rate,
            codec,
            codec_profile: None,
            rating: None,
            genre: None,
            composer: None,
            disc_number: None,
            has_cover,
            replaygain_db: None,
            replaygain_peak: None,
            replaygain_album_db: None,
            replaygain_album_peak: None,
            added_at: now,
            modified_at: now,
            is_cue: false,
            cue_offset: None,
            cue_source: None,
            is_sacd: false,
            sacd_track_index: 0,
            sacd_area: None,
            sacd_dsd_rate: None,
            metadata_pending: false,
            iso_placeholder: false,
        }
    }

    /// 还原 WebDAV 下载 URL 的真实 scheme。
    ///
    /// 曲库里只存 `webdav://host:port/path`（生成时丢弃了 http/https），
    /// 前端据 URI 重建的 `stream_url` 固定写成 `http://`。对群晖等 https
    /// WebDAV（如 5006 端口）会把明文 HTTP 打到 TLS 端口而连接失败。
    /// 凭据 `webdav.url` 保存了用户实际连接时带的 scheme / host / port，
    /// 这里用它校正 node.stream_url：仅替换 scheme（与 host:port 一致性已核对），
    /// 保留 URI 里的绝对路径；无凭据或 host 不匹配时原样返回 stream_url。
    fn webdav_download_url(stream_url: &str, webdav: Option<&WebDavConnectRequest>) -> String {
        let Some(base) = webdav.map(|w| w.url.trim()).filter(|u| !u.is_empty()) else {
            return stream_url.to_string();
        };
        let (Ok(base_url), Ok(item_url)) =
            (reqwest::Url::parse(base), reqwest::Url::parse(stream_url))
        else {
            return stream_url.to_string();
        };
        // host（含端口）必须一致，避免把 A 服务器的认证/schema 套到 B 服务器。
        if base_url.host_str() != item_url.host_str() || base_url.port() != item_url.port() {
            return stream_url.to_string();
        }
        let mut fixed = item_url.clone();
        if fixed.set_scheme(base_url.scheme()).is_err() {
            return stream_url.to_string();
        }
        fixed.to_string()
    }

    fn webdav_client(req: Option<&WebDavConnectRequest>) -> AppResult<reqwest::Client> {
        let mut builder = reqwest::Client::builder().timeout(std::time::Duration::from_secs(300));
        if req.map(|r| r.allow_insecure).unwrap_or(false) {
            builder = builder
                .danger_accept_invalid_certs(true)
                .danger_accept_invalid_hostnames(true);
        }
        builder
            .build()
            .map_err(|e| AppError::Network(e.to_string()))
    }

    async fn prepare_local_file(
        node: &NetworkNode,
        server: &NetworkServer,
        smb: Option<&SmbConnectRequest>,
        webdav: Option<&WebDavConnectRequest>,
    ) -> AppResult<(std::path::PathBuf, u64, bool)> {
        let ext = extension_for(node, node.stream_url.as_deref());
        let dir = std::env::temp_dir().join("tplayer-lab-network");
        std::fs::create_dir_all(&dir)
            .map_err(|e| AppError::Network(format!("无法创建网络缓存目录: {e}")))?;
        let path = dir.join(format!("{}.{}", track_id_for(node), ext));
        let part_path = dir.join(format!("{}.{}.part", track_id_for(node), ext));
        // 预加载与起播共用同一缓存：已有完整缓存时直接命中，避免重复占用带宽。
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.is_file() && meta.len() > 0 {
                // 刷新 mtime：命中即"最近使用"，避免预加载后正在播放的文件被 LRU 误删。
                let now = filetime::FileTime::now();
                let _ = filetime::set_file_mtime(&path, now);
                trace::log(format!(
                    "[cache] 命中 source={} size={} path={}",
                    node.source,
                    meta.len(),
                    path.display()
                ));
                return Ok((path, meta.len(), true));
            }
        }
        // 目标存在但为空（上次异常中断）时清掉，避免 Windows 下 rename 失败。
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&part_path);
        let download_started = std::time::Instant::now();
        trace::log(format!(
            "[cache] 下载 source={} title={} uri={} → {}",
            node.source, node.title, node.uri, part_path.display()
        ));

        let size = match node.source.as_str() {
            "upnp" => {
                let url = node
                    .stream_url
                    .as_deref()
                    .ok_or_else(|| AppError::Network("DLNA item has no stream URL".into()))?;
                let mut response = reqwest::Client::new()
                    .get(url)
                    .timeout(std::time::Duration::from_secs(300))
                    .send()
                    .await
                    .map_err(|e| AppError::Network(e.to_string()))?;
                let mut file = std::fs::File::create(&part_path)
                    .map_err(|e| AppError::Network(format!("无法写入网络缓存: {e}")))?;
                let mut total = 0u64;
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|e| AppError::Network(e.to_string()))?
                {
                    file.write_all(&chunk)
                        .map_err(|e| AppError::Network(format!("无法写入网络缓存: {e}")))?;
                    total += chunk.len() as u64;
                }
                file.flush()
                    .map_err(|e| AppError::Network(format!("无法写入网络缓存: {e}")))?;
                drop(file);
                total
            }
            "smb" => {
                let parsed = parse_smb_uri(&node.uri);
                let share = node
                    .share
                    .clone()
                    .or_else(|| parsed.as_ref().map(|(_, share, _)| share.clone()))
                    .ok_or_else(|| AppError::Network("SMB share is missing".into()))?;
                let rel_path = node
                    .path
                    .clone()
                    .or_else(|| parsed.as_ref().map(|(_, _, path)| path.clone()))
                    .unwrap_or_default();
                let connect = smb.cloned().unwrap_or_else(|| SmbConnectRequest {
                    host: server.host.clone(),
                    port: server.port,
                    username: String::new(),
                    password: String::new(),
                });
                let session = smb_session(&connect).await?;
                let mut client = session.lock().await;
                let bytes = network::smb::read_file(&mut client, &share, &rel_path)
                    .await
                    .map_err(|e| AppError::Network(e.to_string()))?;
                std::fs::write(&part_path, &bytes)
                    .map_err(|e| AppError::Network(format!("无法写入网络缓存: {e}")))?;
                bytes.len() as u64
            }
            "webdav" => {
                let stream_url = node
                    .stream_url
                    .as_deref()
                    .ok_or_else(|| AppError::Network("WebDAV item has no stream URL".into()))?;
                let url = webdav_download_url(stream_url, webdav);
                let client = webdav_client(webdav)?;
                let mut request = client.get(&url);
                if let Some(auth) = webdav {
                    if !auth.username.is_empty() {
                        request = request.basic_auth(&auth.username, Some(&auth.password));
                    }
                }
                let mut response = request
                    .send()
                    .await
                    .map_err(|e| AppError::Network(e.to_string()))?;
                if !response.status().is_success() {
                    return Err(AppError::Network(format!(
                        "WebDAV 下载返回 {}",
                        response.status()
                    )));
                }
                let mut file = std::fs::File::create(&part_path)
                    .map_err(|e| AppError::Network(format!("无法写入网络缓存: {e}")))?;
                let mut total = 0u64;
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|e| AppError::Network(e.to_string()))?
                {
                    file.write_all(&chunk)
                        .map_err(|e| AppError::Network(format!("无法写入网络缓存: {e}")))?;
                    total += chunk.len() as u64;
                }
                file.flush()
                    .map_err(|e| AppError::Network(format!("无法写入网络缓存: {e}")))?;
                drop(file);
                total
            }
            other => {
                return Err(AppError::Network(format!(
                    "Unsupported network source: {other}"
                )))
            }
        };

        // 原子落盘：只有下载完整的 .part 才会变成正式缓存，避免预取中断留下半截文件。
        std::fs::rename(&part_path, &path)
            .map_err(|e| AppError::Network(format!("无法提交网络缓存: {e}")))?;
        trace::log(format!(
            "[cache] 下载完成 size={} 耗时 {}ms path={}",
            size,
            download_started.elapsed().as_millis(),
            path.display()
        ));
        Ok((path, size, false))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn sample_node() -> NetworkNode {
            NetworkNode {
                uri: "smb://nas.local/music/album/01.flac".to_string(),
                title: "01.flac".to_string(),
                artist: "Artist".to_string(),
                album: "Album".to_string(),
                duration_ms: 123_456,
                mime: "audio/flac".to_string(),
                source: "smb".to_string(),
                browsable: false,
                stream_url: None,
                share: Some("music".to_string()),
                path: Some("album/01.flac".to_string()),
            }
        }

        #[test]
        fn dlna_object_id_accepts_uri_and_raw_id() {
            assert_eq!(dlna_object_id(""), "0");
            assert_eq!(dlna_object_id("upnp://uuid/container/42"), "42");
            assert_eq!(dlna_object_id("container-7"), "container-7");
        }

        #[test]
        fn smb_uri_parses_host_share_and_path() {
            let parsed = parse_smb_uri("smb://nas.local/music/album/01.flac").unwrap();
            assert_eq!(parsed.0, "nas.local");
            assert_eq!(parsed.1, "music");
            assert_eq!(parsed.2, "album/01.flac");
            assert!(parse_smb_uri("smb://nas.local").is_none());
        }

        #[test]
        fn network_track_uses_scanner_compatible_id_and_keeps_duration() {
            let node = sample_node();
            let path = std::path::PathBuf::from("C:/temp/labnet.flac");
            let track = build_track(&node, &path, 1024);
            assert!(track.id.starts_with("smb-"));
            assert_eq!(track.file_path, path.to_string_lossy());
            assert!((track.duration - 123.456).abs() < 0.001);
            assert_eq!(track.artists, vec!["Artist".to_string()]);
            assert!(!track.is_cue);
            assert!(!track.is_sacd);
        }

        #[test]
        fn network_track_id_is_stable_for_preload_hit() {
            let node = sample_node();
            let first = track_id_for(&node);
            let mut changed = node.clone();
            changed.stream_url = Some("http://nas.local/unused".to_string());
            assert_eq!(first, track_id_for(&changed));
        }

        #[test]
        fn extension_for_ignores_titles_and_numeric_object_ids() {
            let mut node = sample_node();
            node.uri = "upnp://uuid/items/123456".to_string();
            node.title = "Piano Sonata".to_string();
            assert_eq!(extension_for(&node, None), "flac");

            let mut webdav_node = sample_node();
            webdav_node.uri = "webdav://host/music/track.M4A".to_string();
            webdav_node.title = "Untitled".to_string();
            webdav_node.mime.clear();
            assert_eq!(extension_for(&webdav_node, None), "m4a");
        }

        #[test]
        fn webdav_download_url_restores_https_scheme_from_credentials() {
            let creds = WebDavConnectRequest {
                url: "https://172.18.0.21:5006/music/".to_string(),
                username: String::new(),
                password: String::new(),
                allow_insecure: true,
            };
            assert_eq!(
                webdav_download_url(
                    "http://172.18.0.21:5006/music/01%20%E9%A6%96.flac",
                    Some(&creds)
                ),
                "https://172.18.0.21:5006/music/01%20%E9%A6%96.flac"
            );
            // http 凭据不应把下载链接改成 https
            let http_creds = WebDavConnectRequest {
                url: "http://nas.local:8080/dav/".to_string(),
                ..creds.clone()
            };
            assert_eq!(
                webdav_download_url("http://nas.local:8080/dav/a.mp3", Some(&http_creds)),
                "http://nas.local:8080/dav/a.mp3"
            );
        }

        #[test]
        fn webdav_download_url_keeps_url_when_host_mismatch_or_no_creds() {
            let creds = WebDavConnectRequest {
                url: "https://other.host:5006/music/".to_string(),
                username: String::new(),
                password: String::new(),
                allow_insecure: false,
            };
            let stream = "http://172.18.0.21:5006/music/a.flac";
            assert_eq!(webdav_download_url(stream, Some(&creds)), stream);
            assert_eq!(webdav_download_url(stream, None), stream);
        }
    }
}

#[cfg(not(feature = "lab-network"))]
pub use disabled::*;
#[cfg(feature = "lab-network")]
pub use enabled::*;
