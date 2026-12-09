/**
 * Android 媒体会话 / CarLife 媒体浏览桥。
 *
 * 前端通过 `window.AndroidMediaBridge`（由 MainActivity 经 addJavascriptInterface 注入）
 * 把当前曲目、播放状态、封面和歌词推给原生 MediaSession；同时向原生提供曲库浏览数据，
 * 让 CarLife / MQB 车机能把 TPlayer 当作媒体源：显示曲目列表并点选播放。
 *
 * 非 Android 平台或桥尚未注入时静默跳过，不影响其它平台。
 */
import { isAndroid } from '../utils/platform'
import { useAppVisibility } from '../composables/useAppVisibility'
import { libraryService } from './library'
import type { Track } from '../types'
import { useLibraryStore } from '../stores/library'
import { usePlayerStore } from '../stores/player'
import { usePlaylistStore } from '../stores/playlist'

interface MediaBridge {
  updateMetadata: (
    title: string,
    artist: string,
    mediaId: string,
    album: string,
    durationMs: number,
  ) => void
  updatePlayback: (playing: boolean) => void
  updateLyric?: (line: string) => void
  updateProgress?: (positionMs: number, durationMs: number) => void
  updateRate?: (rate: number) => void
  updateArtwork?: (dataUrl: string | null) => void
  stopForegroundPlayback?: () => void
  setKeepScreenOn?: (enabled: boolean) => void
  getBackgroundStatus?: () => string
  openNotificationSettings?: () => void
  openBatterySettings?: () => void
  queryAudioFiles?: () => string
}

/** 后台播放状态：通知是否被关闭、是否已加入电池优化白名单 */
export interface AndroidBackgroundStatus {
  notificationsEnabled: boolean
  ignoringBatteryOptimizations: boolean
}

export function getAndroidBackgroundStatus(): AndroidBackgroundStatus | null {
  if (!isAndroid()) return null
  const raw = bridge()?.getBackgroundStatus?.()
  if (!raw) return null
  try {
    const parsed = JSON.parse(raw) as Partial<AndroidBackgroundStatus>
    return {
      notificationsEnabled: parsed.notificationsEnabled !== false,
      ignoringBatteryOptimizations: parsed.ignoringBatteryOptimizations !== false,
    }
  } catch {
    return null
  }
}

export function openAndroidNotificationSettings(): void {
  if (!isAndroid()) return
  bridge()?.openNotificationSettings?.()
}

export function openAndroidBatterySettings(): void {
  if (!isAndroid()) return
  bridge()?.openBatterySettings?.()
}

/**
 * 系统媒体索引中的音频路径（快速扫描的数据源）。
 * 原生未提供 / 权限不足时返回空数组，调用方回退到完整扫描。
 */
export function getAndroidIndexedAudioPaths(): string[] {
  if (!isAndroid()) return []
  const raw = bridge()?.queryAudioFiles?.()
  if (!raw) return []
  try {
    const parsed = JSON.parse(raw) as unknown
    return Array.isArray(parsed) ? parsed.filter((item): item is string => typeof item === 'string') : []
  } catch {
    return []
  }
}

const bridge = (): MediaBridge | undefined =>
  (window as unknown as { AndroidMediaBridge?: MediaBridge }).AndroidMediaBridge

/** 进度基准推送节流：系统按 playbackSpeed 自行外推，无需高频 IPC */
const PROGRESS_SYNC_INTERVAL_MS = 1000
/** 后台 WebView 不可见时进一步降频；锁屏/车机进度条由系统外推，悬浮歌词另有独立校正 */
const BACKGROUND_PROGRESS_SYNC_INTERVAL_MS = 4000
let lastProgressSyncAt = 0
/** 封面首取可能早于懒解析/缓存落盘；一次 null 不应锁死到下一次切歌。 */
const ARTWORK_RETRY_DELAY_MS = 1500
const ARTWORK_MAX_RETRIES = 3
let artworkTrackId: string | null = null
let artworkReadyTrackId: string | null = null
let artworkRetryCount = 0
let artworkRetryTimer: ReturnType<typeof setTimeout> | null = null
/** 上次推送给原生的播放状态；仅在真的变化时调用 updatePlayback，避免重复申请音频焦点 */
let lastPlaying: boolean | null = null
/** 上一行锁屏歌词（含曲目 id），避免 4Hz 进度事件反复跨语言桥推送同一行 */
let lastLyricKey = ''

