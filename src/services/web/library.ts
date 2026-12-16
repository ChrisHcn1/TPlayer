/**
 * Web 预览版曲库服务 —— services/library 在非 Tauri 环境下的实现
 *
 * 数据来源：services/web/dataset 的确定性 mock 曲目；
 * 收藏 / 最近播放 / 歌单 / 已移除曲目等状态持久化到 localStorage。
 *
 * 与 Tauri 实现同构：方法签名、返回类型、错误语义一致，
 * M2 接通 Rust 命令后仅替换实现，store / 视图层零改动。
 */
import {
  WEB_FAVORITES_STORAGE_KEY,
  WEB_LIBRARY_SCAN_PROGRESS_EVENT,
  WEB_PLAYLISTS_STORAGE_KEY,
  WEB_RECENT_STORAGE_KEY,
  WEB_REMOVED_STORAGE_KEY,
} from '../../constants'
import type {
  Album,
  Artist,
  LibraryStats,
  Playlist,
  RecentEntry,
  RenamePreviewItem,
  RenameResult,
  SacdExportResult,
  ScanProgress,
  TagField,
  TagPatch,
  TagWriteOutcome,
  Track,
  TrackInfo,
} from '../../types'
import { syntheticCover } from '../../utils/placeholderCover'
import {
  aggregateAlbums,
  aggregateArtists,
  buildStats,
  CUE_ALBUM_IDS,
  getAllTracks,
  SACD_ALBUM_IDS,
} from './dataset'

const RECENT_LIMIT = 200
/** Web 预览的评分持久化键（localStorage，与 Tauri 侧 DB 同语义） */
const WEB_RATINGS_STORAGE_KEY = 'tplayer.web.ratings'
/** Web 预览的标签覆盖持久化键（localStorage，与 Tauri 侧 track_overrides 同语义） */
const WEB_TAG_OVERRIDES_STORAGE_KEY = 'tplayer.web.tagOverrides'

/** 把 Web 侧的标签覆盖应用到曲目副本（不修改 mock 原始数据） */
function applyTagPatch(track: Track, patch?: TagPatch): Track {
  if (!patch) return track
  return {
    ...track,
    title: patch.title === undefined ? track.title : patch.title ?? '',
    artists: patch.artists === undefined ? track.artists : patch.artists ?? [],
    album: patch.album === undefined ? track.album : patch.album ?? '',
    genre: patch.genre === undefined ? track.genre : patch.genre,
    composer: patch.composer === undefined ? track.composer : patch.composer,
    discNumber:
      patch.discNumber === undefined ? track.discNumber : patch.discNumber,
    trackNumber:
      patch.trackNumber === undefined ? track.trackNumber : patch.trackNumber,
    year: patch.year === undefined ? track.year : patch.year,
  }
}

/** Web 预览的模板渲染（与 Rust render_template 保持一致的变量集） */
function webRenderTemplate(template: string, track: Track): string {
  const artist = track.artists.length ? track.artists.join(' & ') : 'Unknown Artist'
  const title = track.title.trim() || 'Unknown Title'
  const album = track.album.trim() || 'Unknown Album'
  const stem = template
    .replace(/%artist%/g, artist)
    .replace(/%title%/g, title)
    .replace(/%album%/g, album)
    .replace(/%trackNumber%/g, track.trackNumber?.toString() ?? '')
    .replace(/%discNumber%/g, track.discNumber?.toString() ?? '')
    .replace(/%year%/g, track.year?.toString() ?? '')
    .replace(/%genre%/g, track.genre ?? '')
    .replace(/[\\/:*?"<>|]/g, '_')
    .trim()
  const ext = track.filePath.match(/\.[^.\\/]+$/)?.[0] ?? ''
  return track.filePath.replace(/[^\\/]+$/, `${stem || 'renamed'}${ext}`)
}

function readJSON<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key)
    return raw === null ? fallback : (JSON.parse(raw) as T)
  } catch {
    return fallback
  }
}

function writeJSON(key: string, value: unknown): void {
  try {
    localStorage.setItem(key, JSON.stringify(value))
  } catch {
    /* 配额或存储不可用：本次会话仍生效，仅放弃持久化 */
  }
}

