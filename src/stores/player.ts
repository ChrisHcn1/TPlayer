/**
 * player store（M0 骨架）
 *
 * 职责边界（相对旧版的关键改动）：
 *  - 旧版把播放状态、UI 状态、网络请求全部混在 App.vue（8985 行）中；
 *  - v2 中本 store 只维护"后端快照的本地镜像"与用户意图动作，不直接碰 IPC，
 *    所有 IPC 经 services/player 的 IPlayer 实现（见 ARCHITECTURE.md §4）；
 *  - 后端是唯一真相源：前端不自行推导播放状态，M1 起通过 playback://event 事件同步。
 *
 * 依赖方向：components -> stores/player -> services/player -> Rust commands。
 */
import { computed, ref, watch } from 'vue'
import { defineStore } from 'pinia'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'

import { ANDROID_DEVICE_VOLUME_STORAGE_KEY } from '../constants'
import { createIdleSnapshot, fetchPlayContext, playerService, reopenOutput } from '../services/player'
import { isTauriRuntime, normalizeError } from '../services/ipc'
import { useAppVisibility } from '../composables/useAppVisibility'
import { shouldPlayGapless } from '../utils/gapless'
import { createSyncResumeTracker } from '../utils/syncResume'
import { libraryService } from '../services/library'
import { labNetworkPlay, labNetworkPrepare, syncPublishPlaybackSnapshot, type NetworkNode, type NetworkServer, type SmbConnectRequest, type WebDavConnectRequest } from '../services/lab'
import { useLibraryStore } from './library'
import { useSettingsStore } from './settings'
import type {
  PlayContext,
  PlayMode,
  PlaybackEvent,
  PlaybackSnapshot,
  SleepTimerState,
  Track,
} from '../types'

/**
 * 播放上下文（含起始下标）。
 * types/player.ts 的 PlayContext 未声明 startIndex，而 TrackList 需要"从第 N 首开始播放"；
 * 这里以扩展类型补齐，避免改动已落盘的类型文件，M1 上游统一后再收敛到 types。
 */
export type PlayRequestContext = PlayContext & { startIndex?: number }

/** 后台进度事件节流：UI 不可见，原生 MediaSession / 悬浮歌词按播放速率自行外推 */
const BACKGROUND_PROGRESS_INTERVAL_MS = 1000
let lastBackgroundProgressAt = 0
/** 续播快照推送节流：进度事件 250ms 一次，2s 推送足够接力且不刷屏 */
const RESUME_SNAPSHOT_INTERVAL_MS = 2000
let lastResumeSnapshotAt = 0

/**
 * 本地曲 ended 兜底：正常由 Rust tick 紧接着发 track 事件推进；若 tick 门意外关闭
 * （如音频焦点丢失导致 status=Paused），后端不再切歌，这里延迟兜底一次 next()。
 * 记录触发时的曲目 id，配合「收到新 track / 状态已朝新曲前进即清除」与触发时二次
 * 确认，保证与 Rust 推进互斥、不双跳。模块级：同一 WebView 内跨 applyEvent 调用持久。
 */
const LOCAL_ENDED_FALLBACK_MS = 2500
let localEndedFallbackTimer: number | null = null
let localEndedTrackId: string | null = null

/** 撤销本地 ended 兜底（Rust 已正常推进 / dispose 时调用） */
function clearLocalEndedFallback(): void {
  if (localEndedFallbackTimer !== null && typeof window !== 'undefined') {
    window.clearTimeout(localEndedFallbackTimer)
  }
  localEndedFallbackTimer = null
  localEndedTrackId = null
}

const { isHidden: isAppHidden } = useAppVisibility()

/** 仅在 sync-resume 开启且有在线会话时推送；失败静默，不影响播放主链路。 */
async function maybePublishResumeSnapshot(force = false): Promise<void> {
  const now = Date.now()
  if (!force && now - lastResumeSnapshotAt < RESUME_SNAPSHOT_INTERVAL_MS) return
  lastResumeSnapshotAt = now
  try {
    const { useLabStore } = await import('./lab')
    if (!useLabStore().isEnabled('sync-resume')) return
    await syncPublishPlaybackSnapshot()
  } catch {
    // 同步推送失败不影响播放
  }
}

function clamp01(value: number): number {
  if (!Number.isFinite(value)) return 0
  return Math.min(1, Math.max(0, value))
}

/** 文本元数据是否仍为未知占位（play 据此在后台触发文件头重读） */
interface NetworkPlaybackDescriptor {
  node: NetworkNode
  server: NetworkServer
  smb?: SmbConnectRequest
  webdav?: WebDavConnectRequest
}

/**
 * 从曲库的 `webdav://host:port/path` 还原真实 HTTP(S) URL。
 *
 * URI 生成时丢弃了 scheme，凭据 `tplayer.webdav.url` 保留了用户连接时用的
 * http/https。群晖 WebDAV 常用 https:5006，固定 http 会把明文打到 TLS 端口。
 * 这里在 host:port 一致时套用凭据里的 scheme；无凭据 / 主机不一致时回退 http，
 * 后端 `webdav_download_url` 还会再校正一次（双保险）。
 */
function webdavStreamUrl(uri: string, baseUrl: string): string {
  const fallback = `http://${uri.slice('webdav://'.length)}`
  if (!baseUrl) return fallback
  try {
    const item = new URL(fallback)
    const base = new URL(baseUrl)
    if (base.host === item.host) {
      item.protocol = base.protocol
      return item.toString()
    }
  } catch {
    /* 凭据 URL 非法：回退 http */
  }
  return fallback
}

/** 根据曲库中的网络 URI 还原网络请求参数（凭据取实验室面板持久化的值） */
function networkDescriptorForTrack(track: Track): NetworkPlaybackDescriptor | null {
  const filePath = track.filePath
  const isWebDav = filePath.startsWith('webdav://')
  const isSmb = filePath.startsWith('smb://')
  if (!isWebDav && !isSmb) return null

  const webdavUrl = localStorage.getItem('tplayer.webdav.url') ?? ''
  const node: NetworkNode = {
    uri: filePath,
    title: track.title,
    artist: track.artists.join(' / '),
    album: track.album,
    durationMs: Math.round(track.duration * 1000),
    mime: '',
    source: isWebDav ? 'webdav' : 'smb',
    browsable: false,
    streamUrl: isWebDav ? webdavStreamUrl(filePath, webdavUrl) : null,
    share: null,
    path: null,
  }
  const rest = filePath.slice((isWebDav ? 'webdav://' : 'smb://').length)
  const host = rest.split('/')[0] ?? ''
  const port = Number(host.split(':')[1]) || 0
  const cleanHost = host.split(':')[0] ?? host

  if (isWebDav) {
    return {
      node,
      server: {
        id: 'webdav',
        name: 'WebDAV',
        source: 'webdav',
        host: cleanHost,
        port: port || 80,
        descriptionUrl: node.streamUrl ? new URL(node.streamUrl).origin : null,
        controlUrl: null,
        uuid: null,
      },
      webdav: {
        url: webdavUrl,
        username: localStorage.getItem('tplayer.webdav.username') ?? '',
        password: localStorage.getItem('tplayer.webdav.password') ?? '',
        allowInsecure: localStorage.getItem('tplayer.webdav.insecure') === '1',
      },
    }
  }

  const parts = rest.split('/')
  const share = parts[1] ?? ''
  const path = parts.slice(2).join('/')
  node.share = share || null
  node.path = path || null
  return {
    node,
    server: {
      id: 'smb',
      name: 'SMB',
      source: 'smb',
      host: cleanHost,
      port: port || 445,
      descriptionUrl: null,
      controlUrl: null,
      uuid: null,
    },
    smb: {
      host: cleanHost,
      port: port || Number(localStorage.getItem('tplayer.smb.port') || 445),
      username: localStorage.getItem('tplayer.smb.username') ?? '',
      password: localStorage.getItem('tplayer.smb.password') ?? '',
    },
  }
}