/** 与 Kotlin MediaBrowserController 保持一致的浏览树节点 ID */

/**
 * 常亮请求持有者（车机驾驶态等）。持有期间强制常亮，不受用户设置项开关影响；
 * 全部释放后回落到用户设置值。用 Set 而非布尔量，避免多处持有互相覆盖。
 */
const keepScreenOnHolders = new Set<string>()
/** 用户设置项里的常亮开关原值，持有者全部释放后据此回填 */
let userKeepScreenOn = false

/** 推送常亮状态到原生（仅 Android；其它平台静默跳过） */
function applyKeepScreenOn(): void {
  if (!isAndroid()) return
  bridge()?.setKeepScreenOn?.(keepScreenOnHolders.size > 0 || userKeepScreenOn)
}

/** 播放页常亮（设置项驱动，仅 Android；其它平台静默跳过） */
export function setAndroidKeepScreenOn(enabled: boolean): void {
  userKeepScreenOn = enabled
  applyKeepScreenOn()
}

/** 申请强制常亮（如车机驾驶态）。必须成对调用 release，否则屏幕无法休眠。 */
export function acquireAndroidKeepScreenOn(owner: string): void {
  keepScreenOnHolders.add(owner)
  applyKeepScreenOn()
}

/** 释放强制常亮，恢复到用户设置值（或其它仍在持有的阶段） */
export function releaseAndroidKeepScreenOn(owner: string): void {
  keepScreenOnHolders.delete(owner)
  applyKeepScreenOn()
}

type AndroidMediaEventName =
  | 'android-media-collection'
  | 'android-media-play-id'
  | 'android-media-search'

type AndroidMediaHandlers = Partial<Record<AndroidMediaEventName, (event: Event) => void>>

const ANDROID_MEDIA_EVENT_NAMES: AndroidMediaEventName[] = [
  'android-media-collection',
  'android-media-play-id',
  'android-media-search',
]
const pendingAndroidMediaEvents: { name: AndroidMediaEventName; detail: unknown }[] = []
const androidMediaEventCaptures = new Map<AndroidMediaEventName, (event: Event) => void>()
let bufferingAndroidMediaEvents = false

/**
 * 原生 MediaSession 可能在 Vue 挂载前派发语音/浏览指令；入口层尽早挂临时监听，
 * 等 App.vue onMounted 再统一回放，避免车机冷启动首条指令被静默丢弃。
 */
export function bufferAndroidMediaEvents(): void {
  if (!isAndroid() || typeof window === 'undefined' || bufferingAndroidMediaEvents) return
  bufferingAndroidMediaEvents = true
  for (const name of ANDROID_MEDIA_EVENT_NAMES) {
    const listener = (event: Event): void => {
      pendingAndroidMediaEvents.push({ name, detail: (event as CustomEvent).detail })
    }
    androidMediaEventCaptures.set(name, listener)
    window.addEventListener(name, listener)
  }
}

/** 回放启动早期指令并撤掉临时监听；之后的事件交给 App.vue 的常驻监听处理。 */
export function drainAndroidMediaEvents(handlers: AndroidMediaHandlers): void {
  if (!bufferingAndroidMediaEvents || typeof window === 'undefined') return
  bufferingAndroidMediaEvents = false
  for (const name of ANDROID_MEDIA_EVENT_NAMES) {
    const listener = androidMediaEventCaptures.get(name)
    if (listener) window.removeEventListener(name, listener)
    androidMediaEventCaptures.delete(name)
  }
  for (const item of pendingAndroidMediaEvents.splice(0)) {
    handlers[item.name]?.(new CustomEvent(item.name, { detail: item.detail }))
  }
}