function readStringSet(key: string): Set<string> {
  const raw = readJSON<unknown>(key, [])
  if (!Array.isArray(raw)) return new Set()
  return new Set(raw.filter((item): item is string => typeof item === 'string'))
}

function defaultPlaylists(): Playlist[] {
  const now = Math.floor(Date.now() / 1000)
  return [
    {
      id: 'p-seeded-1',
      name: '深夜独处',
      description: '演示歌单：适合夜晚的低缓曲目',
      trackIds: ['t1', 't11', 't26', 't33', 't44'],
      createdAt: now - 86_400 * 12,
      updatedAt: now - 86_400,
      isSystem: false,
    },
  ]
}

function readPlaylists(): Playlist[] {
  const raw = readJSON<unknown>(WEB_PLAYLISTS_STORAGE_KEY, null)
  if (!Array.isArray(raw)) return defaultPlaylists()
  return raw.filter(isPlaylist)
}

function isPlaylist(value: unknown): value is Playlist {
  if (typeof value !== 'object' || value === null) return false
  const candidate = value as Partial<Playlist>
  return (
    typeof candidate.id === 'string' &&
    typeof candidate.name === 'string' &&
    Array.isArray(candidate.trackIds)
  )
}

/** 当前可见曲目 = 全量数据集 − 用户已从曲库移除的 id */
function visibleTracks(): Track[] {
  const removed = readStringSet(WEB_REMOVED_STORAGE_KEY)
  return getAllTracks().filter((track) => !removed.has(track.id))
}

function delay(): Promise<void> {
  return Promise.resolve()
}

/** Web 预览用窗口事件模拟 Tauri 的扫描进度广播，供 store 统一消费。 */
function emitScanProgress(progress: ScanProgress): void {
  if (typeof window === 'undefined') return
  window.dispatchEvent(new CustomEvent(WEB_LIBRARY_SCAN_PROGRESS_EVENT, { detail: progress }))
}

function makePlaylistId(): string {
  if (typeof crypto !== 'undefined' && 'randomUUID' in crypto) return crypto.randomUUID()
  return `p-${Date.now()}-${Math.floor(Math.random() * 1e6)}`
}

