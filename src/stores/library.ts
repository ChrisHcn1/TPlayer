/**
 * library store
 *
 * 职责：持有曲库曲目 / 专辑 / 艺术家 / CUE 专辑聚合视图、收藏集合、最近播放、
 * 扫描进度与搜索关键词；数据来源为 services/library（Tauri 命令或 Web 预览实现），
 * 本 store 不做文件系统访问。
 *
 * 与旧版的差异：
 *  - 旧版曲目数据与 UI 逻辑混在 App.vue，扫描进度靠轮询；
 *  - v2 扫描进度由后端事件推送，前端只做展示；
 *  - 收藏 / 最近播放为独立状态，不再寄生在曲目对象上。
 */
import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import { listen } from '@tauri-apps/api/event'

import { WEB_LIBRARY_SCAN_PROGRESS_EVENT } from '../constants'

import {
  analyzeMissingLoudness as analyzeMissingLoudnessIpc,
  reanalyzeAllLoudness as reanalyzeAllLoudnessIpc,
  getLoudnessCoverage as getLoudnessCoverageIpc,
  libraryService,
} from '../services/library'
import type { LoudnessCoverage } from '../services/library'
import { isTauriRuntime, normalizeError } from '../services/ipc'
import { useToastStore } from './toast'
import { t } from '../i18n'
import type {
  Album,
  Artist,
  LibraryStats,
  RecentEntry,
  RenamePreviewItem,
  RenameResult,
  SacdExportResult,
  ScanProgress,
  TagField,
  TagPatch,
  TagWriteOutcome,
  Track,
} from '../types'

function createIdleScanProgress(): ScanProgress {
  return { stage: 'idle', processed: 0, total: 0, currentPath: null, error: null }
}

/** 后端扫描进度的网络根跳过机器码前缀（与 net_guard.rs 保持一致） */
const NETWORK_SKIP_MARKER = '__TPLAYER_NETWORK_ROOTS_SKIPPED__:'

/** 后端只传机器码与数量，文案由前端按当前语言解析（i18n） */
function resolveScanError(raw: string | null): string | null {
  if (!raw) return null
  if (raw.startsWith(NETWORK_SKIP_MARKER)) {
    const count = Number.parseInt(raw.slice(NETWORK_SKIP_MARKER.length), 10) || 0
    return t('library.scan.networkRootsSkipped', { count })
  }
  return raw
}

/**
 * 搜索结果短缓存：仅对 <3 字符的短关键词缓存。
 *
 * 长关键词匹配集小、遍历快，缓存收益不大；短关键词命中面广、
 * 每次按键都会重扫全库，缓存收益最高。
 *
 * 用 WeakMap 持 list 引用：list 被整体替换（applyTrackList / applyResolvedTracks）
 * 时旧引用自动 GC，缓存随之失效，无需手动清理。
 * 返回的数组仅供只读遍历，调用方不得修改。
 */
const shortSearchCache = new WeakMap<Track[], Map<string, Track[]>>()

function getCachedSearch(list: Track[], kw: string): Track[] | null {
  const byKw = shortSearchCache.get(list)
  if (!byKw) return null
  return byKw.get(kw) ?? null
}

function setCachedSearch(list: Track[], kw: string, result: Track[]): void {
  let byKw = shortSearchCache.get(list)
  if (!byKw) {
    byKw = new Map()
    shortSearchCache.set(list, byKw)
  }
  byKw.set(kw, result)
}

/** 自动扫描的最小间隔：所有平台每天至多一次（手动触发不受此限制）。 */
const AUTO_SCAN_INTERVAL_MS = 24 * 60 * 60 * 1000
/** 上次自动扫描时刻（毫秒），持久化以跨重启生效。 */
const AUTO_SCAN_STORAGE_KEY = 'tplayer.library.lastAutoScanAt'

function readLastAutoScanAt(): number {
  try {
    const raw = localStorage.getItem(AUTO_SCAN_STORAGE_KEY)
    const value = raw ? Number(raw) : 0
    return Number.isFinite(value) ? value : 0
  } catch {
    return 0
  }
}

function writeLastAutoScanAt(at: number): void {
  try {
    localStorage.setItem(AUTO_SCAN_STORAGE_KEY, String(at))
  } catch {
    /* 隐私模式 / 存储被禁用：仅本次会话内不持久化，不影响扫描 */
  }
}

/**
 * 搜索用小写关键词串的缓存（WeakMap：曲目对象被替换 / 回收后自动失效）。
 *
 * 记录生成时的字段快照：标题 / 专辑按值比较，艺术家按数组引用 + 长度比较，
 * 字段变化（如元数据回填）时自动重建。这样每次按键只需对全库曲目做
 * 一次 `includes`，不再为每首曲目重复拼接 + toLowerCase 分配新字符串。
 */
interface SearchHaystack {
  title: string
  album: string
  artists: string[]
  artistCount: number
  hay: string
}

const haystackCache = new WeakMap<Track, SearchHaystack>()

function trackHaystack(track: Track): string {
  const cached = haystackCache.get(track)
  if (
    cached &&
    cached.title === track.title &&
    cached.album === track.album &&
    cached.artists === track.artists &&
    cached.artistCount === track.artists.length
  ) {
    return cached.hay
  }
  const hay = `${track.title} ${track.artists.join(' ')} ${track.album}`.toLowerCase()
  haystackCache.set(track, {
    title: track.title,
    album: track.album,
    artists: track.artists,
    artistCount: track.artists.length,
    hay,
  })
  return hay
}

/**
 * 曲目关键词匹配（调用方保证 key 已 trim + lowercase）。
 * 主匹配域：标题 / 艺术家 / 专辑；
 * 附加匹配域：文件后缀名（如 "flac"、".flac"、"dsf"），供内部按格式筛选用，UI 不提示。
 */