export const ANDROID_MEDIA_ID_PREFIX = 'tplayer://track/'
export const ANDROID_COLLECTION_ALL = 'com.tplayer.all'
export const ANDROID_COLLECTION_RECENT = 'com.tplayer.recent'
export const ANDROID_COLLECTION_FAVORITES = 'com.tplayer.favorites'
export const ANDROID_COLLECTION_ARTISTS = 'com.tplayer.artists'
export const ANDROID_COLLECTION_ALBUMS = 'com.tplayer.albums'
export const ANDROID_COLLECTION_PLAYLISTS = 'com.tplayer.playlists'
export const ANDROID_COLLECTION_GENRES = 'com.tplayer.genres'

/** 二级浏览节点前缀：分类 → 具体歌手 / 专辑 / 歌单 / 流派 → 曲目 */
export const ANDROID_ARTIST_PREFIX = 'com.tplayer.artist/'
export const ANDROID_ALBUM_PREFIX = 'com.tplayer.album/'
export const ANDROID_PLAYLIST_PREFIX = 'com.tplayer.playlist/'
export const ANDROID_GENRE_PREFIX = 'com.tplayer.genre/'

export interface AndroidBrowseItem {
  mediaId: string
  trackId?: string
  title: string
  artist?: string
  album?: string
  durationMs?: number
  trackNumber?: number
  /** true 表示这是可展开的分类节点（歌手/专辑/歌单/流派），不是可播放曲目 */
  browsable?: boolean
}

export function makeAndroidTrackMediaId(collection: string, trackId: string): string {
  return `${ANDROID_MEDIA_ID_PREFIX}${encodeURIComponent(collection)}/${encodeURIComponent(trackId)}`
}

export function parseAndroidTrackMediaId(
  mediaId: string | null | undefined,
): { collection: string; trackId: string } | null {
  if (!mediaId?.startsWith(ANDROID_MEDIA_ID_PREFIX)) return null
  const rest = mediaId.slice(ANDROID_MEDIA_ID_PREFIX.length)
  const slash = rest.indexOf('/')
  if (slash <= 0) return null
  try {
    return {
      collection: decodeURIComponent(rest.slice(0, slash)),
      trackId: decodeURIComponent(rest.slice(slash + 1)),
    }
  } catch {
    return null
  }
}

/** 车机浏览树分类 → 前端路由与曲目集合（App.vue 与原生浏览数据共用） */
export function androidCollectionTracks(collection: string): { path: string; tracks: Track[] } {
  const library = useLibraryStore()
  switch (collection) {
    // MediaSessionController 下发根分类时使用短名（"all"/"recent"/"favorites"），
    // 浏览树 item mediaId 则带完整 ID；两者都必须能直接起播。
    case 'recent':
    case ANDROID_COLLECTION_RECENT:
      return { path: '/recent', tracks: library.recentTracks }
    case 'favorites':
    case ANDROID_COLLECTION_FAVORITES:
      return { path: '/favorites', tracks: library.favoriteTracks }
    case 'all':
    case ANDROID_COLLECTION_ALL:
      return { path: '/songs', tracks: library.tracks }
    default:
      return resolveSubCollection(collection, library.tracks)
  }
}

