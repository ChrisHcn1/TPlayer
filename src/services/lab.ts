/**
 * 实验室（Lab）服务
 *
 * 与主设置解耦：只经 lab_get / lab_set_feature / lab_set_status 三个独立命令
 * 读写 config.json 的 lab 段（浏览器预览回落 localStorage）。store 不直接碰
 * IPC / localStorage，统一走本服务。
 */
import { callCommand, isTauriRuntime } from './ipc'
import type {
  PlayContext,
  SyncHandoffPackage,
  SyncResumeAccepted,
  SyncResumeOffer,
  Track,
} from '../types'

/** 实验室配置（与 Rust config::LabConfig 对齐） */
export interface LabState {
  /** 功能 id → 是否开启（缺省视为关闭） */
  features: Record<string, boolean>
}

const LAB_STORAGE_KEY = 'tplayer.lab'

function emptyState(): LabState {
  return { features: {} }
}

function webLoad(): LabState {
  try {
    const raw = localStorage.getItem(LAB_STORAGE_KEY)
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<LabState>
      return { features: parsed.features ?? {} }
    }
  } catch {
    /* 忽略损坏数据 */
  }
  return emptyState()
}

function webSave(state: LabState): void {
  try {
    localStorage.setItem(LAB_STORAGE_KEY, JSON.stringify(state))
  } catch {
    /* 存储不可用等忽略 */
  }
}

/** 读取实验室配置 */
export async function labGet(): Promise<LabState> {
  if (isTauriRuntime()) {
    try {
      return await callCommand<LabState>('lab_get')
    } catch {
      return emptyState()
    }
  }
  return webLoad()
}

/** 设置某功能开启 / 关闭 */
export async function labSetFeature(id: string, enabled: boolean): Promise<void> {
  if (isTauriRuntime()) {
    await callCommand('lab_set_feature', { id, enabled })
    return
  }
  const s = webLoad()
  s.features[id] = enabled
  webSave(s)
}

/* ---------- 实验室·网络 NAS（UPnP/DLNA + SMB2 + WebDAV） ---------- */

/** 发现到的媒体服务器（与 Rust commands/network.rs 的 NetworkServer 对齐） */
export interface NetworkServer {
  id: string
  name: string
  source: 'upnp' | 'smb' | 'webdav'
  host: string
  port: number
  descriptionUrl?: string | null
  controlUrl?: string | null
  uuid?: string | null
}

/** 媒体目录条目（DLNA Browse / SMB 目录列表同构） */
export interface NetworkNode {
  uri: string
  title: string
  artist: string
  album: string
  durationMs: number
  mime: string
  source: 'upnp' | 'smb' | 'webdav'
  browsable: boolean
  streamUrl?: string | null
  share?: string | null
  path?: string | null
}

/** SMB 连接参数 */
export interface SmbConnectRequest {
  host: string
  port?: number
  username?: string
  password?: string
}

/** SMB 目录浏览参数 */
export interface SmbBrowseRequest extends SmbConnectRequest {
  share: string
  path?: string
}

/** WebDAV 连接参数（目录 URL + 认证） */
export interface WebDavConnectRequest {
  url: string
  username?: string
  password?: string
  /** 自签证书 NAS（如群晖）需显式放行 */
  allowInsecure?: boolean
}

/** 网络曲目起播结果 */
export interface NetworkPlayResult {
  track: Track
  context: PlayContext
}

/** 网络曲目预加载结果（只缓存，不起播） */
export interface NetworkPrepareResult {
  trackId: string
  localPath: string
  fileSize: number
  cached: boolean
}

/** SSDP M-SEARCH 发现 DLNA 媒体服务器；浏览器预览返回空列表 */
export function labNetworkDiscover(): Promise<NetworkServer[]> {
  if (!isTauriRuntime()) return Promise.resolve([])
  return callCommand<NetworkServer[]>('lab_network_discover')
}

/** Browse DLNA 容器；path 可传容器 object id 或完整 upnp:// URI */
export function labNetworkBrowse(server: NetworkServer, path: string): Promise<NetworkNode[]> {
  if (!isTauriRuntime()) return Promise.resolve([])
  return callCommand<NetworkNode[]>('lab_network_browse', { server, path })
}