export function matchTrackKeyword(track: Track, key: string): boolean {
  // 支持「不匹配」模式：以 "-" 前缀的关键词表示排除匹配
  // （例如 "-flac" 匹配所有非 flac 曲目；可与普通关键词组合由调用方拆分）。
  const trimmed = key.trim()
  if (trimmed.startsWith('-')) {
    return !matchTrackKeyword(track, trimmed.slice(1).trim())
  }
  if (trackHaystack(track).includes(trimmed)) {
    return true
  }
  // 后缀名匹配：取最后一个点之后的片段（无点时沿用整个文件名，与旧实现一致）
  const filePath = track.filePath
  const dot = filePath.lastIndexOf('.')
  const ext = (dot >= 0 ? filePath.slice(dot + 1) : filePath).toLowerCase()
  if (ext.length === 0) return false
  // 去掉 key 的前导点（等价于旧的 `key.replace(/^\.+/, '')`）
  let bare = trimmed
  let i = 0
  while (i < bare.length && bare.charCodeAt(i) === 46) i++
  if (i > 0) bare = bare.slice(i)
  return ext === bare
}

/**
 * 是否为 SACD 的 5.1 环绕轨（后端 `SacdArea` 序列化为 `"MultiCh"`）。
 *
 * 与立体声区逐曲对应、标题仅差 `[5.1]` 后缀，普通列表需要去重，
 * 只有 SACD 专辑页的区域切换才展示。
 */
export function isSacdMultich(track: Track): boolean {
  return String(track.sacdArea ?? '').toLowerCase() === 'multich'
}

/**
 * 「同一首歌」去重键（与后端 `not_duplicate_song()` 口径一致）：
 * 主艺人 + 标题 + 专辑 + 格式。
 *  - 格式不同（flac / mp3 / ape 各一份）视为不同版本，都保留；
 *  - SACD 虚拟分轨不参与（其立体声 / 5.1 两套由专辑页区域切换表达）；
 *  - CUE 分轨标题带「曲目号 - 标题」且指向同一镜像，按此键也不相撞。
 */
function songDedupKey(track: Track): string {
  const primary = (track.artists[0] ?? '').trim().toLowerCase()
  return [primary, track.title.trim().toLowerCase(), track.album.trim().toLowerCase(), (track.format ?? '').trim().toLowerCase()].join('\u0001')
}

/**
 * 列表兜底去重：同一首歌只保留首条（后端 `library_tracks` 已做同键去重，
 * 这里再挡一层，防止旧库残留 / 增量合并路径漏折导致列表出现重复项）。
 * 保持传入顺序，不做重排。
 */
function dedupeSongs(list: Track[]): Track[] {
  const seen = new Set<string>()
  const out: Track[] = []
  for (const track of list) {
    if (track.isSacd === true) {
      out.push(track)
      continue
    }
    const key = songDedupKey(track)
    if (seen.has(key)) continue
    seen.add(key)
    out.push(track)
  }
  return out
}

/**
 * 当前 `allTracks` 的去重键集合（增量合并时避免 O(n) 全量 `dedupeSongs`）。
 * 与 `allTracks` 保持同步：每次 `allTracks` 被整体替换（refresh / 移除 / 元数据回填）
 * 后调用 `syncDedupSeen` 重建；增量 `applyResolvedTracks` 时就地增删，确保准确性。
 */
const songDedupSeen = new Set<string>()

function syncDedupSeen(list: Track[]): void {
  songDedupSeen.clear()
  for (const track of list) {
    if (track.isSacd === true) continue
    songDedupSeen.add(songDedupKey(track))
  }
}