/** 二级分类（歌手 / 专辑 / 歌单 / 流派）→ 曲目列表 */
function resolveSubCollection(collection: string, tracks: Track[]): { path: string; tracks: Track[] } {
  if (collection.startsWith(ANDROID_ARTIST_PREFIX)) {
    const name = safeDecode(collection.slice(ANDROID_ARTIST_PREFIX.length))
    return {
      path: `/artists/${encodeURIComponent(name)}`,
      tracks: name ? tracks.filter((track) => (track.artists ?? []).includes(name)) : [],
    }
  }
  if (collection.startsWith(ANDROID_ALBUM_PREFIX)) {
    const id = safeDecode(collection.slice(ANDROID_ALBUM_PREFIX.length))
    return {
      path: `/albums/${encodeURIComponent(id)}`,
      tracks: id ? tracks.filter((track) => track.albumId === id) : [],
    }
  }
  if (collection.startsWith(ANDROID_GENRE_PREFIX)) {
    const genre = safeDecode(collection.slice(ANDROID_GENRE_PREFIX.length))
    return {
      path: '',
      tracks: genre
        ? tracks.filter((track) => (track.genre ?? '').toLowerCase() === genre.toLowerCase())
        : [],
    }
  }
  if (collection.startsWith(ANDROID_PLAYLIST_PREFIX)) {
    const id = safeDecode(collection.slice(ANDROID_PLAYLIST_PREFIX.length))
    const playlist = usePlaylistStore().playlists.find((item) => item.id === id)
    if (!playlist) return { path: `/playlists/${encodeURIComponent(id)}`, tracks: [] }
    const byId = new Map(tracks.map((track) => [track.id, track]))
    return {
      path: `/playlists/${encodeURIComponent(id)}`,
      tracks: playlist.trackIds
        .map((trackId) => byId.get(trackId))
        .filter((track): track is Track => Boolean(track)),
    }
  }
  return { path: '', tracks: [] }
}

function safeDecode(value: string): string {
  try {
    return decodeURIComponent(value)
  } catch {
    return value
  }
}

function clearArtworkRetry(): void {
  if (artworkRetryTimer !== null) {
    clearTimeout(artworkRetryTimer)
    artworkRetryTimer = null
  }
}

async function syncArtwork(trackId: string): Promise<void> {
  const native = bridge()
  if (!native?.updateArtwork) return
  if (artworkReadyTrackId === trackId) return
  if (artworkTrackId === trackId && artworkRetryTimer !== null) return
  if (artworkTrackId === trackId && artworkRetryCount >= ARTWORK_MAX_RETRIES) return

  if (artworkTrackId !== trackId) {
    clearArtworkRetry()
    artworkRetryCount = 0
    artworkReadyTrackId = null
  }
  artworkTrackId = trackId
  artworkRetryCount += 1

  try {
    const info = await libraryService.trackInfo(trackId)
    if (usePlayerStore().snapshot.trackId !== trackId) return
    const cover = info?.cover ?? null
    native.updateArtwork?.(cover)
    if (cover) {
      artworkReadyTrackId = trackId
      return
    }
  } catch {
    // 封面是附加能力：失败不影响播放与车机控制，但需有限重试避免锁死 null。
    if (usePlayerStore().snapshot.trackId !== trackId) return
  }

  if (artworkRetryCount >= ARTWORK_MAX_RETRIES) {
    // 最终仍拿不到封面时清空，避免车机通知沿用上一首的图。
    native.updateArtwork?.(null)
    return
  }
  artworkRetryTimer = setTimeout(() => {
    artworkRetryTimer = null
    void syncArtwork(trackId)
  }, ARTWORK_RETRY_DELAY_MS)
}

export function syncAndroidMedia(): void {
  const native = bridge()
  if (!native) return
  const player = usePlayerStore()
  const playing = player.snapshot.status === 'playing'
  if (playing !== lastPlaying) {
    lastPlaying = playing
    native.updatePlayback(playing)
  }
  const id = player.snapshot.trackId
  if (!id) {
    // 无曲目时结束前台服务，避免后台常驻耗电
    native.stopForegroundPlayback?.()
    clearArtworkRetry()
    artworkTrackId = null
    artworkReadyTrackId = null
    artworkRetryCount = 0
    lastPlaying = null
    return
  }
  const track = useLibraryStore().getTrack(id)
  if (!track) return
  // 后端快照是时长真相源；库里 duration 可能因懒解析为 0，直接下发会让锁屏总时长变 0。
  const durationMs = Math.max(
    0,
    Math.round(player.snapshot.durationMs || (track.duration ?? 0) * 1000),
  )
  native.updateMetadata(
    track.title ?? '',
    (track.artists ?? []).join(' / '),
    track.id,
    track.album ?? '',
    durationMs,
  )
  native.updateProgress?.(player.snapshot.positionMs, durationMs)
  native.updateRate?.(player.snapshot.rate || 1)
  lastProgressSyncAt = Date.now()
  void syncArtwork(track.id)
}