/** 按关键词搜索 DLNA 媒体库 */
export function labNetworkSearch(server: NetworkServer, query: string): Promise<NetworkNode[]> {
  if (!isTauriRuntime()) return Promise.resolve([])
  return callCommand<NetworkNode[]>('lab_network_search', { server, query })
}

/** 连接 SMB 主机并枚举 share；浏览器预览返回空列表 */
export function labSmbConnect(req: SmbConnectRequest): Promise<NetworkServer[]> {
  if (!isTauriRuntime()) return Promise.resolve([])
  return callCommand<NetworkServer[]>('lab_smb_connect', { req })
}

/** 列出 SMB share 下的目录条目 */
export function labSmbListDir(req: SmbBrowseRequest): Promise<NetworkNode[]> {
  if (!isTauriRuntime()) return Promise.resolve([])
  return callCommand<NetworkNode[]>('lab_smb_list_dir', { req })
}

export function labSmbScan(req: SmbBrowseRequest): Promise<number | null> {
  if (!isTauriRuntime()) return Promise.resolve(null)
  return callCommand<number>('lab_smb_scan', { req }, { timeoutMs: 600_000 })
}

/** PROPFIND 列出 WebDAV 目录；浏览器预览返回空列表 */
export function labWebDavListDir(req: WebDavConnectRequest): Promise<NetworkNode[]> {
  if (!isTauriRuntime()) return Promise.resolve([])
  return callCommand<NetworkNode[]>('lab_webdav_list_dir', { req })
}

export function labWebDavScan(req: WebDavConnectRequest): Promise<number | null> {
  if (!isTauriRuntime()) return Promise.resolve(null)
  return callCommand<number>('lab_webdav_scan', { req }, { timeoutMs: 600_000 })
}

/**
 * 预加载网络媒体到本地缓存（不播放）。
 * 与播放共用同一缓存键，命中缓存后起播可立即读取本地文件。
 */
export function labNetworkPrepare(
  node: NetworkNode,
  server: NetworkServer,
  smb?: SmbConnectRequest,
  webdav?: WebDavConnectRequest,
): Promise<NetworkPrepareResult | null> {
  if (!isTauriRuntime()) return Promise.resolve(null)
  return callCommand<NetworkPrepareResult>(
    'lab_network_prepare',
    { node, server, smb, webdav },
    { timeoutMs: 600_000 },
  )
}

/**
 * 播放网络媒体：后端先把 DLNA 流 / SMB / WebDAV 文件缓存到临时目录，
 * 再以只存在于内存的临时曲目交给播放引擎，不污染本地曲库。
 */
export function labNetworkPlay(
  node: NetworkNode,
  server: NetworkServer,
  smb?: SmbConnectRequest,
  webdav?: WebDavConnectRequest,
  context?: PlayContext,
): Promise<NetworkPlayResult | null> {
  if (!isTauriRuntime()) return Promise.resolve(null)
  // 后端要完整缓存文件再起播，10 秒默认超时会让大文件误判失败并连锁跳曲。
  return callCommand<NetworkPlayResult>(
    'lab_network_play',
    { node, server, smb, webdav, context },
    { timeoutMs: 600_000 },
  )
}

/* ---------- 实验室·喜马拉雅 XM 插件 ---------- */

/** 喜马拉雅 XM 起播结果（与 Rust commands/ximalaya.rs 对齐） */
export interface XimalayaPlayResult {
  track: Track
  context: PlayContext
}

/**
 * 解密本地 `.xm` 缓存并以内存曲目播放。
 * 文件只在本地处理，不写入曲库数据库。
 */
export function labXimalayaPlay(path: string): Promise<XimalayaPlayResult | null> {
  if (!isTauriRuntime()) return Promise.resolve(null)
  return callCommand<XimalayaPlayResult>('lab_ximalaya_play', { path }, {
    timeoutMs: 600_000,
  })
}

/* ---------- 实验室·元数据补全：在线校验状态与单曲重试 ---------- */

/** 在线校验状态 */
export interface MetaVerifyStatus {
  /** 是否有后台批量校验任务在运行 */
  running: boolean
}

/** 查询元数据在线校验状态；浏览器环境返回 false */
export async function metaVerifyStatus(): Promise<MetaVerifyStatus> {
  if (isTauriRuntime()) {
    try {
      return await callCommand<MetaVerifyStatus>('library_meta_verify_status')
    } catch {
      return { running: false }
    }
  }
  return { running: false }
}