export const webLibrary = {
  async scan(): Promise<boolean> {
    // Web 预览无真实扫描：重新扫描视为"恢复全部 mock 曲目"（清空移除记录）。
    // 进度事件让 Web 与 Tauri 共用同一套 store 更新链路，设置页与曲库视图都能实时感知。
    const total = getAllTracks().length
    emitScanProgress({
      stage: 'discovering',
      processed: 0,
      total,
      currentPath: null,
      error: null,
    })
    await delay()
    writeJSON(WEB_REMOVED_STORAGE_KEY, [])
    const count = visibleTracks().length
    emitScanProgress({
      stage: 'writing',
      processed: count,
      total: count,
      currentPath: null,
      error: null,
    })
    await delay()
    emitScanProgress({
      stage: 'done',
      processed: count,
      total: count,
      currentPath: null,
      error: null,
    })
    return true
  },

  /** Web 预览没有系统媒体索引，快速扫描等价于空操作 */
  async scanFiles(): Promise<boolean> {
    await delay()
    return false
  },

  async cancelScan(): Promise<void> {},

  async tracks(): Promise<Track[]> {
    return visibleTracks()
  },

  /**
   * Web 预览无真实内嵌封面：按专辑/标题生成确定性的渐变 SVG 封面，
   * 纯本地 data URL（离线可用），仅用于界面联调，与 Tauri 实现同构返回。
   */
  async cover(trackId: string): Promise<string | null> {
    const track = visibleTracks().find((item) => item.id === trackId)
    if (!track) return null
    return syntheticCover(track.album || track.title, track.title)
  },

  async coverFull(trackId: string): Promise<string | null> {
    return this.cover(trackId)
  },

  /** Web 预览的专辑聚合封面：同专辑种子与单曲封面一致，视觉上即为共用封面 */
  async albumCover(albumId: string): Promise<string | null> {
    const album = aggregateAlbums(visibleTracks()).find((item) => item.id === albumId)
    if (!album) return null
    return syntheticCover(album.name, album.name)
  },

  async artistCover(artist: string): Promise<string | null> {
    const exists = visibleTracks().some((item) => item.artists[0] === artist)
    return exists ? syntheticCover(artist, artist) : null
  },

  async aggregates(): Promise<{
    albums: Album[]
    cueAlbums: Album[]
    sacdAlbums: Album[]
    artists: Artist[]
    stats: LibraryStats
  }> {
    const tracks = visibleTracks()
    const allAlbums = aggregateAlbums(tracks)
    return {
      albums: allAlbums.filter(
        (album) => !CUE_ALBUM_IDS.has(album.id) && !SACD_ALBUM_IDS.has(album.id),
      ),
      cueAlbums: allAlbums.filter((album) => CUE_ALBUM_IDS.has(album.id)),
      sacdAlbums: allAlbums.filter((album) => SACD_ALBUM_IDS.has(album.id)),
      artists: aggregateArtists(tracks),
      stats: buildStats(tracks, allAlbums, aggregateArtists(tracks)),
    }
  },

  /* ---- 收藏 ---- */
  async favoriteIds(): Promise<string[]> {
    return [...readStringSet(WEB_FAVORITES_STORAGE_KEY)]
  },

  async setFavorite(trackId: string, favorite: boolean): Promise<void> {
    const set = readStringSet(WEB_FAVORITES_STORAGE_KEY)
    if (favorite) set.add(trackId)
    else set.delete(trackId)
    writeJSON(WEB_FAVORITES_STORAGE_KEY, [...set])
  },

  async setFavorites(trackIds: string[], favorite: boolean): Promise<void> {
    const set = readStringSet(WEB_FAVORITES_STORAGE_KEY)
    for (const id of trackIds) {
      if (favorite) set.add(id)
      else set.delete(id)
    }
    writeJSON(WEB_FAVORITES_STORAGE_KEY, [...set])
  },

  async setRating(trackId: string, rating: number | null): Promise<void> {
    const map = readJSON<Record<string, number>>(WEB_RATINGS_STORAGE_KEY, {})
    if (rating === null) delete map[trackId]
    else map[trackId] = Math.max(0, Math.min(5, Math.round(rating)))
    writeJSON(WEB_RATINGS_STORAGE_KEY, map)
  },

  async updateTags(
    trackIds: string[],
    patch: TagPatch,
    fields: TagField[],
  ): Promise<{ tracks: Track[]; outcomes: TagWriteOutcome[] }> {
    const map = readJSON<Record<string, TagPatch>>(WEB_TAG_OVERRIDES_STORAGE_KEY, {})
    for (const id of trackIds) {
      const current = { ...map[id] }
      for (const field of fields) {
        ;(current as Record<string, unknown>)[field] = patch[field]
      }
      map[id] = current
    }
    writeJSON(WEB_TAG_OVERRIDES_STORAGE_KEY, map)
    const overrides = map
    const tracks = getAllTracks()
      .filter((track) => trackIds.includes(track.id))
      .map((track) => applyTagPatch(track, overrides[track.id]))
    // Web 预览无文件系统：一律仅存本地曲库
    return {
      tracks,
      outcomes: trackIds.map((id) => ({
        trackId: id,
        target: 'fallback' as const,
        detail: 'Web 预览模式仅保存到曲库',
      })),
    }
  },

  async resetTags(trackIds: string[], fields: TagField[]): Promise<Track[]> {
    const map = readJSON<Record<string, TagPatch>>(WEB_TAG_OVERRIDES_STORAGE_KEY, {})
    for (const id of trackIds) {
      if (!map[id]) continue
      for (const field of fields) {
        delete (map[id] as Record<string, unknown>)[field]
      }
      if (Object.keys(map[id]).length === 0) delete map[id]
    }
    writeJSON(WEB_TAG_OVERRIDES_STORAGE_KEY, map)
    const overrides = map
    return getAllTracks()
      .filter((track) => trackIds.includes(track.id))
      .map((track) => applyTagPatch(track, overrides[track.id]))
  },

  async previewRename(trackIds: string[], template: string): Promise<RenamePreviewItem[]> {
    return getAllTracks()
      .filter((track) => trackIds.includes(track.id))
      .map((track) => {
        const newPath = webRenderTemplate(template, track)
        return {
          trackId: track.id,
          oldPath: track.filePath,
          newPath,
          status: (track.isCue || track.isSacd ? 'virtual' : 'ok') as RenamePreviewItem['status'],
        }
      })
  },

  async applyRename(
    items: Array<{ trackId: string; newPath: string }>,
    _renameLyrics: boolean,
  ): Promise<RenameResult> {
    // Web 预览不触碰真实文件系统，只返回模拟成功（界面联调用）。
    return { renamed: items.length, failed: [] }
  },

  async exportSacdTracks(
    trackIds: string[],
    outputDir: string,
  ): Promise<SacdExportResult> {
    // Web 预览无真实 SACD 导出能力，返回模拟结果供界面联调。
    return { exported: trackIds.length, failed: 0, outputDir }
  },

  /* ---- 最近播放 ---- */
  async recent(): Promise<RecentEntry[]> {
    const raw = readJSON<unknown>(WEB_RECENT_STORAGE_KEY, [])
    if (!Array.isArray(raw)) return []
    return raw
      .filter(
        (item): item is RecentEntry =>
          typeof item === 'object' &&
          item !== null &&
          typeof (item as RecentEntry).trackId === 'string' &&
          typeof (item as RecentEntry).playedAt === 'number',
      )
      .slice(0, RECENT_LIMIT)
  },

  async recordPlayed(trackId: string): Promise<void> {
    const playedAt = Math.floor(Date.now() / 1000)
    const current = await webLibrary.recent()
    const next = [{ trackId, playedAt }, ...current.filter((entry) => entry.trackId !== trackId)]
    writeJSON(WEB_RECENT_STORAGE_KEY, next.slice(0, RECENT_LIMIT))
  },

  /* ---- 从曲库移除（仅移除索引，不删除磁盘文件；重新扫描可恢复 mock） ---- */
  async removeTracks(ids: string[]): Promise<void> {
    const set = readStringSet(WEB_REMOVED_STORAGE_KEY)
    for (const id of ids) set.add(id)
    writeJSON(WEB_REMOVED_STORAGE_KEY, [...set])
  },

  /* ---- 拖拽导入（Web 预览无真实文件解析，约定返回空列表由调用方提示） ---- */
  async importFiles(_paths: string[]): Promise<string[]> {
    return []
  },

  /* ---- 曲目详情（Web 预览返回基础 Track 补齐的简化版本，字段仅用于联调） ---- */
  async resolveTrack(trackId: string): Promise<Track[]> {
    const track = visibleTracks().find((item) => item.id === trackId)
    return track ? [{ ...track, metadataPending: false }] : []
  },

  async resolveTracks(ids: string[]): Promise<Track[]> {
    return ids
      .map((id) => visibleTracks().find((item) => item.id === id))
      .filter((t): t is Track => !!t)
      .map((t) => ({ ...t, metadataPending: false }))
  },

  async trackInfo(trackId: string): Promise<TrackInfo | null> {
    const track = visibleTracks().find((item) => item.id === trackId)
    if (!track) return null
    return {
      title: track.title,
      artists: track.artists,
      album: track.album,
      trackNumber: null,
      year: track.year,
      duration: track.duration,
      format: track.format,
      bitrate: null,
      sampleRate: track.sampleRate,
      bitDepth: null,
      channels: null,
      filePath: track.filePath,
      fileSize: track.fileSize,
      modifiedAt: track.modifiedAt,
      addedAt: track.addedAt,
      cover: await webLibrary.cover(trackId),
      embeddedLyrics: null,
      replaygainDb: null,
      replaygainPeak: null,
    }
  },

  /* ---- 曲库目录（Web 预览无白名单概念，保留 no-op 以对齐契约） ---- */
  async addLibraryDir(_path: string): Promise<void> {},
  async removeLibraryDir(_path: string): Promise<void> {},

  /* ---- 歌单 ---- */
  async listPlaylists(): Promise<Playlist[]> {
    return readPlaylists()
  },

  async createPlaylist(name: string): Promise<Playlist> {
    const now = Math.floor(Date.now() / 1000)
    const playlist: Playlist = {
      id: makePlaylistId(),
      name,
      description: '',
      trackIds: [],
      createdAt: now,
      updatedAt: now,
      isSystem: false,
    }
    const playlists = readPlaylists()
    writeJSON(WEB_PLAYLISTS_STORAGE_KEY, [playlist, ...playlists])
    return playlist
  },

  async createSmartPlaylist(name: string, ruleJson: string): Promise<Playlist> {
    const now = Math.floor(Date.now() / 1000)
    const playlist: Playlist = {
      id: makePlaylistId(),
      name,
      description: '',
      trackIds: [],
      createdAt: now,
      updatedAt: now,
      isSystem: false,
      isSmart: true,
      ruleJson,
    }
    writeJSON(WEB_PLAYLISTS_STORAGE_KEY, [playlist, ...readPlaylists()])
    return playlist
  },

  async setPlaylistRule(id: string, ruleJson: string | null): Promise<void> {
    writeJSON(
      WEB_PLAYLISTS_STORAGE_KEY,
      readPlaylists().map((playlist) =>
        playlist.id === id
          ? { ...playlist, isSmart: ruleJson !== null, ruleJson, updatedAt: Math.floor(Date.now() / 1000) }
          : playlist,
      ),
    )
  },

  async renamePlaylist(id: string, name: string): Promise<void> {
    const playlists = readPlaylists().map((playlist) =>
      playlist.id === id
        ? { ...playlist, name, updatedAt: Math.floor(Date.now() / 1000) }
        : playlist,
    )
    writeJSON(WEB_PLAYLISTS_STORAGE_KEY, playlists)
  },

  async deletePlaylist(id: string): Promise<void> {
    writeJSON(
      WEB_PLAYLISTS_STORAGE_KEY,
      readPlaylists().filter((playlist) => playlist.id !== id),
    )
  },

  async setPlaylistTracks(id: string, trackIds: string[]): Promise<void> {
    const playlists = readPlaylists().map((playlist) =>
      playlist.id === id
        ? { ...playlist, trackIds: [...trackIds], updatedAt: Math.floor(Date.now() / 1000) }
        : playlist,
    )
    writeJSON(WEB_PLAYLISTS_STORAGE_KEY, playlists)
  },

  async addTracksToPlaylist(id: string, trackIds: string[]): Promise<void> {
    const playlists = readPlaylists().map((playlist) => {
      if (playlist.id !== id) return playlist
      const merged = [...playlist.trackIds]
      for (const trackId of trackIds) {
        if (!merged.includes(trackId)) merged.push(trackId)
      }
      return { ...playlist, trackIds: merged, updatedAt: Math.floor(Date.now() / 1000) }
    })
    writeJSON(WEB_PLAYLISTS_STORAGE_KEY, playlists)
  },

  async removeTrackFromPlaylist(id: string, trackId: string): Promise<void> {
    const playlists = readPlaylists().map((playlist) =>
      playlist.id === id
        ? {
            ...playlist,
            trackIds: playlist.trackIds.filter((item) => item !== trackId),
            updatedAt: Math.floor(Date.now() / 1000),
          }
        : playlist,
    )
    writeJSON(WEB_PLAYLISTS_STORAGE_KEY, playlists)
  },

  // Web 预览无本地文件系统访问（dialog/fspath 仅 Tauri 运行时可用），导入导出降级为空操作。
  async importPlaylist(_path: string): Promise<string[]> {
    return []
  },

  async exportPlaylist(_playlistId: string, _path: string): Promise<number> {
    return 0
  },

  // Web 预览曲库已在内存：按标题/歌手/专辑做同样的子串匹配。
  // exact / fuzzy 在 Web 端都走子串匹配（无 FTS5），接口签名保持与 Tauri 端一致。
  async search(
    query: string,
    limit = 200,
    matchMode?: 'fuzzy' | 'exact',
  ): Promise<Track[]> {
    const q = query.trim().toLowerCase()
    if (!q) return []
    const all = await this.tracks()
    return all
      .filter(
        (t) =>
          t.title.toLowerCase().includes(q) ||
          t.artists.join(' ').toLowerCase().includes(q) ||
          t.album.toLowerCase().includes(q),
      )
      .sort((a, b) => {
        // 模拟后端 exact 排序：title 命中优先
        if (matchMode === 'exact') {
          const aTitle = a.title.toLowerCase().includes(q) ? 0 : 1
          const bTitle = b.title.toLowerCase().includes(q) ? 0 : 1
          if (aTitle !== bTitle) return aTitle - bTitle
        }
        return 0
      })
      .slice(0, limit)
  },
}