/**
 * 播放位置低频同步（由调用方在进度事件里调用）。
 *
 * 原生侧只记录一次基准，锁屏进度条由系统按播放速度外推；这里限流到 1s
 * 一次，避免 20Hz 的 Tauri/WebView 跨语言调用带来的 CPU 与耗电开销。
 * 仅在曲目切换 / seek 时强制刷新，保证基准不漂移。
 */
export function syncAndroidProgress(force = false): void {
  const native = bridge()
  if (!native?.updateProgress) return
  const now = Date.now()
  const background = useAppVisibility().isHidden()
  const interval = background ? BACKGROUND_PROGRESS_SYNC_INTERVAL_MS : PROGRESS_SYNC_INTERVAL_MS
  if (!force && now - lastProgressSyncAt < interval) return
  lastProgressSyncAt = now
  const player = usePlayerStore()
  const id = player.snapshot.trackId
  if (!id) return
  const track = useLibraryStore().getTrack(id)
  const durationMs = Math.max(
    0,
    Math.round(player.snapshot.durationMs || (track?.duration ?? 0) * 1000),
  )
  native.updateProgress(player.snapshot.positionMs, durationMs)
}

/** 倍速变化：立即让系统按新速度外推进度，并重置基准避免累计漂移。 */
export function syncAndroidRate(): void {
  const native = bridge()
  if (!native?.updateRate) return
  native.updateRate(usePlayerStore().snapshot.rate || 1)
  syncAndroidProgress(true)
}

/** 把当前歌词行推送到 Android 原生 MediaSession（锁屏 / 通知显示）。 */
export function syncAndroidLyric(line: string): void {
  const native = bridge()
  if (!native?.updateLyric) return
  const trackId = usePlayerStore().snapshot.trackId
  const key = `${trackId}\u0000${line}`
  if (key === lastLyricKey) return
  lastLyricKey = key
  native.updateLyric(line)
}

/**
 * 原生 MediaBrowserController 通过 evaluateJavascript 调用此函数取浏览树内容。
 * 曲库唯一数据源仍是 libraryStore；这里只做序列化，避免在 Kotlin 再维护一份状态。
 */
/** 车机每页曲目数：4000 首大库一次 JSON 化跨 WebView 会拖慢车机 UI，改为分页拉取 */
export const ANDROID_BROWSE_PAGE_SIZE = 300

/** parentId 可带 `|offset=N` 分页后缀；返回 { collection, offset } */
export function parseBrowseParentId(parentId: string): { collection: string; offset: number } {
  const pipe = parentId.indexOf('|')
  if (pipe < 0) return { collection: parentId, offset: 0 }
  const offset = Number(parentId.slice(pipe + 1).replace(/^offset=/, ''))
  return {
    collection: parentId.slice(0, pipe),
    offset: Number.isFinite(offset) && offset > 0 ? Math.floor(offset) : 0,
  }
}