/** 单曲重试记录（与 Rust verify::RetryRecord 对齐） */
export interface MetaRetryRecord {
  /** 曲目 ID（被重试的那一首） */
  trackId: string
  /** 重试时间（本地 "YYYY-MM-DD HH:MM:SS"） */
  at: string
  /** 结果状态：ok（已更新）/ failed（无可信结果）/ skipped（无需变更） */
  status: 'ok' | 'failed' | 'skipped'
  /** 中文说明（成功列出变更字段，失败 / 跳过给出原因） */
  detail: string
  /** 重试后的标题 */
  title: string
  /** 重试后的艺术家 */
  artist: string
  /** 重试后的专辑 */
  album: string
  /** 识别结果的保存位置：tag（音频标签）/ sidecar（附属文件）/ none（未保存） */
  savedTo?: 'tag' | 'sidecar' | 'none'
  /** 保存说明（写入的标签类型 / 降级原因 / 失败原因） */
  saveDetail?: string
}

/** 读取完整重试日志（按时间正序，同一曲目可能多条） */
export async function metaVerifyLog(): Promise<MetaRetryRecord[]> {
  if (isTauriRuntime()) {
    try {
      return await callCommand<MetaRetryRecord[]>('library_meta_verify_log')
    } catch {
      return []
    }
  }
  return []
}

/**
 * 对指定单曲发起重试：只重新识别这一首（重新解析文件名 + 联网查找），
 * 不影响其他曲目；结果同时追加进重试日志。浏览器环境返回 null。
 */
export async function metaVerifyRetryTrack(trackId: string): Promise<MetaRetryRecord | null> {
  if (isTauriRuntime()) {
    try {
      return await callCommand<MetaRetryRecord>('library_meta_verify_retry_track', { trackId })
    } catch {
      return null
    }
  }
  return null
}

/** 窗口底纹模式（实验室·皮肤配色） */
export type BackdropMode = 'off' | 'solid' | 'native' | 'wallpaper' | 'gradient' | 'texture'

/** 壁纸铺放方式 */
export type WallpaperFit = 'cover' | 'contain'

/** 每日壁纸（Bing 每日图像）返回数据 */
export interface DailyWallpaper {
  /** 本地缓存图片完整路径（前端经 convertFileSrc 加载） */
  path: string
  /** 本地日期 YYYYMMDD（是否已缓存当日的判据） */
  date: string
  /** 图片版权信息 */
  copyright: string
  /** 图片标题 */
  title: string
}

/**
 * 拉取每日壁纸（Bing 每日图像，与 Edge「每日图像」同源）。
 * `idx`：归档偏移（0 = 今日，1..7 = 往日），用于「换一张」制造变化。
 * 浏览器环境返回 null。
 */
export async function labFetchDailyWallpaper(idx?: number): Promise<DailyWallpaper | null> {
  if (isTauriRuntime()) {
    try {
      return await callCommand<DailyWallpaper | null>('lab_fetch_daily_wallpaper', { idx })
    } catch {
      return null
    }
  }
  return null
}

/** 清除每日壁纸缓存（daily.jpg + daily.json）；浏览器环境无操作 */
export async function labClearDailyWallpaper(): Promise<void> {
  if (isTauriRuntime()) {
    try {
      await callCommand('lab_clear_daily_wallpaper')
    } catch {
      /* 忽略 */
    }
  }
}

/**
 * 导入自定义壁纸：把用户选中的本地图片复制到 app 数据目录，返回可加载路径。
 * 浏览器环境返回 null（无原生文件 IO）。
 */
export async function labImportWallpaper(sourcePath: string): Promise<string | null> {
  if (isTauriRuntime()) {
    try {
      return await callCommand<string>('lab_import_wallpaper', { sourcePath })
    } catch {
      return null
    }
  }
  return null
}

/** 查询已导入的壁纸路径；未导入返回 null */
export async function labWallpaperPath(): Promise<string | null> {
  if (isTauriRuntime()) {
    try {
      return await callCommand<string | null>('lab_wallpaper_path')
    } catch {
      return null
    }
  }
  return null
}

/** 移除已导入的壁纸 */
export async function labRemoveWallpaper(): Promise<void> {
  if (isTauriRuntime()) {
    await callCommand('lab_remove_wallpaper')
  }
}