/** 预缓存窗口大小：严格后续 3 首网络媒体（设计要求，固定值） */
export const NETWORK_PREFETCH_COUNT = 3

/**
 * 从队列中挑选"后续需要本地解码的网络媒体"预缓存候选（纯函数，便于单测）。
 *
 * - 只从当前曲目之后扫描；本地曲目跳过且不占名额；
 * - 已在下载中 / 已缓存 / 已失败的曲目跳过；
 * - 最多返回 NETWORK_PREFETCH_COUNT 首，凑满即止。
 */
export function selectNetworkPrefetchIds(
  trackIds: string[],
  currentId: string,
  isNetworkTrack: (id: string) => boolean,
  alreadyHandled: (id: string) => boolean,
): string[] {
  const index = trackIds.indexOf(currentId)
  if (index < 0) return []
  const result: string[] = []
  for (const id of trackIds.slice(index + 1)) {
    if (result.length >= NETWORK_PREFETCH_COUNT) break
    if (!isNetworkTrack(id) || alreadyHandled(id)) continue
    result.push(id)
  }
  return result
}

function hasUnknownMetadata(track: Track): boolean {
  const artistUnknown =
    track.artists.length === 0 ||
    track.artists.every((a) => !a.trim() || a.trim() === '未知艺术家')
  return (
    !track.title.trim() ||
    track.title.trim() === '未知标题' ||
    artistUnknown ||
    !track.album.trim() ||
    track.album.trim() === '未知专辑'
  )
}