export function installAndroidMediaBrowse(): void {
  if (!isAndroid() || typeof window === 'undefined') return
  const globalWindow = window as unknown as {
    __tplayerMediaBrowse?: (parentId: string) => Promise<string>
  }
  globalWindow.__tplayerMediaBrowse = async (parentId: string): Promise<string> => {
    const library = useLibraryStore()
    if (library.tracks.length === 0 && !library.loading && !library.isScanning) {
      try {
        await library.refresh()
      } catch {
        // 曲库尚未准备好时返回空列表，车机下次重新进入会再次查询
      }
    }

    if (parentId.startsWith('item:')) {
      const parsed = parseAndroidTrackMediaId(parentId.slice('item:'.length))
      const track = parsed ? library.getTrack(parsed.trackId) : undefined
      return JSON.stringify(track ? [toBrowseItem(parsed!.collection, track)] : [])
    }

    // 车机搜索走 MediaSession 的 onPlayFromSearch（语音），
    // 浏览树不再提供独立搜索节点，避免与系统搜索入口重复。
    const { collection, offset } = parseBrowseParentId(parentId)

    if (isCategoryNode(collection)) {
      const nodes = await buildCategoryNodes(collection)
      return JSON.stringify(nodes.slice(offset, offset + ANDROID_BROWSE_PAGE_SIZE))
    }

    const { tracks } = androidCollectionTracks(collection)
    const page = tracks.slice(offset, offset + ANDROID_BROWSE_PAGE_SIZE)
    return JSON.stringify(page.map((track) => toBrowseItem(collection, track)))
  }
}

function isCategoryNode(collection: string): boolean {
  return (
    collection === ANDROID_COLLECTION_ARTISTS ||
    collection === ANDROID_COLLECTION_ALBUMS ||
    collection === ANDROID_COLLECTION_PLAYLISTS ||
    collection === ANDROID_COLLECTION_GENRES
  )
}

/** 分类节点列表：每项都是可展开的二级节点，而非可直接播放的曲目 */
async function buildCategoryNodes(collection: string): Promise<AndroidBrowseItem[]> {
  const library = useLibraryStore()
  switch (collection) {
    case ANDROID_COLLECTION_ARTISTS: {
      const counts = new Map<string, number>()
      for (const track of library.tracks) {
        for (const artist of track.artists ?? []) {
          if (!artist) continue
          counts.set(artist, (counts.get(artist) ?? 0) + 1)
        }
      }
      return [...counts.entries()]
        .sort((a, b) => a[0].localeCompare(b[0], 'zh-Hans-CN'))
        .map(([name]) => ({
          mediaId: ANDROID_ARTIST_PREFIX + encodeURIComponent(name),
          title: name,
          browsable: true,
        }))
    }
    case ANDROID_COLLECTION_ALBUMS:
      return library.albums.map((album) => ({
        mediaId: ANDROID_ALBUM_PREFIX + encodeURIComponent(album.id),
        title: album.name,
        artist: (album.artists ?? []).join(' / '),
        browsable: true,
      }))
    case ANDROID_COLLECTION_PLAYLISTS: {
      const playlistStore = usePlaylistStore()
      if (playlistStore.playlists.length === 0 && !playlistStore.loading) {
        try {
          await playlistStore.refresh()
        } catch {
          // 歌单读取失败时返回空列表，不影响其它分类
        }
      }
      return playlistStore.playlists.map((playlist) => ({
        mediaId: ANDROID_PLAYLIST_PREFIX + encodeURIComponent(playlist.id),
        title: playlist.name,
        browsable: true,
      }))
    }
    case ANDROID_COLLECTION_GENRES: {
      const genres = new Map<string, string>()
      for (const track of library.tracks) {
        const genre = track.genre?.trim()
        if (genre && !genres.has(genre.toLowerCase())) genres.set(genre.toLowerCase(), genre)
      }
      return [...genres.values()]
        .sort((a, b) => a.localeCompare(b, 'zh-Hans-CN'))
        .map((genre) => ({
          mediaId: ANDROID_GENRE_PREFIX + encodeURIComponent(genre),
          title: genre,
          browsable: true,
        }))
    }
    default:
      return []
  }
}

function toBrowseItem(collection: string, track: Track): AndroidBrowseItem {
  return {
    mediaId: makeAndroidTrackMediaId(collection, track.id),
    trackId: track.id,
    title: track.title ?? '',
    artist: (track.artists ?? []).join(' / '),
    album: track.album ?? '',
    durationMs: Math.max(0, Math.round((track.duration ?? 0) * 1000)),
    trackNumber: track.trackNumber ?? 0,
  }
}