/**
 * 设置主窗口原生材质（运行时切换，无需重启）。
 *
 * 后端返回**原生特效是否真正生效**：生效 → 前端用透明表层让 OS 材质透出；
 * 未生效（Win7 / Linux / 系统关闭透明效果等）→ 前端自动降级到 CSS 纯色基底，
 * 任何情况下都不会出现全透明裸窗。
 */
export async function labWindowSetEffect(mode: BackdropMode): Promise<boolean> {
  if (isTauriRuntime()) {
    try {
      return await callCommand<boolean>('lab_window_set_effect', { mode })
    } catch {
      return false
    }
  }
  return false
}

/* ---------- 实验室·无网同步续播（sync-resume） ---------- */

/**
 * 无网同步续播策略与自适应计算结果（与 Rust commands/sync_resume.rs 对齐）。
 *
 * `effectiveDays` 是按当前上下文规模算出的**实际生效**冷却天数，
 * 与用户设置的固定天数可能不同（自适应模式下）。
 */
export interface SyncResumePolicy {
  /** 是否启用自适应冷却 */
  adaptive: boolean
  /** 自适应关闭时的固定冷却天数 */
  fixedDays: number
  /** 冷却作用域：`context`（上下文隔离）/ `global`（全局） */
  scope: string
  /** 判定「有效播完」的最小收听时长（毫秒） */
  minPlayedMs: number
  /** 实际生效的冷却天数 */
  effectiveDays: number
  /** 当前上下文的曲目数 */
  contextTrackCount: number
  /** 近 30 天平均每天有效播完的曲目数 */
  dailyCompletedRate: number
}

/** 单曲冷却状态 */
export interface SyncResumeTrackStatus {
  /** 是否处于冷却中 */
  inCooldown: boolean
  /** 最近一次有效播完的时刻（Unix 毫秒） */
  lastPlayedAt: number | null
  /** 当前生效的冷却天数 */
  effectiveDays: number
}

/** 读取无网同步续播策略（并顺带刷新播放器的冷却标记） */
export async function syncResumePolicy(): Promise<SyncResumePolicy | null> {
  if (!isTauriRuntime()) return null
  try {
    return await callCommand<SyncResumePolicy>('sync_resume_policy')
  } catch {
    return null
  }
}

/** 保存无网同步续播策略（仅传需要变更的字段） */
export async function syncResumePolicySave(patch: {
  adaptive?: boolean
  fixedDays?: number
  scope?: string
  minPlayedMs?: number
}): Promise<void> {
  if (!isTauriRuntime()) return
  await callCommand('sync_resume_policy_save', patch)
}

/**
 * 记录一次播放（供曲目播完后上报）。
 *
 * `bypass` = 用户显式点播（显式意图优先，不抑制自动选曲）。
 */
export async function syncResumeRecordPlay(params: {
  trackId: string
  playedMs: number
  completed: boolean
  bypass?: boolean
  /** W-06：稳定事件 id——定时落盘复用同一行；缺省由后端生成 */
  eventId?: string
}): Promise<void> {
  if (!isTauriRuntime()) return
  await callCommand('sync_resume_record_play', {
    trackId: params.trackId,
    playedMs: params.playedMs,
    completed: params.completed,
    bypass: params.bypass ?? false,
    eventId: params.eventId,
  })
}

/** 裁剪过期播放事件（保留期 180 天） */
export async function syncResumePrune(): Promise<number> {
  if (!isTauriRuntime()) return 0
  try {
    return await callCommand<number>('sync_resume_prune')
  } catch {
    return 0
  }
}

/** 查询单曲冷却状态 */
export async function syncResumeTrackStatus(
  trackId: string,
): Promise<SyncResumeTrackStatus | null> {
  if (!isTauriRuntime()) return null
  try {
    return await callCommand<SyncResumeTrackStatus>('sync_resume_track_status', { trackId })
  } catch {
    return null
  }
}

/* ---------- 实验室·无网同步 Phase 2（设备发现 / 配对 / 加密连接） ---------- */

/** 本机长期身份（公钥不保密，设备 ID 由公钥派生） */
export interface SyncIdentity {
  deviceId: string
  name: string
  publicKey: string
}

/** 同一局域网内发现到的设备 */
export interface SyncPeer {
  deviceId: string
  name: string
  publicKey: string
  tcpPort: number
  address: string
  lastSeen: number
}