export const useLibraryStore = defineStore('library', () => {
  /**
   * 全量曲目（含 SACD 的 5.1 环绕轨）。
   *
   * ISO 的立体声区与多声道区是同一张碟的两套曲目（标题仅差 `[5.1]` 后缀），
   * 直接并排展示会像"每首歌加载了两次"。这里保留全量供 SACD 专辑页做
   * 「立体声 / 5.1 环绕」切换，普通列表统一用下面的 `tracks`（已剔除 5.1）。
   */
  const allTracks = ref<Track[]>([])
  const tracks = ref<Track[]>([])
  const albums = ref<Album[]>([])
  const cueAlbums = ref<Album[]>([])
  const sacdAlbums = ref<Album[]>([])
  const artists = ref<Artist[]>([])
  const stats = ref<LibraryStats | null>(null)
  const favoriteIds = ref<string[]>([])
  const recentEntries = ref<RecentEntry[]>([])
  const scanProgress = ref<ScanProgress>(createIdleScanProgress())
  const keyword = ref('')
  const loading = ref(false)
  const error = ref<string | null>(null)
  const toast = useToastStore()

  const isEmpty = computed(() => tracks.value.length === 0)

  const isScanning = computed(
    () =>
      scanProgress.value.stage === 'discovering' ||
      scanProgress.value.stage === 'parsing' ||
      scanProgress.value.stage === 'writing',
  )

  /**
   * 是否处于「后台补解析」阶段。
   *
   * 扫描（快速占位入库）结束后，后台线程继续解析占位条目：
   * 本地做深度解析（元数据 + CUE 分轨 + SACD 虚拟分轨），网络只读文件头。
   * 该阶段的结果**增量**推给前端（`library://tracks-resolved`），
   * 用户无需等待全部解析完就能看到已解析好的条目。
   */
  const isBackfilling = computed(() => scanProgress.value.stage === 'backfilling')

  /** 后台解析进度文案（如「后台解析 128/540」）；不在该阶段时为空串 */
  const backfillLabel = computed(() => {
    if (!isBackfilling.value) return ''
    const { processed, total } = scanProgress.value
    return total > 0 ? t('library.backfillProgress', { processed, total }) : t('library.backfillProgressUnknownTotal', { processed })
  })

  /** id → 曲目 的索引，供各视图 O(1) 取当前播放 / 歌单曲目 */
  const tracksById = computed(() => {
    const map = new Map<string, Track>()
    // 用全量索引：播放中的 5.1 轨、专辑页切换后的曲目都要能取到元数据
    for (const track of allTracks.value) map.set(track.id, track)
    return map
  })

  function getTrack(id: string | null | undefined): Track | undefined {
    if (!id) return undefined
    return tracksById.value.get(id)
  }

  const favoriteSet = computed(() => new Set(favoriteIds.value))
  function isFavorite(trackId: string): boolean {
    return favoriteSet.value.has(trackId)
  }

  /** 收藏曲目（按入库顺序，与曲目列表稳定一致） */
  const favoriteTracks = computed(() =>
    tracks.value.filter((track) => favoriteSet.value.has(track.id)),
  )

  /** 最近播放曲目（已失效的 id 自动跳过，避免幽灵条目，对齐旧版 B-07） */
  const recentTracks = computed(() =>
    recentEntries.value
      .map((entry) => tracksById.value.get(entry.trackId))
      .filter((track): track is Track => Boolean(track)),
  )

  /** 专辑 id → Album：曲库渲染后每张卡片都要按 id 取详情，避免逐卡线性查找 */
  const albumByIdMap = computed(() => {
    const map = new Map<string, Album>()
    for (const album of [...albums.value, ...cueAlbums.value, ...sacdAlbums.value]) {
      map.set(album.id, album)
    }
    return map
  })

  /** 歌手名 → Artist */
  const artistByNameMap = computed(() => {
    const map = new Map<string, Artist>()
    for (const artist of artists.value) map.set(artist.name, artist)
    return map
  })

  /** 专辑 id → 已按音轨排序的曲目；一次分组排序，后续按 id O(1) 取 */
  const tracksByAlbumId = computed(() => {
    const map = new Map<string, Track[]>()
    for (const track of allTracks.value) {
      if (!track.albumId) continue
      const list = map.get(track.albumId)
      if (list) list.push(track)
      else map.set(track.albumId, [track])
    }
    for (const list of map.values()) {
      list.sort((a, b) => (a.trackNumber ?? 0) - (b.trackNumber ?? 0))
    }
    return map
  })

  /** 歌手名 → 已按专辑 / 音轨排序的曲目 */
  const tracksByArtistName = computed(() => {
    const map = new Map<string, Track[]>()
    for (const track of tracks.value) {
      for (const name of track.artists) {
        const list = map.get(name)
        if (list) list.push(track)
        else map.set(name, [track])
      }
    }
    for (const list of map.values()) {
      list.sort((a, b) => {
        if (a.album !== b.album) return a.album.localeCompare(b.album)
        return (a.trackNumber ?? 0) - (b.trackNumber ?? 0)
      })
    }
    return map
  })

  function albumById(id: string | null | undefined): Album | undefined {
    if (!id) return undefined
    return albumByIdMap.value.get(id)
  }

  function artistByName(name: string | null | undefined): Artist | undefined {
    if (!name) return undefined
    return artistByNameMap.value.get(name)
  }

  /**
   * 专辑下的曲目（按音轨序号排序；找不到时回落到空数组）。
   * 取全量 `allTracks`：SACD 专辑页需要立体声 + 5.1 两套，按区域切换显示。
   */
  function tracksOfAlbum(albumId: string): Track[] {
    return tracksByAlbumId.value.get(albumId) ?? []
  }

  /** 艺术家的曲目（按专辑 / 音轨排序） */
  function tracksOfArtist(name: string): Track[] {
    return tracksByArtistName.value.get(name) ?? []
  }

  /**
   * 当前展示的曲目列表（本地大小写不敏感过滤：标题/歌手/专辑，另支持后缀名筛选）。
   * 大曲库后端检索在 M2 落地，视图工具条的“筛选本视图”同样复用此关键词。
   */
  function filterTracks(list: Track[], kw?: string): Track[] {
    const key = (kw ?? keyword.value).trim().toLowerCase()
    if (!key) return list
    // <3 字符短关键词命中面广，缓存其结果；list 被整体替换时 WeakMap 条目自动失效
    if (key.length < 3) {
      const cached = getCachedSearch(list, key)
      if (cached) return cached
      const result = list.filter((track) => matchTrackKeyword(track, key))
      setCachedSearch(list, key, result)
      return result
    }
    return list.filter((track) => matchTrackKeyword(track, key))
  }

  /** 把曲目列表写入 store（去重 + SACD 5.1 过滤），供全量与增量刷新共用 */
  function applyTrackList(trackList: Track[]): void {
    allTracks.value = dedupeSongs(trackList)
    syncDedupSeen(allTracks.value)
    // 普通列表剔除 SACD 5.1 环绕轨（与立体声区同曲目，只差 `[5.1]` 后缀）
    tracks.value = allTracks.value.filter((track) => !isSacdMultich(track))
  }

  /**
   * 注册实验室·网络 NAS 的临时曲目（仅内存，不落库）。
   * 后端已实际起播，这里只让播放条 / 队列按 id 找到元数据。
   */
  function upsertExternalTrack(track: Track): void {
    const allById = new Map(allTracks.value.map((item) => [item.id, item]))
    allById.set(track.id, track)
    allTracks.value = [...allById.values()]
    const visibleById = new Map(tracks.value.map((item) => [item.id, item]))
    visibleById.set(track.id, track)
    tracks.value = [...visibleById.values()]
  }

  /** 拉取曲库全量视图与收藏 / 最近播放状态 */
  async function refresh(): Promise<void> {
    loading.value = true
    error.value = null
    // 渐进式加载：先把**曲目列表**刷出来（用户立刻能看到、可交互、可播放），
    // 再把专辑 / 艺术家 / 统计等较慢的聚合转**后台**加载。避免「等所有聚合查询
    // 都跑完才出列表」——大库下那些 CTE 聚合可能好几秒，拖住整个首屏。
    let trackList: Track[] = []
    try {
      // 曲目列表是核心：单独加载，绝不被收藏等次要数据的失败连带阻断
      trackList = await libraryService.tracks()
    } catch (cause) {
      error.value = normalizeError(cause).message
      loading.value = false
      return
    }
    applyTrackList(trackList)
    // 收藏为次要数据：单独加载，失败只影响收藏标记，不影响曲目列表
    try {
      favoriteIds.value = await libraryService.favoriteIds()
    } catch {
      /* 收藏加载失败忽略：曲目列表已可用 */
    }
    loading.value = false
    // 聚合 / 最近播放：后台加载，不阻塞列表；单个失败不影响列表可用
    void (async () => {
      try {
        recentEntries.value = await libraryService.recent()
      } catch {
        /* 最近播放加载失败不阻断 */
      }
      await refreshAggregates()
    })()
  }

  /**
   * 仅刷新曲目与聚合：目录 watcher 已增量写库，收藏 / 最近播放不会因文件变化而改变，
   * 跳过这两项全量 IPC，避免批量拷入专辑时整库重拉。
   *
   * 合帧：批量拷入期间后端每个 600ms 去抖窗口各发一次 `watcher://event`，若逐一触发
   * 全量 `tracks()`，会让 tracks / tracksById / tracksByAlbumId / tracksByArtistName 等
   * 派生索引反复全量重建，大库下明显卡顿。这里做「尾沿去抖 + 单飞 + 期间补刷」：
   * 窗口内的多次事件合并为一次刷新；上一次 IPC 未回时不叠加，仅记 pending，回来后补
   * 一次确保与磁盘最终一致。
   */
  const WATCH_REFRESH_DEBOUNCE_MS = 700
  let watchRefreshTimer: ReturnType<typeof setTimeout> | null = null
  let watchRefreshInFlight = false
  let watchRefreshPending = false

  async function refreshTracksOnly(): Promise<void> {
    if (watchRefreshInFlight) {
      watchRefreshPending = true
      return
    }
    if (watchRefreshTimer != null) return
    watchRefreshTimer = setTimeout(() => {
      watchRefreshTimer = null
      void (async () => {
        watchRefreshInFlight = true
        try {
          applyTrackList(await libraryService.tracks())
          void refreshAggregates()
        } catch (cause) {
          error.value = normalizeError(cause).message
        } finally {
          watchRefreshInFlight = false
          if (watchRefreshPending) {
            watchRefreshPending = false
            void refreshTracksOnly()
          }
        }
      })()
    }, WATCH_REFRESH_DEBOUNCE_MS)
  }

  /** 触发一次扫描（扫描根目录取 settings.libraryDirs，由 Rust 侧读取配置）
   *  @param force 为 true 时忽略「未变更则跳过」优化，强制重新遍历 + 解析 */
  /** 把新增曲目 id 广播给播放器，供其增量追加到播放队列（避免循环 import） */
  function notifyAddedTracks(previousIds: Set<string>): void {
    const added = tracks.value
      .filter((track) => !previousIds.has(track.id))
      .map((track) => track.id)
    if (added.length === 0 || typeof window === 'undefined') return
    window.dispatchEvent(new CustomEvent('library-tracks-added', { detail: added }))
  }

  /**
   * 扫描单飞：启动扫描 / 设置页「立即扫描」/ 目录 watcher 可能同时触发，
   * 重复 invoke 会让后端并发遍历网络盘并多次整库刷新，界面长时间无响应。
   * 后端 `scan_busy` 已挡一层，这里再挡掉同一 WebView 内的重复调用。
   */
  let scanInFlight: Promise<void> | null = null

  async function scan(force = true): Promise<void> {
    // 并发调用必须共享同一次扫描的 Promise：原来直接 return 会让调用方误以为
    // 扫描已完成并弹出「完成」提示，但实际刷新仍在进行，列表看起来没有更新。
    if (scanInFlight) return scanInFlight
    const task = (async () => {
      error.value = null
      scanError.value = null
      const previousIds = new Set(tracks.value.map((track) => track.id))
      try {
        const changed = await libraryService.scan(force)
        // 后端「未变更则跳过」快路径不会发进度事件，也没有数据可拉；跳过整库刷新。
        if (changed) {
          await refresh()
          notifyAddedTracks(previousIds)
          // 扫描完成后显式刷新聚合（专辑/艺术家/统计），避免后台节流导致列表空
          await refreshAggregates()
        }
        // 后台补解析阶段（stage=backfilling）由后端事件驱动，
        // 不能被这里的 'done' 覆盖掉（否则「后台解析中 x/y」指示器会闪退）
        if (scanProgress.value.stage !== 'backfilling') {
          scanProgress.value = { ...scanProgress.value, stage: 'done' }
        }
        const resolved = resolveScanError(scanError.value)
        if (resolved) {
          toast.warning(resolved)
        }
      } catch (cause) {
        error.value = normalizeError(cause).message
        scanProgress.value = { ...scanProgress.value, stage: 'failed', error: error.value }
      }
    })()
    scanInFlight = task
    try {
      await task
    } finally {
      if (scanInFlight === task) scanInFlight = null
    }
  }

  /**
   * 自动扫描（启动 / 前台恢复 / 每日兜底）：所有平台 24 小时内至多一次。
   *
   * 目录实时监控（watcher）负责运行期的增量变更；这里只做「错过事件」的兜底，
   * 因此不需要频繁全量遍历网络盘。手动「立即扫描」仍走 `scan(true)`，不受限制。
   */
  async function scanDaily(): Promise<void> {
    if (Date.now() - readLastAutoScanAt() < AUTO_SCAN_INTERVAL_MS) return
    await scan(false)
    // 只有真正完成（无错误）才记时；失败下一次仍会重试
    if (!error.value) writeLastAutoScanAt(Date.now())
  }

  /**
   * Android 媒体索引快速扫描：只解析给定文件，跳过目录遍历。
   * 路径白名单与去重由 Rust 侧负责；这里只负责刷新与状态收尾。
   */
  async function scanIndexed(paths: string[]): Promise<void> {
    error.value = null
    scanError.value = null
    if (paths.length === 0) return
    const previousIds = new Set(tracks.value.map((track) => track.id))
    try {
      const changed = await libraryService.scanFiles(paths)
      if (changed) {
        await refresh()
        notifyAddedTracks(previousIds)
        await refreshAggregates()
      }
      if (scanProgress.value.stage !== 'backfilling') {
        scanProgress.value = { ...scanProgress.value, stage: 'done' }
      }
      const resolved = resolveScanError(scanError.value)
      if (resolved) toast.warning(resolved)
    } catch (cause) {
      error.value = normalizeError(cause).message
      scanProgress.value = { ...scanProgress.value, stage: 'failed', error: error.value }
    }
  }

  /**
   * 拖拽导入落地：把拖入窗口的文件/目录路径交给后端解析入库，
   * 成功后刷新曲库视图并返回入库曲目 ID 列表（供调用方建播放列表）。
   * 浏览器预览无真实文件解析，importFiles 返回空列表。
   */
  async function importDropped(paths: string[]): Promise<string[]> {
    if (paths.length === 0) return []
    const previousIds = new Set(tracks.value.map((track) => track.id))
    try {
      const ids = await libraryService.importFiles(paths)
      if (ids.length > 0) {
        await refresh()
        notifyAddedTracks(previousIds)
      }
      return ids
    } catch (cause) {
      error.value = normalizeError(cause).message
      toast.warning(error.value)
      return []
    }
  }

  async function cancelScan(): Promise<void> {
    try {
      await libraryService.cancelScan()
    } catch (cause) {
      error.value = normalizeError(cause).message
    }
  }

  /** 由后端扫描事件写入进度 */
  function applyScanProgress(progress: ScanProgress): void {
    scanProgress.value = progress
  }

  // -------------------------------------------------------------------------
  // 响度（音量归一化）覆盖率
  // -------------------------------------------------------------------------
  /** 曲库响度分析覆盖率；null = 尚未查询 */
  const loudnessCoverage = ref<LoudnessCoverage | null>(null)
  /** 一键分析缺失响度进行中 */
  const loudnessAnalyzing = ref(false)

  /** 查询曲库响度分析覆盖率（只读，不触发任何测量） */
  async function refreshLoudnessCoverage(): Promise<LoudnessCoverage | null> {
    try {
      const coverage = await getLoudnessCoverageIpc()
      loudnessCoverage.value = coverage
      return coverage
    } catch (cause) {
      // 覆盖率只是展示信息，失败不打断设置页
      console.error('[library] 读取响度覆盖率失败：', normalizeError(cause))
      return null
    }
  }

  /**
   * 一键分析曲库中缺失响度数据的曲目（后台串行，不阻塞播放）。
   * 返回本次成功分析数量；完成后自动刷新覆盖率。
   */
  async function analyzeMissingLoudness(limit?: number): Promise<number> {
    if (loudnessAnalyzing.value) return 0
    loudnessAnalyzing.value = true
    try {
      const analyzed = await analyzeMissingLoudnessIpc(limit)
      await refreshLoudnessCoverage()
      return analyzed
    } catch (cause) {
      console.error('[library] 批量响度分析失败：', normalizeError(cause))
      throw cause
    } finally {
      loudnessAnalyzing.value = false
    }
  }

  /**
   * 强制重新分析曲目响度，**覆盖**已有内嵌 ReplayGain 标签值。
   *
   * 只给高级模式用：它会把整库音频重新解码一遍，CPU 占用远高于「补分析缺失」，
   * 常规模式下不暴露。返回本次成功分析数量；完成后自动刷新覆盖率。
   */
  async function reanalyzeAllLoudness(limit?: number): Promise<number> {
    if (loudnessAnalyzing.value) return 0
    loudnessAnalyzing.value = true
    try {
      const analyzed = await reanalyzeAllLoudnessIpc(limit)
      await refreshLoudnessCoverage()
      return analyzed
    } catch (cause) {
      console.error('[library] 强制重分析响度失败：', normalizeError(cause))
      throw cause
    } finally {
      loudnessAnalyzing.value = false
    }
  }

  /**
   * 后端在完成事件里带回的扫描错误。
   *
   * Linux：NTFS 分区上的目录可能因挂载权限无法读取，后端在完成事件里带回
   * 聚合错误（progress.error）。这里捕获并向用户明示，避免「部分目录被静默
   * 跳过、曲目缺失但无任何提示」。Windows 该字段恒为 null，不产生任何提示。
   */
  const scanError = ref<string | null>(null)

  /**
   * 常驻订阅扫描 / 后台补解析进度。
   *
   * 此前监听挂在 `scan()` 内部，扫描结束即注销 → 后台补解析阶段
   * （stage = `backfilling`）的进度完全收不到，前端既看不到
   * 「后台解析中 x/y」，也不知道解析结果何时陆续到达。
   */
  function handleScanProgress(progress: ScanProgress): void {
    applyScanProgress(progress)
    if (progress.stage === 'done' && progress.error) {
      scanError.value = progress.error
    }
  }

  if (isTauriRuntime()) {
    void listen<ScanProgress>('library://scan-progress', (e) => {
      handleScanProgress(e.payload)
    }).catch(() => {
      /* 事件订阅失败不阻断扫描本身 */
    })
  } else if (typeof window !== 'undefined') {
    // Web 预览无 Tauri 事件总线：webLibrary 用同名语义的 window 事件广播进度，
    // 这里与 Tauri 分支共用 handleScanProgress，保证两套环境状态机一致。
    window.addEventListener(WEB_LIBRARY_SCAN_PROGRESS_EVENT, (event) => {
      const progress = (event as CustomEvent<ScanProgress>).detail
      if (progress) handleScanProgress(progress)
    })
  }

  /**
   * 两阶段懒加载 - 增量更新：把后台补解析 / 播放时按需解析完成的新曲目
   * 合并进曲库视图（按 id 替换，不触发全量刷新），并同步刷新专辑聚合视图。
   * removedIds 用于替换场景：占位条目被后端删除（CUE 分轨 / SACD 虚拟分轨入库）时，
   * 前端同步移除旧占位，避免幽灵条目。
   *
   * 返回「旧占位 id → 新分轨 id 列表」的重映射（按同文件匹配），供播放器把当前曲目 /
   * 队列里指向旧占位的引用平滑迁移到新分轨，避免后台解析打断正在进行的播放。
   */
  function applyResolvedTracks(
    updated: Track[],
    removedIds: string[] = [],
  ): Record<string, string[]> {
    const removed = new Set(removedIds)
    // 记录被移除占位的 filePath：占位与分轨指向同一物理文件，据此映射到新分轨
    const removedPaths = new Map<string, string>()
    if (removed.size > 0) {
      for (const track of allTracks.value) {
        if (removed.has(track.id)) {
          removedPaths.set(track.id, track.filePath)
          // 同步去重键集合：被移除的非 SACD 曲目其键应释放，避免后续增量合并误判
          if (!track.isSacd) songDedupSeen.delete(songDedupKey(track))
        }
      }
      allTracks.value = allTracks.value.filter((track) => !removed.has(track.id))
      tracks.value = tracks.value.filter((track) => !removed.has(track.id))
    }
    if (updated.length > 0) {
      // 就地更新同 id 曲目的字段，保持对象引用与数组引用稳定。
      // 大库回填（滚动可见 / 在线元数据 / 标签写回）每批只改少量字段，若每次都
      // [...byId.values()] 重建数组，会连带触发 O(n) 聚合索引重算、sortedTracks
      // 重排、RecycleScroller 可见行全量 patch，表现为滚动 / 后台回填期持续闪烁跳帧。
      // 只有真正新增的 id 才追加并替换数组引用（新增数量远小于回填数量）。
      const allById = new Map(allTracks.value.map((track) => [track.id, track]))
      const additions: Track[] = []
      for (const track of updated) {
        const existing = allById.get(track.id)
        if (existing) {
          // 去重键可能因元数据回填而变化：先删旧键，就地合并后再加新键
          if (!existing.isSacd) songDedupSeen.delete(songDedupKey(existing))
          Object.assign(existing, track)
          if (!track.isSacd) songDedupSeen.add(songDedupKey(track))
          continue
        }
        if (!track.isSacd) {
          const key = songDedupKey(track)
          if (songDedupSeen.has(key)) continue // 与另一条不同曲目重复，跳过
          songDedupSeen.add(key)
        }
        additions.push(track)
        allById.set(track.id, track)
      }
      if (additions.length > 0) {
        allTracks.value = [...allTracks.value, ...additions]
        // 新增可能含 SACD 5.1 环绕轨，保持与 refresh() 的过滤口径一致
        tracks.value = allTracks.value.filter((track) => !isSacdMultich(track))
      }
    }
    void refreshAggregates()

    // 构建重映射：占位 id → 同文件的新分轨 id（按碟内曲目顺序）
    const updatedByPath = new Map<string, Track[]>()
    for (const track of updated) {
      const arr = updatedByPath.get(track.filePath)
      if (arr) arr.push(track)
      else updatedByPath.set(track.filePath, [track])
    }
    const remap: Record<string, string[]> = {}
    for (const [id, path] of removedPaths) {
      const repl = updatedByPath.get(path)
      if (repl && repl.length > 0) remap[id] = repl.map((t) => t.id)
    }
    return remap
  }

  /**
   * 实验室「歌词元数据补全」：就地回填单条曲目的艺术家/专辑/标题（仅替换传入字段）。
   *
   * 性能：改用**就地变更对象属性**而非整体 `.map` 重建数组——避免每次回填触发
   * `tracksById`(O(n)) 重算与数组引用变更带来的连锁重渲，消除大库回填期的 O(n²) 抖动；
   * 行内显示因深层响应式仍即时更新，聚合视图按 id 关联不受影响。
   */
  function patchTrackMeta(
    id: string,
    patch: { artists?: string[]; album?: string; title?: string },
  ): void {
    const apply = (list: Track[]): void => {
      for (const track of list) {
        if (track.id !== id) continue
        if (patch.artists) track.artists = patch.artists
        if (patch.album !== undefined) track.album = patch.album
        if (patch.title !== undefined) track.title = patch.title
        break
      }
    }
    apply(allTracks.value)
    apply(tracks.value)
    // 元数据就地变更会改变去重键，重建 seen 集合保持增量去重准确
    syncDedupSeen(allTracks.value)
  }

  /**
   * 回填网络曲目元数据（时长/码率/采样率/封面）。
   * 网络曲目起播前已由后端把真实音频缓存到本地并探测元信息，这里就地更新曲库对象。
   * 关键：绝不覆盖 filePath —— 曲库里必须是 webdav:// / smb:// URI，
   * 否则下一次预加载 / 起播会因找不到网络 URI 而失效。
   */
  function patchNetworkTrackMeta(track: Track): void {
    const apply = (list: Track[]): void => {
      for (const item of list) {
        if (item.id !== track.id) continue
        if (track.duration > 0) item.duration = track.duration
        if (track.bitrate != null) item.bitrate = track.bitrate
        if (track.sampleRate != null) item.sampleRate = track.sampleRate
        if (track.codec) item.codec = track.codec
        if (track.hasCover) item.hasCover = true
        item.metadataPending = false
        break
      }
    }
    apply(allTracks.value)
    apply(tracks.value)
  }

  /** 播放前解析占位轨道（两阶段懒加载 - 阶段二按需解析）；返回解析后的曲目列表 */
  async function resolveTrack(trackId: string): Promise<Track[]> {
    try {
      const resolved = await libraryService.resolveTrack(trackId)
      if (resolved.length > 0) {
        // CUE / SACD 场景占位 id 已被后端替换为分轨 id：原占位不再存在于返回列表
        const replaced = resolved.every((track) => track.id !== trackId)
        applyResolvedTracks(resolved, replaced ? [trackId] : [])
      }
      return resolved
    } catch (cause) {
      error.value = normalizeError(cause).message
      return []
    }
  }

  /**
   * 列表滚动到可见区时按需批量补解析：只挑**还未解析的普通占位**（CUE 分轨已有
   * 标题、ISO/SACD 另按需处理），请求后端补标签 / 时长后增量合并进列表。
   * 这样"全部歌曲"无需后台整库解析——滚到哪补到哪，未滚动到的保持轻量占位。
   */
  async function resolveTracks(ids: string[]): Promise<void> {
    if (ids.length === 0) return
    const seen = new Set<string>()
    const pending = ids.filter((id) => {
      if (seen.has(id)) return false
      seen.add(id)
      const track = getTrack(id)
      return !!track && track.metadataPending && !track.isCue
    })
    if (pending.length === 0) return
    try {
      const resolved = await libraryService.resolveTracks(pending)
      if (resolved.length > 0) applyResolvedTracks(resolved, [])
    } catch (cause) {
      error.value = normalizeError(cause).message
    }
  }

  // 聚合刷新节流 + 合池：后台补解析期间 `tracks-resolved` 事件密集，若每次都同步
  // 拉 5 个全库聚合接口，会把主线程与后端 DB 拖垮（大曲库下表现为界面「未响应」）。
  // 策略：同一时刻最多一个在跑；运行中到来的调用只置脏，跑完补一次；距上次不足
  // AGG_THROTTLE_MS 的调用顺延到时间窗末尾。最终保证一定有一次反映最新数据的刷新。
  let aggInFlight = false
  let aggPending = false
  let aggTimer: ReturnType<typeof setTimeout> | null = null
  let aggLastRun = 0
  const AGG_THROTTLE_MS = 500

  async function runAggregates(): Promise<void> {
    aggLastRun = Date.now()
    try {
      // 单一聚合命令一次返回全部聚合数据，替代 5 次独立 IPC（albums/cueAlbums/sacdAlbums/artists/stats）
      // 大曲库下避免重复执行相似去重 SQL，降低主线程与数据库压力
      const {
        albums: albumList,
        cueAlbums: cueList,
        sacdAlbums: sacdList,
        artists: artistList,
        stats: libraryStats,
      } = await libraryService.aggregates()
      albums.value = albumList
      cueAlbums.value = cueList
      sacdAlbums.value = sacdList
      artists.value = artistList
      stats.value = libraryStats
      // 诊断：聚合列表为空时打点（正常情况下不打，避免大库回填期刷屏）
      if (albumList.length === 0 || artistList.length === 0 || cueList.length === 0) {
        // eslint-disable-next-line no-console
        console.info('[agg] albums=%d cue=%d sacd=%d artists=%d tracks=%d',
          albumList.length, cueList.length, sacdList.length, artistList.length,
          libraryStats.trackCount)
      }
    } catch (cause) {
      const msg = normalizeError(cause).message
      error.value = msg
      // eslint-disable-next-line no-console
      console.error('[agg] FAILED:', msg, cause)
    } finally {
      aggInFlight = false
      if (aggPending) {
        aggPending = false
        void refreshAggregates()
      }
    }
  }

  /** 轻量刷新专辑/艺术家/统计聚合（懒加载增量更新后调用，避免全量重拉曲目） */
  function refreshAggregates(): Promise<void> {
    const now = Date.now()
    // 正在跑：置脏，待其完成后补一次
    if (aggInFlight) {
      aggPending = true
      return Promise.resolve()
    }
    // 距上次不足节流窗：置脏并顺延
    if (now - aggLastRun < AGG_THROTTLE_MS) {
      aggPending = true
      if (aggTimer == null) {
        aggTimer = setTimeout(
          () => {
            aggTimer = null
            void refreshAggregates()
          },
          AGG_THROTTLE_MS - (now - aggLastRun),
        )
      }
      return Promise.resolve()
    }
    aggInFlight = true
    return runAggregates()
  }

  function setKeyword(value: string): void {
    keyword.value = value
  }

  /** 切换收藏（乐观更新；失败回滚并落入 error 态） */
  async function toggleFavorite(trackId: string): Promise<boolean> {
    const next = !isFavorite(trackId)
    const previous = favoriteIds.value
    favoriteIds.value = next
      ? [...previous, trackId]
      : previous.filter((id) => id !== trackId)
    try {
      await libraryService.setFavorite(trackId, next)
    } catch (cause) {
      favoriteIds.value = previous
      error.value = normalizeError(cause).message
    }
    return next
  }

  /** 批量设置收藏状态（多选场景一次 IPC + 一次数组重建） */
  async function setFavorites(trackIds: string[], favorite: boolean): Promise<void> {
    if (trackIds.length === 0) return
    const previous = favoriteIds.value
    const nextSet = new Set(previous)
    for (const id of trackIds) {
      if (favorite) nextSet.add(id)
      else nextSet.delete(id)
    }
    favoriteIds.value = [...nextSet]
    try {
      await libraryService.setFavorites(trackIds, favorite)
    } catch (cause) {
      favoriteIds.value = previous
      error.value = normalizeError(cause).message
    }
  }

  /** 设置用户星级评分（0~5；null 清除）。乐观更新曲库中的曲目对象 */
  async function setRating(trackId: string, rating: number | null): Promise<void> {
    const previous = tracks.value
    const value = rating === null ? null : Math.max(0, Math.min(5, Math.round(rating)))
    tracks.value = previous.map((track) =>
      track.id === trackId ? { ...track, rating: value } : track,
    )
    try {
      await libraryService.setRating(trackId, value)
    } catch (cause) {
      tracks.value = previous
      error.value = normalizeError(cause).message
    }
  }

  /** 最后一次标签编辑的逐轨写回结果（供 UI 展示「已写文件 / 仅存曲库」） */
  const lastTagOutcomes = ref<TagWriteOutcome[]>([])

  /** 编辑标签（优先写回文件，失败降级曲库），成功后合并后端返回的曲目 */
  async function updateTags(
    trackIds: string[],
    patch: TagPatch,
    fields: TagField[],
  ): Promise<Track[]> {
    const result = await libraryService.updateTags(trackIds, patch, fields)
    lastTagOutcomes.value = result.outcomes
    applyResolvedTracks(result.tracks, [])
    void refreshAggregates()
    return result.tracks
  }

  /** 恢复为文件标签（删除用户覆盖并重读文件头） */
  async function resetTags(trackIds: string[], fields: TagField[]): Promise<Track[]> {
    const updated = await libraryService.resetTags(trackIds, fields)
    applyResolvedTracks(updated, [])
    void refreshAggregates()
    return updated
  }

  /** 批量重命名预览（不落盘） */
  function previewRename(trackIds: string[], template: string): Promise<RenamePreviewItem[]> {
    return libraryService.previewRename(trackIds, template)
  }

  /** 执行批量重命名，成功后合并后端返回的新路径曲目 */
  async function applyRename(
    items: Array<{ trackId: string; newPath: string }>,
    renameLyrics: boolean,
  ): Promise<RenameResult> {
    const result = await libraryService.applyRename(items, renameLyrics)
    if (result.renamed > 0) {
      await refresh()
    }
    return result
  }

  function exportSacdTracks(
    trackIds: string[],
    outputDir: string,
  ): Promise<SacdExportResult> {
    return libraryService.exportSacdTracks(trackIds, outputDir)
  }

  /** 记录一次播放（由 App 监听当前曲目变化时调用） */
  async function recordPlayed(trackId: string): Promise<void> {
    const playedAt = Math.floor(Date.now() / 1000)
    recentEntries.value = [
      { trackId, playedAt },
      ...recentEntries.value.filter((entry) => entry.trackId !== trackId),
    ].slice(0, 200)
    try {
      await libraryService.recordPlayed(trackId)
    } catch (cause) {
      error.value = normalizeError(cause).message
    }
  }

  /**
   * 从曲库移除（仅索引，不删除磁盘文件）。
   * 同步清理收藏与最近播放；歌单中的失效引用在渲染侧跳过（M2 由后端事务清理）。
   */
  async function removeTracks(ids: string[]): Promise<void> {
    const idSet = new Set(ids)
    try {
      await libraryService.removeTracks(ids)
      tracks.value = tracks.value.filter((track) => !idSet.has(track.id))
      // 一次遍历建「专辑 → 剩余曲目数」计数 Map，替代每个专辑全表 filter（O(专辑×曲目)）。
      const countByAlbum = new Map<string, number>()
      for (const track of tracks.value) {
        const key = track.albumId ?? ''
        countByAlbum.set(key, (countByAlbum.get(key) ?? 0) + 1)
      }
      albums.value = albums.value
        .map((album) => ({
          ...album,
          trackCount: countByAlbum.get(album.id) ?? 0,
        }))
        .filter((album) => album.trackCount > 0)
      favoriteIds.value = favoriteIds.value.filter((id) => !idSet.has(id))
      recentEntries.value = recentEntries.value.filter((entry) => !idSet.has(entry.trackId))
    } catch (cause) {
      error.value = normalizeError(cause).message
    }
  }

  /** 清空内存中的曲库视图（不删除任何磁盘文件，重新扫描可恢复） */
  function clear(): void {
    tracks.value = []
    allTracks.value = []
    albums.value = []
    cueAlbums.value = []
    sacdAlbums.value = []
    artists.value = []
    stats.value = null
    favoriteIds.value = []
    recentEntries.value = []
    scanProgress.value = createIdleScanProgress()
    keyword.value = ''
    error.value = null
  }

  return {
    tracks,
    albums,
    cueAlbums,
    sacdAlbums,
    artists,
    stats,
    favoriteIds,
    recentEntries,
    scanProgress,
    keyword,
    loading,
    error,
    loudnessCoverage,
    loudnessAnalyzing,
    refreshLoudnessCoverage,
    analyzeMissingLoudness,
    reanalyzeAllLoudness,
    isEmpty,
    isScanning,
    isBackfilling,
    backfillLabel,
    tracksById,
    favoriteTracks,
    recentTracks,
    getTrack,
    isFavorite,
    albumById,
    artistByName,
    tracksOfAlbum,
    tracksOfArtist,
    filterTracks,
    upsertExternalTrack,
    refresh,
    refreshTracksOnly,
    scan,
    scanDaily,
    scanIndexed,
    importDropped,
    cancelScan,
    applyScanProgress,
    applyResolvedTracks,
    resolveTrack,
    resolveTracks,
    patchTrackMeta,
    patchNetworkTrackMeta,
    refreshAggregates,
    setKeyword,
    toggleFavorite,
    setFavorites,
    setRating,
    updateTags,
    lastTagOutcomes,
    resetTags,
    previewRename,
    applyRename,
    exportSacdTracks,
    recordPlayed,
    removeTracks,
    clear,
  }
})