export const usePlayerStore = defineStore('player', () => {
  /** 当前播放快照（只读消费方：PlayerBar / usePlayer） */
  const snapshot = ref<PlaybackSnapshot>(createIdleSnapshot())
  const initialized = ref(false)
  /** 最近一次播放的上下文（决定队列与“下一首”语义）；RightPanel 队列据此渲染 */
  const currentContext = ref<PlayContext | null>(null)
  /** 睡眠定时器状态（后端为唯一真相源，事件 + 主动查询同步） */
  const sleepTimer = ref<SleepTimerState>({ active: false, waitTrackEnd: false, endsAtMs: null })
  /** 取消后端事件订阅（init 时登记，dispose 时注销） */
  let unsubscribe: (() => void) | null = null
  /** 取消 SMTC 按钮事件订阅（仅桌面端生效，浏览器预览无此事件） */
  let smtcUnsub: UnlistenFn | null = null
  /** 设备变化重建输出流的去抖定时器（增删回调常连续到达） */
  let reopenTimer: number | null = null
  /** Android WebView 原生事件监听器（具名以便 dispose / 重复 init 时注销） */
  let androidMediaKeyHandler: ((ev: Event) => void) | null = null
  let androidAudioDeviceHandler: ((ev: Event) => void) | null = null
  /**
   * init 完成前的线控指令暂存：store 一创建就挂排队监听，init 末尾再撤掉并按序补发。
   * 冷启动 / 大库加载期间方向盘与通知栏按键因此不会因为监听尚未挂载而被静默丢弃。
   */
  const pendingMediaActions: string[] = []
  let earlyMediaKeyHandler: ((ev: Event) => void) | null = null
  if (typeof window !== 'undefined') {
    earlyMediaKeyHandler = (ev) => {
      const action = (ev as CustomEvent<{ action?: string }>).detail?.action
      if (typeof action === 'string') pendingMediaActions.push(action)
    }
    window.addEventListener('android-media-key', earlyMediaKeyHandler)
  }
  /** 当前输出设备类型（speaker / wired / bluetooth），用于分设备记忆音量 */
  let androidDeviceType = 'speaker'
  /** 当前是否有传输命令在途（IPC 往返期间）：所有传输控件（播放/暂停/上一首/下一首）
   *  在途中时加 disabled + 忽略重复点击，避免快速连点导致的并发命令排队：
   *  - 双击播放/暂停会先 play 再 pause（第一个 pause 还没回来，状态还是 playing）；
   *  - 连点下一首会跳过 2-3 首（后端队列在互斥体内串行化，每次 peek_next_id 基于当时的 index）。
   *  锁粒度是「播放命令组」：toggle/next/previous/pause/resume 共享同一把锁，
   *  其它高频命令（seek/setVolume）不受影响。 */
  const inflightTransport = ref(false)
  /** 拖拽进度条会高频触发 seek：合并为「最后一次为准」，避免旧位置回包覆盖新位置。 */
  let pendingSeekMs: number | null = null
  let seeking = false
  /** 网络曲目 ended 后由前端驱动续播：独立锁避免重复 Ended 并发起多个缓存/起播任务 */
  const networkNextBusy = ref(false)

  /* ---------- 实验室·无网同步续播：播放事件上报 ---------- */
  /**
   * 播放统计状态机（纯逻辑，见 `utils/syncResume.ts`）。
   *
   * 之所以独立成模块：显式点播与自动连播的判定发生在「后端 track 事件」与
   * 「前端 await 返回」的竞态中，是最易出错、最需单测之处。
   */
  const syncResume = createSyncResumeTracker()

  /**
   * 记录一次播放事件（上报给后端写入 play_events）。
   *
   * - `completed` = 自然播完 → 参与冷却；
   * - `bypass` = 用户显式点播 → 虽记录但不抑制自动选曲。
   *
   * 仅在「无网同步续播」开关开启时上报；关闭时完全零开销、不影响现有行为。
   */
  async function reportSyncResumePlay(
    trackId: string,
    playedMs: number,
    completed: boolean,
    bypass: boolean,
    /** W-06：稳定事件 id——定时落盘与最终收口复用同一行 play_events */
    eventId?: string,
  ): Promise<void> {
    try {
      const { useLabStore } = await import('../stores/lab')
      if (!useLabStore().isEnabled('sync-resume')) return
      const { syncResumeRecordPlay } = await import('../services/lab')
      await syncResumeRecordPlay({ trackId, playedMs, completed, bypass, eventId })
    } catch {
      // 上报失败不影响播放主流程
    }
  }

  /**
   * 收口当前播放事件（切歌 / 自然播完时调用）并上报。
   *
   * `completed` = true 表示自然播完，此时 playedMs 取曲目时长；
   * false 表示中途切走，playedMs 取实际已播放时长。
   */
  function flushSyncResumePlay(completed: boolean, durationMs?: number): void {
    const report = syncResume.flush(completed, durationMs)
    if (!report) return
    void reportSyncResumePlay(
      report.trackId,
      report.playedMs,
      report.completed,
      report.bypass,
      report.eventId,
    )
  }

  /**
   * W-06：播放进度定时落盘（5 s）+ 页面退出前 flush。
   *
   * 收听累计此前只在「切歌/播完」时一次性写库，进程被强杀时 pending 事件
   * 与已听时长全部丢失。这里周期性用**同一 event_id** 幂等更新同一行
   * （completed=false，不参与冷却判定），最终收口仍走 flushSyncResumePlay，
   * 因此不会产生多余事件行；强杀最多丢 5 s。仅播放中写入，暂停不产生写放大。
   */
  const PLAY_FLUSH_INTERVAL_MS = 5_000
  if (typeof window !== 'undefined') {
    window.setInterval(() => {
      if (snapshot.value.status !== 'playing') return
      const report = syncResume.snapshot()
      if (!report) return
      void reportSyncResumePlay(
        report.trackId,
        report.playedMs,
        false,
        report.bypass,
        report.eventId,
      )
    }, PLAY_FLUSH_INTERVAL_MS)
    // 退出前尽力收口（关窗/切页）；强杀场景由上面的周期落盘兜底
    window.addEventListener('pagehide', () => flushSyncResumePlay(false))
  }

  let deviceVolumes: Record<string, number> = (() => {
    try {
      const raw = localStorage.getItem(ANDROID_DEVICE_VOLUME_STORAGE_KEY)
      const parsed = raw ? (JSON.parse(raw) as Record<string, number>) : {}
      return parsed && typeof parsed === 'object' ? parsed : {}
    } catch {
      return {}
    }
  })()
  /** 取消 compat-play 接管订阅（Rust 续播/连播到需 core 解码的曲目时发此事件） */
  let compatUnsub: UnlistenFn | null = null
  /** 取消网络 NAS 起播后的队列同步订阅（第二窗口同步单曲上下文） */
  let queueRefreshUnsub: UnlistenFn | null = null
  /** 取消「主窗口恢复可见」订阅（桌面端：恢复瞬间重新对齐播放快照） */
  let mainResumedUnsub: UnlistenFn | null = null
  /** 本地/网络扫描新增曲目的队列追加事件监听 */
  let tracksAddedHandler: ((ev: Event) => void) | null = null

  /** 当前队列曲目 id 列表（无上下文时为空） */
  const queueTrackIds = computed(() => currentContext.value?.trackIds ?? [])
  /** 当前曲目在队列中的下标 */
  const currentIndex = computed(() => {
    const id = snapshot.value.trackId
    if (!id || !currentContext.value) return -1
    return currentContext.value.trackIds.indexOf(id)
  })

  /**
   * 统一动作包装：失败只记日志，不把播放器打成 error 态。
   *
   * 音量 / EQ / 限幅器 / 元数据补解析等辅助动作与「播放失败」无关，
   * 以前统一写 status='error' 会让界面弹出「播放失败：xxx」的错位提示。
   * 真正的播放失败由 play 的 catch 与后端 Error 事件单独处理。
   */
  async function execute(action: () => Promise<void>): Promise<void> {
    try {
      await action()
    } catch (cause) {
      console.warn('[player] 操作失败', cause)
    }
  }

  /** 应用后端返回的完整快照（后端为唯一真相源） */
  function applySnapshot(next: PlaybackSnapshot): void {
    snapshot.value = next
  }

  /** 应用后端推送的增量事件（M1 接入 listen('playback://event', ...) 后调用） */
  function applyEvent(event: PlaybackEvent): void {
    switch (event.type) {
      case 'status':
        // 主路径已收口：正常推进到新曲、或已停止/出错（睡眠定时器「播完即停」、
        // 播完报错均无 track 事件），都要撤销本地 ended 兜底，避免误跳下一首。
        if (localEndedTrackId !== null) {
          const status = event.payload.status
          const advanced =
            (status === 'playing' && snapshot.value.trackId !== localEndedTrackId) ||
            status === 'stopped' ||
            status === 'error'
          if (advanced) clearLocalEndedFallback()
        }
        // 回到正常状态时清掉残留错误（自动跳过坏曲后只收到事件、无快照回拉的路径也能复位）
        snapshot.value = {
          ...snapshot.value,
          status: event.payload.status,
          error: event.payload.status === 'error' ? snapshot.value.error : null,
        }
        void maybePublishResumeSnapshot(true)
        return
      case 'track': {
        // 收到新曲目：Rust 已正常推进，撤销本地 ended 兜底，避免重复 next() 双跳
        clearLocalEndedFallback()
        // 无网同步续播：新曲目开始 → 收口上一首（中途切走），登记新的待统计播放。
        // 自动连播（后端推进）也走这里，故此处不区分来源；用户显式点播由
        // `expectExplicit()` 登记的曲目 id 认领（见 utils/syncResume.ts）。
        //
        // 切歌时被收口的上一首必须上报 —— 否则它的播放记录会永久丢失。
        const { closed } = syncResume.handleTrackEvent(event.payload.trackId)
        if (closed) {
          void reportSyncResumePlay(
            closed.trackId,
            closed.playedMs,
            closed.completed,
            closed.bypass,
            closed.eventId,
          )
        }
        snapshot.value = {
          ...snapshot.value,
          trackId: event.payload.trackId,
          durationMs: event.payload.durationMs,
          positionMs: 0,
          error: null,
        }
        void maybePublishResumeSnapshot(true)
        return
      }
      case 'progress': {
        // 后台/WebView 不可见时，高频进度会唤醒大量响应式组件与原生桥调用。
        // 全平台统一节流（桌面/车机/Android）；后端也会同步降低推送频率。
        if (isAppHidden()) {
          const now = Date.now()
          if (now - lastBackgroundProgressAt < BACKGROUND_PROGRESS_INTERVAL_MS) return
          lastBackgroundProgressAt = now
        }
        // 只改字段，不替换整个 snapshot 对象：避免每次进度事件唤醒所有读取
        // snapshot 任意字段的 computed / watch / 模板 effect（全局最大重渲染放大器）。
        snapshot.value.positionMs = event.payload.positionMs
        // 播放统计：按进度累计真实收听时长，避免暂停时间被墙钟计入。
        syncResume.notePosition(event.payload.positionMs, snapshot.value.status === 'playing')
        void maybePublishResumeSnapshot()
        return
      }
      case 'sleepTimer':
        sleepTimer.value = event.payload
        return
      case 'queue':
        // 队列变更（移除队列项等）：以推送的最新上下文为准
        currentContext.value = event.payload
        return
      case 'volume':
        snapshot.value = {
          ...snapshot.value,
          volume: event.payload.volume,
          muted: event.payload.muted,
        }
        return
      case 'mode':
        snapshot.value = { ...snapshot.value, mode: event.payload.mode }
        return
      case 'rate':
        snapshot.value = { ...snapshot.value, rate: event.payload.rate }
        return
      case 'ended': {
        // 新的 ended 先清掉上一首遗留的兜底，避免旧曲目定时器误触发 next()
        clearLocalEndedFallback()
        // 无网同步续播：自然播完 → 收口事件（参与冷却）
        flushSyncResumePlay(true, snapshot.value.durationMs)
        snapshot.value = { ...snapshot.value, positionMs: 0 }

        const endedTrackId = event.payload.trackId || snapshot.value.trackId || ''
        const libraryStore = useLibraryStore()
        const endedTrack = libraryStore.getTrack(endedTrackId)
        if (endedTrack && networkDescriptorForTrack(endedTrack)) {
          // 网络曲目：后端不会自动切歌，前端在收到 ended 后主动播放下一首。
          void next()
          return
        }
        // 本地曲兜底：Rust 正常时紧随本事件会推 track 事件（见 case 'track' 清除兜底）。
        // 若 tick 门关闭（如焦点丢失令 status=Paused）后端不再切歌，则延时自救一次。
        if (!endedTrackId || typeof window === 'undefined') return
        localEndedTrackId = endedTrackId
        localEndedFallbackTimer = window.setTimeout(() => {
          localEndedFallbackTimer = null
          const fallbackTrackId = localEndedTrackId
          localEndedTrackId = null
          if (!fallbackTrackId) return
          // 仍是同一首才算未推进；已切歌 / 已在播放则主路径生效，放弃兜底避免双跳。
          if (snapshot.value.trackId !== fallbackTrackId) return
          if (snapshot.value.status === 'playing') return
          void next()
        }, LOCAL_ENDED_FALLBACK_MS)
        return
      }
      case 'error':
        snapshot.value = {
          ...snapshot.value,
          status: 'error',
          error: event.payload.message,
        }
        return
      default:
        return
    }
  }

  /**
   * 初始化播放 store。
   * @param opts.skipBackendInit 跳过后端 `player_init`（该命令在存在 track_id 时会续播/恢复，
   *        重复调用会意外解除暂停）。独立悬浮歌词窗口等第二前端用它只订阅事件 + 拉快照，避免影响主播放。
   */
  async function init(opts?: { skipBackendInit?: boolean }): Promise<void> {
    if (initialized.value) return
    await execute(async () => {
      // 先订阅再初始化：避免引擎就绪后的首个事件丢失（如恢复上次播放）
      unsubscribe = playerService.subscribe((event) => applyEvent(event))
      // 注册 compat-play 接管监听：Rust 在「续播 / 连播 / 手动点歌」命中需 core 解码的曲目
      // （DTS/DSD/APE 等）时 stage_compat 占位（同步队列/快照）后发此事件，
      // 前端走 playCompat 静默接管（core 就绪后自动切播）。必须先于 playerService.init() 注册，
      // 以捕获启动续播场景（主窗口专用；独立悬浮窗口不注册，避免重复接管）。
      if (!opts?.skipBackendInit && isTauriRuntime()) {
        compatUnsub = await listen<{ trackId: string; context: PlayContext }>(
          'compat-play',
          (e) => {
            void playCompat(e.payload.trackId, e.payload.context)
          },
        )
      }
      // 网络 NAS 起播：后端先完成缓存 + 引擎起播，再广播单曲上下文，
      // 悬浮歌词 / 工作台等第二窗口据此同步队列，不重复发起播放命令。
      if (isTauriRuntime()) {
        queueRefreshUnsub = await listen<PlayContext>('playback://queue-refresh', (e) => {
          // 后端网络播放已接收前端传入的真实队列；事件若晚于 adoptExternalPlayback 到达，
          // 不能把曲库队列覆盖回单曲，否则 ended 后 queueNextId() 必然返回 null。
          const currentId = snapshot.value.trackId ?? ''
          const stillInQueue =
            !!currentId && !!currentContext.value?.trackIds.includes(currentId)
          if (!stillInQueue) currentContext.value = e.payload
          void playerService.snapshot().then(applySnapshot).catch(() => {})
        })
      }
      // 断点续播：后端恢复的上次播放上下文（队列显示据此还原）。
      // 仅主窗口走完整后端初始化；悬浮窗口等第二前端跳过，避免意外续播。
      if (!opts?.skipBackendInit) {
        const restoredContext = await playerService.init()
        if (restoredContext) currentContext.value = restoredContext
      }
      // 队列回填：独立小组件 / 工作台等第二前端（skipBackendInit）拿不到断点上下文；
      // 被「释放内存」销毁后重建的主窗口同理（player_init 的断点只消费一次）。
      // 后端仍持有当前播放上下文，只读取回填，避免队列显示为空。
      if (!currentContext.value && isTauriRuntime()) {
        const liveContext = await fetchPlayContext().catch(() => null)
        if (liveContext) currentContext.value = liveContext
      }
      applySnapshot(await playerService.snapshot())
      sleepTimer.value = await playerService.sleepTimerStatus()
      initialized.value = true
    })
    /** 统一的媒体控制指令分发（SMTC 与 Android 原生 MediaSession 共用） */
    function applyMediaAction(action: string): void {
      switch (action) {
        case 'play':
          void resume()
          break
        case 'pause':
          void pause()
          break
        case 'stop':
          void stop()
          break
        case 'next':
          void next()
          break
        case 'previous':
          void previous()
          break
        default:
          if (action.startsWith('seek:')) {
            const ms = Number(action.slice(5))
            if (Number.isFinite(ms)) void seek(Math.max(0, ms))
          } else if (action.startsWith('seek-relative:')) {
            // 车机/通知的快退快进：相对当前位置，按总时长裁剪
            const delta = Number(action.slice('seek-relative:'.length))
            if (Number.isFinite(delta)) {
              const duration = snapshot.value.durationMs
              const next = snapshot.value.positionMs + delta
              void seek(Math.min(Math.max(0, next), duration > 0 ? duration : next))
            }
          } else if (action.startsWith('volume:')) {
            const v = Number(action.slice(7))
            if (Number.isFinite(v)) void setVolume(clamp01(v / 100))
          }
          break
      }
    }

    // 系统媒体控制按钮（任务栏/锁屏/耳机线控）：仅桌面端生效，
    // 浏览器预览无此事件，listen 失败静默忽略
    listen<{ action: string }>('smtc://button', (e) => applyMediaAction(e.payload.action))
      .then((unsub) => {
        smtcUnsub = unsub
      })
      .catch(() => {
        smtcUnsub = null
      })

    // 桌面端：主窗口恢复可见（还原 / 托盘唤回）时重新拉一次播放快照。
    // 后台期间 Progress 推送降到 1Hz，恢复瞬间最多落后 1s；拉一次快照立即对齐，
    // 避免进度条回到前台后先空跑一段再追上。
    if (!opts?.skipBackendInit && isTauriRuntime()) {
      listen('main://resumed', () => {
        void playerService
          .snapshot()
          .then((next) => applySnapshot(next))
          .catch(() => {})
      })
        .then((unsub) => {
          mainResumedUnsub = unsub
        })
        .catch(() => {
          mainResumedUnsub = null
        })
    }

    // Android：原生 MediaSession 把蓝牙 / 线控指令经 WebView 事件回传前端
    if (typeof window !== 'undefined') {
      // 曲库扫描新增曲目后增量追加到当前播放队列
      if (tracksAddedHandler) window.removeEventListener('library-tracks-added', tracksAddedHandler)
      tracksAddedHandler = (ev) => {
        const ids = (ev as CustomEvent<string[]>).detail
        if (Array.isArray(ids)) appendTracksToQueue(ids)
      }
      window.addEventListener('library-tracks-added', tracksAddedHandler)

      // 重复 init（HMR / 重连）时先摘掉旧监听，避免回调叠加
      if (androidMediaKeyHandler) window.removeEventListener('android-media-key', androidMediaKeyHandler)
      if (androidAudioDeviceHandler) window.removeEventListener('android-audio-device', androidAudioDeviceHandler)

      // 撤掉排队监听并补发 init 期间收到的指令；与常驻监听不重叠，同一条指令只处理一次
      if (earlyMediaKeyHandler) {
        window.removeEventListener('android-media-key', earlyMediaKeyHandler)
        earlyMediaKeyHandler = null
      }

      androidMediaKeyHandler = (ev) => {
        const detail = (ev as CustomEvent<{ action: string }>).detail
        if (detail && typeof detail.action === 'string') applyMediaAction(detail.action)
      }
      window.addEventListener('android-media-key', androidMediaKeyHandler)
      for (const action of pendingMediaActions.splice(0)) applyMediaAction(action)

      // 耳机插拔 / 蓝牙连接或断开：旧 cpal/Oboe 流仍绑定在失效设备上，
      // 不重建就会出现「进度继续走但没声音」，且 pause/resume 无法恢复。
      /** 等系统完成路由切换后重建输出流；连续设备回调合并为一次 */
      function scheduleReopen(): void {
        if (reopenTimer !== null) window.clearTimeout(reopenTimer)
        reopenTimer = window.setTimeout(() => {
          reopenTimer = null
          void reopenOutput()
        }, 400)
      }
      androidAudioDeviceHandler = (ev) => {
        const detail = (ev as CustomEvent<{ kind: string; type?: string }>).detail
        const kind = detail?.kind
        // 'focus' 是音频焦点变化回执，不是设备变化：若照常处理会把 androidDeviceType
        // 置成 'unknown' 污染设备音量记忆，并无条件 scheduleReopen 重建输出流
        // （打断正在播放的曲目 / 清掉预加载）。
        if (kind === 'focus') return
        const nextType = detail?.type || (kind === 'noisy' ? 'speaker' : androidDeviceType)
        if (nextType !== androidDeviceType) {
          // 切走前记下当前设备音量；回到该设备时恢复，避免蓝牙切外放后突然震耳。
          deviceVolumes[androidDeviceType] = snapshot.value.volume
          androidDeviceType = nextType
          try {
            localStorage.setItem(
              ANDROID_DEVICE_VOLUME_STORAGE_KEY,
              JSON.stringify(deviceVolumes),
            )
          } catch {
            /* 存储不可用时仅本次会话有效 */
          }
          const remembered = deviceVolumes[nextType]
          if (typeof remembered === 'number' && remembered >= 0 && remembered <= 1) {
            void setVolume(remembered)
          }
        }
        // 拔掉耳机 / 切蓝牙的 noisy 不再暂停：reopenOutput 不改状态机，
        // 重建后可在新设备继续播放；若在这里 pause 将没有可靠恢复路径，
        // 会永久停在 Paused 并关闭 Rust tick 门导致播完不续播。
        // 仍要安排重建，否则恢复播放时旧流依旧绑在已拔掉的设备上。
        scheduleReopen()
      }
      window.addEventListener('android-audio-device', androidAudioDeviceHandler)
    }
  }

  /** 播放单曲；context 缺省时后端按"曲库全量"作为上下文
   *
   *  `explicit` = 是否为**用户主动**点播（默认 true）。
   *  自动跳过路径（解码失败后顺延）传 false —— 那不是用户意图，
   *  不应把曲目标成 bypass（否则它就不会进入冷却集）。
   */
  async function play(
    trackIdIn: string,
    context?: PlayContext,
    explicit = true,
  ): Promise<void> {
    let trackId = trackIdIn
    const libraryStore = useLibraryStore()
    const track = libraryStore.getTrack(trackId)
    if (track && networkDescriptorForTrack(track)) {
      if (context) currentContext.value = context
      // 网络曲目同样是用户显式点播 → 登记 bypass 意图（后端起播也会推 track 事件）
      if (explicit) syncResume.expectExplicit(trackId)
      try {
        const descriptor = networkDescriptorForTrack(track)!
        const result = await labNetworkPlay(
          descriptor.node,
          descriptor.server,
          descriptor.smb,
          descriptor.webdav,
          currentContext.value ?? undefined,
        )
        if (result) {
          // 后端已探测缓存文件的真实元数据（时长/码率/采样率/封面），回填到曲库对象。
          // 保留 webdav:// / smb:// URI，避免影响后续预加载与起播。
          libraryStore.patchNetworkTrackMeta(result.track)
          // 当前曲目已由 lab_network_play 落盘：记入已缓存，repeat-all 回绕时不再重复下载。
          networkPrefetchDone.add(result.track.id)
          networkPrefetchFailed.delete(result.track.id)
          await adoptExternalPlayback(result.track.id, result.context, true)
          void prefetchNetworkTracks()
        }
      } catch (cause) {
        syncResume.clearExplicit()
        snapshot.value = { ...snapshot.value, status: 'error', error: normalizeError(cause).message }
        void skipToNextTrack()
      }
      return
    }
    // 解析占位（可能改变 trackId）：复用统一错误处理，但不因解析失败阻断起播
    await execute(async () => {
      const libraryStore = useLibraryStore()
      const track = libraryStore.getTrack(trackId)
      const isIsoPlaceholder = !!track && /\.iso$/i.test(track.filePath)
      if (track?.metadataPending && !isIsoPlaceholder) {
        // 后台补解析：后端完成后统一走 `tracks-resolved` 事件增量更新，不阻塞起播
        void libraryService.resolveTrack(trackId).catch(() => {})
      } else if (track?.metadataPending) {
        // ISO 占位：必须先解析（整碟镜像，引擎不能直接播）
        const resolved = await libraryStore.resolveTrack(trackId)
        if (resolved.length > 0) trackId = resolved[0].id
      } else if (track && hasUnknownMetadata(track)) {
        // 媒体播放：文本字段仍为未知占位时，后台重读文件头，不阻塞起播
        void libraryService.resolveTrack(trackId).catch(() => {})
      }
    })
    if (context) currentContext.value = context
    snapshot.value = {
      ...snapshot.value,
      status: 'loading',
      trackId,
      positionMs: 0,
      durationMs: 0,
      error: null,
    }
    try {
      // 无网同步续播：用户显式点播 → 记为 bypass（不抑制自动选曲）。
      // 注：自动连播由后端推进，不经过本函数，故此处一定是用户意图。
      //
      // **必须在发起播放前登记**：后端 `track` 事件与本 await 的返回没有顺序
      // 保证，事件若晚到，只能靠这个 id 在事件处理时认领（见 utils/syncResume.ts）。
      if (explicit) syncResume.expectExplicit(trackId)
      await playerService.play(trackId, context)
      applySnapshot(await playerService.snapshot())
      // 事件已先到达（pending 已指向本曲目）→ 直接补标记；
      // 事件尚未到达 → 保留 id 供事件处理时认领。
      if (explicit) syncResume.markExplicit(trackId)
    } catch (cause) {
      // 起播失败：撤销显式意图，避免下一首被误标为 bypass。
      // 后端 `play_or_skip` 已在本曲打不开时自动向后跳过，能抛到这里说明
      // 候选已耗尽（或引擎不可用）；前端不再二次 next()，否则会连锁跳过整张专辑。
      syncResume.clearExplicit()
      const msg = (cause as { message?: string } | null)?.message || String(cause)
      snapshot.value = { ...snapshot.value, status: 'error', error: msg }
    }
  }

  /**
   * compat 层静默接管（后端 stage_compat 已同步队列/快照并发出 compat-play 事件）。
   * 与 play 的区别：不走 playerService.play——那会对 compat 曲目再次触发后端占位，
   * 形成 compat-play 事件回环。不调 applySnapshot：兜底通道的 track/playing 事件
   * 会随后到达，若用后端 Loading 快照覆盖会令 UI 卡在加载态。
   */
  async function playCompat(trackId: string, context?: PlayContext): Promise<void> {
    if (context) currentContext.value = context
    await playerService.playCompat?.(trackId, context)
  }

  /**
   * 从列表上下文播放（TrackList 双击时调用）。
   * startIndex 由前端传入，保证"下一首"语义与用户所见列表一致。
   */
  async function playFromContext(trackId: string, context: PlayRequestContext): Promise<void> {
    await play(trackId, context)
  }

  /** 网络曲目不可用时跳过：优先按前端队列继续，队列末端回落到底层播放器。 */
  async function skipToNextTrack(): Promise<void> {
    const ctx = currentContext.value
    const id = snapshot.value.trackId
    if (!ctx || !id) {
      await next()
      return
    }
    const index = ctx.trackIds.indexOf(id)
    const nextId = index >= 0 ? ctx.trackIds[index + 1] : undefined
    // 自动顺延（非用户意图）→ 不标 bypass
    if (nextId) await play(nextId, ctx, false)
    else await next()
  }

  /** 把新入库的曲目增量追加到当前播放队列（前端上下文层）。 */
  function appendTracksToQueue(ids: string[]): void {
    if (ids.length === 0) return
    const current = currentContext.value
    const existing = new Set(current?.trackIds ?? [])
    const added = ids.filter((id) => !existing.has(id))
    if (added.length === 0) return
    currentContext.value = current
      ? { ...current, trackIds: [...current.trackIds, ...added] }
      : {
          source: 'library',
          sourceId: null,
          trackIds: added,
        }
  }

  /**
   * 预缓存窗口：严格后续 3 首"需要本地解码的网络媒体文件"。
   *
   * 固定为 3（设计要求），不再读 localStorage——避免异常值（0 / NaN）让
   * 预取静默空转。只统计网络媒体：本地曲目不占预取名额。
   */
  /** 同一曲目同一时刻只允许一个下载任务在途 */
  const networkPrefetching = new Set<string>()
  /** 已成功落盘缓存的曲目，队列切换时不重复下载 */
  const networkPrefetchDone = new Set<string>()
  /** 预取失败的曲目：本次会话不再重复尝试（避免队列切换时风暴）；真正起播时 lab_network_play 仍会重试 */
  const networkPrefetchFailed = new Set<string>()

  /** 仅在开发构建输出诊断，不进入生产包、不构成用户可见文案 */
  function prefetchDebug(...args: unknown[]): void {
    if (!import.meta.env.DEV) return
    console.debug('[network-prefetch]', ...args)
  }

  /**
   * 在当前曲目播放期间，后台预缓存后续 3 首网络媒体（webdav:// / smb://）。
   *
   * 触发条件：
   *  - 必须处于播放队列上下文中，且当前曲目在队列里；
   *  - 当前曲目已真正起播（status !== 'loading'）——不在起播阶段抢带宽，
   *    保证预缓存不影响当前正在播放的曲目；
   *  - 只筛选"需要本地解码的网络媒体文件"（由 networkDescriptorForTrack 判定），
   *    本地曲目跳过且不占 3 首名额；
   *  - 从当前曲目之后顺序扫描，凑满 3 首网络曲目即止（本地曲目穿插其间也照常向后找）。
   *
   * 下载串行执行，失败记录到 failed 集合，不起播、不弹错误、不改变快照。
   */
  async function prefetchNetworkTracks(): Promise<void> {
    const context = currentContext.value
    const currentId = snapshot.value.trackId
    if (!context || !currentId) return
    if (snapshot.value.status === 'loading') return
    const index = context.trackIds.indexOf(currentId)
    if (index < 0) return

    const libraryStore = useLibraryStore()
    const isNetworkTrack = (id: string): boolean => {
      const track = libraryStore.getTrack(id)
      return !!track && !!networkDescriptorForTrack(track)
    }
    const alreadyHandled = (id: string): boolean =>
      networkPrefetching.has(id) || networkPrefetchDone.has(id) || networkPrefetchFailed.has(id)
    const ids = selectNetworkPrefetchIds(
      context.trackIds,
      currentId,
      isNetworkTrack,
      alreadyHandled,
    )
    const candidates: Array<{ id: string; descriptor: NetworkPlaybackDescriptor }> = []
    for (const id of ids) {
      const track = libraryStore.getTrack(id)
      const descriptor = track ? networkDescriptorForTrack(track) : null
      if (descriptor) candidates.push({ id, descriptor })
    }
    if (candidates.length === 0) return
    prefetchDebug('scheduling', candidates.length, 'of', NETWORK_PREFETCH_COUNT)

    for (const { id, descriptor } of candidates) {
      networkPrefetching.add(id)
      try {
        // 串行预取，避免多首并发抢占当前播放带宽。
        const result = await labNetworkPrepare(
          descriptor.node,
          descriptor.server,
          descriptor.smb,
          descriptor.webdav,
        )
        if (result) {
          networkPrefetchDone.add(id)
          networkPrefetchFailed.delete(id)
          prefetchDebug('cached', id)
        } else {
          // 非 Tauri 预览（返回 null）：不当作失败，避免预览模式永久占位。
          prefetchDebug('skipped', id)
        }
      } catch (cause) {
        networkPrefetchFailed.add(id)
        prefetchDebug('failed', id, normalizeError(cause).message)
      } finally {
        networkPrefetching.delete(id)
      }
    }
  }

  /**
   * 接纳后端已起播的网络曲目（实验室·网络 NAS）。
   * 不调用 playerService.play：那会按曲库 id 取曲目并再次起播，而网络曲目只存在于后端内存。
   */
  async function adoptExternalPlayback(
    trackId: string,
    context: PlayContext,
    keepCurrentContext = false,
  ): Promise<void> {
    if (!keepCurrentContext) currentContext.value = context
    try {
      applySnapshot(await playerService.snapshot())
    } catch {
      snapshot.value = {
        ...snapshot.value,
        status: 'playing',
        trackId,
        positionMs: 0,
        durationMs: 0,
        error: null,
      }
    }
  }

  async function pause(): Promise<void> {
    if (inflightTransport.value) return
    inflightTransport.value = true
    try {
      await execute(async () => {
        await playerService.pause()
        applySnapshot(await playerService.snapshot())
      })
    } finally { inflightTransport.value = false }
  }

  async function resume(): Promise<void> {
    if (inflightTransport.value) return
    inflightTransport.value = true
    try {
      await execute(async () => {
        await playerService.resume()
        applySnapshot(await playerService.snapshot())
      })
    } finally { inflightTransport.value = false }
  }

  async function stop(): Promise<void> {
    // 无网同步续播：停止 → 收口当前未播完的播放
    flushSyncResumePlay(false)
    await execute(async () => {
      await playerService.stop()
      applySnapshot(await playerService.snapshot())
    })
  }

  /** 播放/暂停切换（快捷键、播放条按钮共用入口）
   *  注意：toggle 内部直接调 playerService.pause()/resume()，不走 store 封装的 pause()/resume()。
   *  原因是 pause/resume 本身已带 inflightTransport 锁——如果 toggle 先设锁再调它们，
   *  子函数的锁检测会触发"已在途，忽略"导致实际不执行。 */
  async function toggle(): Promise<void> {
    if (inflightTransport.value) return
    inflightTransport.value = true
    try {
      if (snapshot.value.status === 'playing') {
        await execute(async () => {
          await playerService.pause()
          applySnapshot(await playerService.snapshot())
        })
      } else {
        await execute(async () => {
          await playerService.resume()
          applySnapshot(await playerService.snapshot())
        })
      }
    } finally { inflightTransport.value = false }
  }

  /**
   * 队列里下一首曲目 id（按播放模式）。网络曲目由前端驱动续播，
   * 因为后端网络播放用单曲上下文，其 next() 无法定位队列中的下一首。
   */
  function queueNextId(): string | null {
    const ctx = currentContext.value
    if (!ctx || ctx.trackIds.length === 0) return null
    const idx = ctx.trackIds.indexOf(snapshot.value.trackId ?? '')
    if (idx < 0) return null
    const mode = snapshot.value.mode
    if (mode === 'repeat-one') return ctx.trackIds[idx]
    if (mode === 'shuffle' && ctx.trackIds.length > 1) {
      const others = ctx.trackIds.filter((id) => id !== snapshot.value.trackId)
      return others.length > 0 ? others[Math.floor(Math.random() * others.length)] : null
    }
    if (idx + 1 < ctx.trackIds.length) return ctx.trackIds[idx + 1]
    return mode === 'repeat-all' ? ctx.trackIds[0] : null
  }

  /** 当前曲目是否为网络媒体（需要走缓存起播路径） */
  function isCurrentNetworkTrack(): boolean {
    // 曲库里的网络 URI 是最可靠的判据；实验室 DLNA 节点 URI 无法还原请求参数，
    // 但上下文仍标记为 network-nas，续播也应留在前端而不误调后端 player_next。
    if (currentContext.value?.sourceId === 'network-nas') return true
    const track = useLibraryStore().getTrack(snapshot.value.trackId ?? '')
    return !!track && !!networkDescriptorForTrack(track)
  }

  async function next(): Promise<void> {
    if (inflightTransport.value) return
    // 网络曲目：后端单曲上下文无法续播，改由前端按队列重新起播（重新命中缓存）。
    if (isCurrentNetworkTrack()) {
      if (networkNextBusy.value) return
      networkNextBusy.value = true
      try {
        const nextId = queueNextId()
        if (nextId) {
          // 自动连播（非用户点播某首）→ 不标 bypass，与随机选择等价
          await play(nextId, currentContext.value ?? undefined, false)
        } else {
          await stop()
        }
      } finally {
        networkNextBusy.value = false
      }
      return
    }
    inflightTransport.value = true
    try {
      await execute(async () => {
        await playerService.next()
        applySnapshot(await playerService.snapshot())
      })
    } finally { inflightTransport.value = false }
  }

  async function previous(): Promise<void> {
    if (inflightTransport.value) return
    inflightTransport.value = true
    try {
      await execute(async () => {
        await playerService.previous()
        applySnapshot(await playerService.snapshot())
      })
    } finally { inflightTransport.value = false }
  }

  async function seek(positionMs: number): Promise<void> {
    pendingSeekMs = Math.max(0, Math.round(positionMs))
    if (seeking) return
    seeking = true
    try {
      while (pendingSeekMs !== null) {
        const target = pendingSeekMs
        pendingSeekMs = null
        await execute(async () => {
          await playerService.seek(target)
          applySnapshot(await playerService.snapshot())
        })
      }
    } finally {
      seeking = false
    }
  }

  async function setVolume(volume: number): Promise<void> {
    const v = clamp01(volume)
    // 乐观更新：拖动音量时本地状态立即生效（滑块 / 百分比 / 图标），
    // 不必等待 IPC 往返与快照回拉；后端事件到达后会以真实值校准。
    snapshot.value = { ...snapshot.value, volume: v }
    // 只提交音量，不再额外回拉整份快照：音量事件由后端推送，
    // 少一次 IPC 往返，连续拖动时每一档都能更快落到音频线程。
    await execute(async () => {
      await playerService.setVolume(v)
    })
  }

  async function setMuted(muted: boolean): Promise<void> {
    await execute(async () => {
      await playerService.setMuted(muted)
      applySnapshot(await playerService.snapshot())
    })
  }

  async function setMode(mode: PlayMode): Promise<void> {
    await execute(async () => {
      await playerService.setMode(mode)
      applySnapshot(await playerService.snapshot())
    })
  }

  async function setRate(rate: number): Promise<void> {
    await execute(async () => {
      await playerService.setRate(Math.max(0.25, Math.min(4.0, rate)))
      applySnapshot(await playerService.snapshot())
    })
  }

  /** 设置 AB 循环区间（毫秒）；传 null 关闭 */
  async function setAbLoop(range: { aMs: number; bMs: number } | null): Promise<void> {
    await execute(async () => {
      await playerService.setAbLoop(range)
      applySnapshot(await playerService.snapshot())
    })
  }

  /** 设置睡眠定时器（delayMs 毫秒后到期；waitTrackEnd=true 时播完当前曲目才停止） */
  async function setSleepTimer(delayMs: number, waitTrackEnd = false): Promise<void> {
    await execute(async () => {
      await playerService.setSleepTimer(Math.max(0, Math.round(delayMs)), waitTrackEnd)
      sleepTimer.value = await playerService.sleepTimerStatus()
    })
  }

  /** 取消睡眠定时器 */
  async function cancelSleepTimer(): Promise<void> {
    await execute(async () => {
      await playerService.cancelSleepTimer()
      sleepTimer.value = await playerService.sleepTimerStatus()
    })
  }

  /** 从队列移除指定下标的曲目（移除当前播放曲目不打断播放） */
  async function removeFromQueue(index: number): Promise<void> {
    await execute(async () => {
      await playerService.removeFromQueue(index)
    })
  }

  /** 拖动队列项排序（当前曲目高亮由后端 Queue 事件同步） */
  async function moveInQueue(from: number, to: number): Promise<void> {
    await execute(async () => {
      await playerService.moveInQueue(from, to)
    })
  }

  /** 播放模式轮换：顺序 → 列表循环 → 单曲循环 → 随机（快捷键 R 使用） */
  const MODE_ORDER: PlayMode[] = ['order', 'repeat-all', 'repeat-one', 'shuffle']
  async function cycleMode(): Promise<void> {
    const current = MODE_ORDER.indexOf(snapshot.value.mode)
    const nextMode = MODE_ORDER[(current + 1) % MODE_ORDER.length] ?? 'order'
    await setMode(nextMode)
  }

  /** 退出前释放引擎资源与事件订阅 */
  async function dispose(): Promise<void> {
    // 撤销本地 ended 兜底定时器，避免 store 销毁后误触 next()
    clearLocalEndedFallback()
    // 无网同步续播：释放前收口当前播放事件
    flushSyncResumePlay(false)
    await execute(async () => {
      await playerService.dispose()
      unsubscribe?.()
      unsubscribe = null
      smtcUnsub?.()
      smtcUnsub = null
      compatUnsub?.()
      compatUnsub = null
      queueRefreshUnsub?.()
      queueRefreshUnsub = null
      mainResumedUnsub?.()
      mainResumedUnsub = null
      if (typeof window !== 'undefined') {
        if (tracksAddedHandler) {
          window.removeEventListener('library-tracks-added', tracksAddedHandler)
          tracksAddedHandler = null
        }
        if (reopenTimer !== null) {
          window.clearTimeout(reopenTimer)
          reopenTimer = null
        }
        if (androidMediaKeyHandler) {
          window.removeEventListener('android-media-key', androidMediaKeyHandler)
          androidMediaKeyHandler = null
        }
        if (androidAudioDeviceHandler) {
          window.removeEventListener('android-audio-device', androidAudioDeviceHandler)
          androidAudioDeviceHandler = null
        }
        if (earlyMediaKeyHandler) {
          window.removeEventListener('android-media-key', earlyMediaKeyHandler)
          earlyMediaKeyHandler = null
        }
        pendingMediaActions.length = 0
      }
      initialized.value = false
    })
  }

  /**
   * 后台补解析把占位曲目替换成 CUE / SACD 分轨（id 变了）时，把当前曲目与队列里的
   * 旧 id 平滑迁移到新分轨，避免「正在播放」悬空、队列出现失效条目。
   *
   * 仅更新引用（显示 / 队列），**不打断正在进行的音频**——引擎按文件路径播放，
   * 与前端 trackId 无关；音频流不会因后台解析而停顿或重启。
   *
   * @param remap 旧占位 id → 新分轨 id 列表（按碟内曲目顺序）
   */
  function remapTrackIds(remap: Record<string, string[]>): void {
    const entries = Object.entries(remap)
    if (entries.length === 0) return
    const oldToNew = new Map(entries)

    // 当前曲目：迁移到对应分轨的第一首（与占位同一物理文件，音频无缝延续）
    if (snapshot.value.trackId && oldToNew.has(snapshot.value.trackId)) {
      const repl = oldToNew.get(snapshot.value.trackId)!
      snapshot.value = { ...snapshot.value, trackId: repl[0] }
    }

    // 队列：把旧占位 id 就地替换为整组新分轨，保持专辑连续可播
    if (currentContext.value) {
      let changed = false
      const newIds: string[] = []
      for (const id of currentContext.value.trackIds) {
        const repl = oldToNew.get(id)
        if (repl) {
          changed = true
          newIds.push(...repl)
        } else {
          newIds.push(id)
        }
      }
      if (changed) {
        currentContext.value = { ...currentContext.value, trackIds: newIds }
      }
    }
  }

  /** 当前曲目 → 下一曲是否走 gapless（同专辑/CUE/SACD 连续轨），下发状态机 */
  function applyGaplessForCurrent(): void {
    const id = snapshot.value.trackId
    const ctx = currentContext.value
    if (!id || !ctx) {
      void playerService.setGapless(false)
      return
    }
    const idx = ctx.trackIds.indexOf(id)
    if (idx < 0 || idx + 1 >= ctx.trackIds.length) {
      void playerService.setGapless(false)
      return
    }
    const libraryStore = useLibraryStore()
    const settingsStore = useSettingsStore()
    const current = libraryStore.getTrack(id)
    const next = libraryStore.getTrack(ctx.trackIds[idx + 1])
    void playerService.setGapless(
      settingsStore.gaplessAuto && shouldPlayGapless(current, next),
    )
  }

  // 起播后预取下一首元数据：自动连播 / 手动切歌时即时出声，无需现场解析占位
  // （只补普通占位标签，CUE 分轨播放时按需给精确时长）。预取接下来 3 首。
  watch(
    () => snapshot.value.trackId,
    (id) => {
      if (!id) return
      const ctx = currentContext.value
      if (!ctx) return
      const idx = ctx.trackIds.indexOf(id)
      if (idx < 0) return
      const next = ctx.trackIds.slice(idx + 1, idx + 4)
      if (next.length > 0) void useLibraryStore().resolveTracks(next)
      void prefetchNetworkTracks()
      applyGaplessForCurrent()
    },
  )

  watch(
    () => useSettingsStore().gaplessAuto,
    () => applyGaplessForCurrent(),
  )

  return {
    snapshot,
    initialized,
    currentContext,
    queueTrackIds,
    currentIndex,
    sleepTimer,
    /** 传输命令在途：toggle/next/previous/pause/resume 执行期间为 true，
     *  所有播放控件据此 disabled 忽略重复点击，避免快速连点。 */
    inflightTransport,
    applySnapshot,
    applyEvent,
    init,
    play,
    playFromContext,
    appendTracksToQueue,
    adoptExternalPlayback,
    pause,
    resume,
    stop,
    toggle,
    next,
    previous,
    seek,
    setVolume,
    setMuted,
    setMode,
    setRate,
    setAbLoop,
    cycleMode,
    setSleepTimer,
    cancelSleepTimer,
    removeFromQueue,
    moveInQueue,
    remapTrackIds,
    dispose,
  }
})