/** 已建立的加密连接 */
export interface SyncConnection {
  peerId: string
  peerName: string
  address: string
  connectedSince: number
}

/** 等待两侧确认 6 位码的配对请求 */
export interface SyncPendingPairing {
  pairingId: string
  peerId: string
  peerName: string
  sas: string
  confirmed: boolean
}

/** `sync_overview` 返回的设备与连接快照 */
export interface SyncOverview {
  identity: SyncIdentity
  discoveryRunning: boolean
  listenerRunning: boolean
  peers: SyncPeer[]
  connections: SyncConnection[]
  pendingPairings: SyncPendingPairing[]
  /** 已收到但尚未处理的续播提议（轻提示被忽略后仍可从设备面板接管） */
  offers: SyncResumeOffer[]
}

/** `sync_connect` 结果：已配对直连，或需要用 SAS 确认 */
export interface SyncConnectResult {
  status: string
  pairingId: string | null
  sas: string | null
}

/** 已完成配对的长期设备记录 */
export interface SyncPairingRecord {
  deviceId: string
  name: string
  publicKey: string
  pairedAt: number
}

export async function syncOverview(): Promise<SyncOverview> {
  return await callCommand<SyncOverview>('sync_overview')
}

export async function syncLocalIp(): Promise<string | null> {
  return await callCommand<string | null>('sync_local_ip')
}

export async function syncDiscoveryStart(): Promise<SyncOverview> {
  return await callCommand<SyncOverview>('sync_discovery_start')
}

export async function syncDiscoveryStop(): Promise<SyncOverview> {
  return await callCommand<SyncOverview>('sync_discovery_stop')
}

/** 广播被网络隔离时，按对端 IP 单播探测一次 */
export async function syncProbePeer(host: string): Promise<SyncPeer> {
  return await callCommand<SyncPeer>('sync_probe_peer', { host })
}

export async function syncConnect(peerId: string): Promise<SyncConnectResult> {
  return await callCommand<SyncConnectResult>('sync_connect', { peerId })
}

export async function syncPairConfirm(
  pairingId: string,
  sas: string,
): Promise<SyncPairingRecord> {
  return await callCommand<SyncPairingRecord>('sync_pair_confirm', { pairingId, sas })
}

export async function syncPendingPairings(): Promise<SyncPendingPairing[]> {
  return await callCommand<SyncPendingPairing[]>('sync_pending_pairings')
}

export async function syncConnections(): Promise<SyncConnection[]> {
  return await callCommand<SyncConnection[]>('sync_connections')
}

export async function syncPairings(): Promise<SyncPairingRecord[]> {
  return await callCommand<SyncPairingRecord[]>('sync_pairings')
}

export async function syncDisconnect(peerId: string): Promise<void> {
  await callCommand('sync_disconnect', { peerId })
}

export async function syncForgetPairing(peerId: string): Promise<void> {
  await callCommand('sync_forget_pairing', { peerId })
}

/* ---------- 实验室·无网同步 Phase 3（播放快照 / 续播接管） ---------- */

/** 向所有在线的已配对设备推送本机当前播放位置；返回实际投递的会话数。 */
export async function syncPublishPlaybackSnapshot(): Promise<number> {
  return await callCommand<number>('sync_publish_playback_snapshot')
}

/** 确认续播提议；返回 null 表示对端当前曲目与交接窗口在本机都不存在或提议已过期。 */
export async function syncResumeAccept(offerId: string): Promise<SyncResumeAccepted | null> {
  return await callCommand<SyncResumeAccepted | null>('sync_resume_accept', { offerId })
}

/** 跳过续播提议，不删除配对关系。 */
export async function syncResumeDismiss(offerId: string): Promise<void> {
  await callCommand('sync_resume_dismiss', { offerId })
}

/** 生成离线交接包（当前曲目 + 进度 + 窗口 + 6 位码）；无曲目时返回 null。 */
export async function syncHandoffExport(): Promise<SyncHandoffPackage | null> {
  return await callCommand<SyncHandoffPackage | null>('sync_handoff_export')
}

/**
 * 导入离线交接包并接管播放。
 * 返回 null 表示交接包内曲目在本机均不存在；格式/校验失败时后端抛错。
 */
export async function syncHandoffImport(payload: string): Promise<SyncResumeAccepted | null> {
  return await callCommand<SyncResumeAccepted | null>('sync_handoff_import', { payload })
}
