/**
 * 本地曲库服务：Rust 侧 library 命令的前端封装（统一入口）
 *
 * 约定：
 *  - 本模块不持有任何状态（状态统一放 stores/library、stores/playlist）；
 *  - 传入的目录路径最终都由 Rust 侧 `security::ensure_allowed` 做白名单校验，
 *    前端不做"可信"假设，也不自行拼接绕过路径；
 *  - 运行在 Tauri 中时走 `callCommand`（命令名与 src-tauri/src/commands/library.rs 对应，
 *    M2 逐个接通）；运行在浏览器时落到 services/web 的本地预览实现，使界面可完整联调。
 */
import { convertFileSrc } from '@tauri-apps/api/core'

import type {
  Album,
  Artist,
  LibraryStats,
  Playlist,
  RecentEntry,
  RenamePreviewItem,
  RenameResult,
  SacdExportResult,
  TagField,
  TagPatch,
  TagWriteOutcome,
  Track,
  TrackInfo,
} from '../types'

import { callCommand, isTauriRuntime } from './ipc'
import { webLibrary } from './web/library'

/**
 * 曲库扫描 / 批量导入的 IPC 等待上限。
 *
 * 扫描会遍历本地盘、网络盘与海量小文件，单个 `library_scan` 调用远可能超过
 * IPC 默认 10 秒；后端本身支持 `library_cancel_scan`，用户可主动中止。
 */
const LIBRARY_SCAN_TIMEOUT_MS = 10 * 60 * 1000

/**
 * 分组封面：Tauri 后端返回缓存文件绝对路径，经 asset 协议编码后供 <img> 加载
 * （相比 data URL 不占 base64 内存；scope 由 tauri.conf.json 限定在 cover-cache 目录）。
 * Web 预览实现直接返回 data URL，同样可用于 <img src>。
 */
function toAssetUrl(path: string | null): string | null {
  return path ? convertFileSrc(path) : null
}

/** 曲库服务契约：Tauri 与 Web 两套实现必须满足同一边界 */
export interface LibraryService {
  /** 返回是否真的改变了曲库；未变更时前端可跳过整库刷新 */
  scan(force?: boolean): Promise<boolean>
  /** 仅解析给定文件列表（Android 媒体索引快速扫描），跳过目录遍历 */
  scanFiles(paths: string[]): Promise<boolean>
  cancelScan(): Promise<void>
  tracks(): Promise<Track[]>
  /** 曲目封面（缩略图 asset URL，供播放条/取色使用）；无封面返回 null */
  cover(trackId: string): Promise<string | null>
  /** 全尺寸封面原图（data URL，放大查看用，不经缩略化）；无封面返回 null */
  coverFull(trackId: string): Promise<string | null>
  /** 专辑聚合封面（asset URL）：组内曲目回退 + 目录图/在线补全，后端两级缓存 */
  albumCover(albumId: string): Promise<string | null>
  /** 艺术家聚合封面（asset URL）：名下曲目专辑封面回退 */
  artistCover(artist: string): Promise<string | null>
  /** 聚合查询：一次返回专辑 / CUE 专辑 / SACD 专辑 / 艺术家 / 统计，
   * 避免 5 次独立 IPC 在大曲库下重复执行相似去重 SQL */
  aggregates(): Promise<{
    albums: Album[]
    cueAlbums: Album[]
    sacdAlbums: Album[]
    artists: Artist[]
    stats: LibraryStats
  }>
  favoriteIds(): Promise<string[]>
  setFavorite(trackId: string, favorite: boolean): Promise<void>
  /** 设置用户星级评分（0~5；null 清除） */
  setRating(trackId: string, rating: number | null): Promise<void>
  /** 批量收藏/取消收藏（多选一次 IPC） */
  setFavorites(trackIds: string[], favorite: boolean): Promise<void>
  /** 编辑标签（仅写曲库数据库；fields 决定应用哪些字段） */
  updateTags(
    trackIds: string[],
    patch: TagPatch,
    fields: TagField[],
  ): Promise<{ tracks: Track[]; outcomes: TagWriteOutcome[] }>
  /** 恢复为文件标签（删除用户覆盖并重读文件头） */
  resetTags(trackIds: string[], fields: TagField[]): Promise<Track[]>
  /** 按模板生成批量重命名预览（不落盘） */
  previewRename(trackIds: string[], template: string): Promise<RenamePreviewItem[]>
  /** 执行批量重命名；renameLyrics 控制同名 .lrc 是否跟随 */
  applyRename(
    items: Array<{ trackId: string; newPath: string }>,
    renameLyrics: boolean,
  ): Promise<RenameResult>
  /** 导出选中的 SACD 虚拟轨为 DSF/DFF 到用户目录 */
  exportSacdTracks(trackIds: string[], outputDir: string): Promise<SacdExportResult>
  recent(): Promise<RecentEntry[]>
  recordPlayed(trackId: string): Promise<void>
  /** 从曲库索引移除（不删除磁盘文件），并清理收藏 / 歌单引用 */
  removeTracks(ids: string[]): Promise<void>
  /** 拖拽导入：将给定文件/目录路径中的音频直接入库，返回成功导入的曲目 ID 列表（空表示无音频） */
  importFiles(paths: string[]): Promise<string[]>
  /** 获取指定曲目的完整元数据（含技术参数、内嵌歌词、封面 data URL）；曲目不存在返回 null */
  trackInfo(trackId: string): Promise<TrackInfo | null>
  /** 两阶段懒加载：播放前按需解析占位轨道（元数据 / 封面 / CUE 分轨 / SACD 分轨），返回解析后的曲目列表 */
  resolveTrack(trackId: string): Promise<Track[]>
  /** 按需批量解析（列表滚动到可见区时调用）：只补普通占位的标签 / 时长，返回解析出的曲目 */
  resolveTracks(ids: string[]): Promise<Track[]>
  addLibraryDir(path: string): Promise<void>
  removeLibraryDir(path: string): Promise<void>
  listPlaylists(): Promise<Playlist[]>
  createPlaylist(name: string): Promise<Playlist>
  /** 创建智能歌单（规则 JSON 由前端构建） */
  createSmartPlaylist(name: string, ruleJson: string): Promise<Playlist>
  /** 更新歌单规则（null 退回普通歌单） */
  setPlaylistRule(id: string, ruleJson: string | null): Promise<void>
  renamePlaylist(id: string, name: string): Promise<void>
  deletePlaylist(id: string): Promise<void>
  setPlaylistTracks(id: string, trackIds: string[]): Promise<void>
  addTracksToPlaylist(id: string, trackIds: string[]): Promise<void>
  removeTrackFromPlaylist(id: string, trackId: string): Promise<void>
  /** 从 M3U/PLS 文件导入，返回已入库曲目的 id（保序、去重） */
  importPlaylist(path: string): Promise<string[]>
  /** 把歌单导出为 M3U/PLS 文本到指定路径，返回写出的曲目数 */
  exportPlaylist(playlistId: string, path: string): Promise<number>
  /** 后端全文搜索；matchMode: "fuzzy"（默认，FTS5 trigram）| "exact"（子串 LIKE） */
  search(query: string, limit?: number, matchMode?: 'fuzzy' | 'exact'): Promise<Track[]>
}

/** Tauri 实现：M2 命令接通前，新增命令在 Rust 侧未注册时会按错误路径进入 store 的 error 态 */
const tauriLibrary: LibraryService = {
  scan: (force) =>
    callCommand('library_scan', { force: !!force }, { timeoutMs: LIBRARY_SCAN_TIMEOUT_MS }),
  scanFiles: (paths) =>
    callCommand('library_scan_paths', { paths }, { timeoutMs: LIBRARY_SCAN_TIMEOUT_MS }),
  cancelScan: () => callCommand('library_cancel_scan'),
  tracks: () => callCommand<Track[]>('library_tracks'),
  search: (query, limit, matchMode) =>
    callCommand<Track[]>('library_search', {
      query,
      limit: limit ?? 200,
      matchMode: matchMode ?? 'fuzzy',
    }),
  // 单曲封面：后端返回 cover-cache 下的磁盘缓存路径（asset 协议），
  // 经 convertFileSrc 编码为可加载的 asset URL；同专辑曲目共享同一路径，不各自持有 base64。
  cover: (trackId) =>
    callCommand<string | null>('library_cover', { trackId }).then(toAssetUrl),
  // 原图已经是 data URL（后端直接返回字节），无需 asset 转换
  coverFull: (trackId) => callCommand<string | null>('library_cover_full', { trackId }),
  albumCover: (albumId) =>
    callCommand<string | null>('library_album_cover', { albumId }).then(toAssetUrl),
  artistCover: (artist) =>
    callCommand<string | null>('library_artist_cover', { artist }).then(toAssetUrl),
  aggregates: () =>
    callCommand<{
      albums: Album[]
      cueAlbums: Album[]
      sacdAlbums: Album[]
      artists: Artist[]
      stats: LibraryStats
    }>('library_aggregates'),
  favoriteIds: () => callCommand<string[]>('library_favorite_ids'),
  setFavorite: (trackId, favorite) =>
    callCommand('library_set_favorite', { trackId, favorite }),
  setRating: (trackId, rating) =>
    callCommand('library_set_rating', { trackId, rating }),
  setFavorites: (trackIds, favorite) =>
    callCommand('library_set_favorites', { trackIds, favorite }),
  updateTags: (trackIds, patch, fields) =>
    callCommand<{ tracks: Track[]; outcomes: TagWriteOutcome[] }>('library_update_tags', {
      trackIds,
      patch,
      fields,
    }),
  resetTags: (trackIds, fields) =>
    callCommand<Track[]>('library_reset_tags', { trackIds, fields }),
  previewRename: (trackIds, template) =>
    callCommand<RenamePreviewItem[]>('library_preview_rename', { trackIds, template }),
  applyRename: (items, renameLyrics) =>
    callCommand<RenameResult>('library_apply_rename', { items, renameLyrics }),
  exportSacdTracks: (trackIds, outputDir) =>
    callCommand<SacdExportResult>('sacd_export_tracks', { trackIds, outputDir }),
  recent: () => callCommand<RecentEntry[]>('library_recent'),
  recordPlayed: (trackId) => callCommand('library_record_played', { trackId }),
  removeTracks: (ids) => callCommand('library_remove_tracks', { ids }),
  importFiles: (paths) =>
    callCommand<string[]>('library_import_files', { paths }, { timeoutMs: LIBRARY_SCAN_TIMEOUT_MS }),
  trackInfo: (trackId) => callCommand<TrackInfo | null>('library_track_info', { trackId }),
  resolveTrack: (trackId) => callCommand<Track[]>('library_resolve_track', { trackId }),
  resolveTracks: (ids) => callCommand<Track[]>('library_resolve_tracks', { ids }),
  addLibraryDir: (path) => callCommand('library_add_dir', { path }),
  removeLibraryDir: (path) => callCommand('library_remove_dir', { path }),
  listPlaylists: () => callCommand<Playlist[]>('library_list_playlists'),
  createPlaylist: (name) => callCommand<Playlist>('library_create_playlist', { name }),
  createSmartPlaylist: (name, ruleJson) =>
    callCommand<Playlist>('library_create_smart_playlist', { name, ruleJson }),
  setPlaylistRule: (id, ruleJson) =>
    callCommand('library_set_playlist_rule', { id, ruleJson }),
  renamePlaylist: (id, name) => callCommand('library_rename_playlist', { id, name }),
  deletePlaylist: (id) => callCommand('library_delete_playlist', { id }),
  setPlaylistTracks: (id, trackIds) =>
    callCommand('library_set_playlist_tracks', { id, trackIds }),
  addTracksToPlaylist: (id, trackIds) =>
    callCommand('library_add_tracks_to_playlist', { id, trackIds }),
  removeTrackFromPlaylist: (id, trackId) =>
    callCommand('library_remove_track_from_playlist', { id, trackId }),
  importPlaylist: (path) => callCommand<string[]>('library_import_playlist', { path }),
  exportPlaylist: (playlistId, path) =>
    callCommand<number>('library_export_playlist', { playlistId, path }),
}

export const libraryService: LibraryService = isTauriRuntime() ? tauriLibrary : webLibrary

/** 曲目响度分析结果：综合响度 + 响度范围（DR）+ 峰值 */
export interface TrackLoudness {
  /** 综合响度（Integrated LUFS） */
  lufs: number
  /** 响度范围 LRA，即播放器常说的 DR（单位 LU） */
  lra: number
  /** 采样峰值（dBFS） */
  peakDb: number | null
}

/** 读取已缓存的响度分析结果；未分析过返回 null（不触发测量） */
export function getTrackLoudness(trackId: string): Promise<TrackLoudness | null> {
  if (!isTauriRuntime()) return Promise.resolve(null)
  return callCommand<TrackLoudness | null>('library_get_loudness', { trackId })
}

/**
 * 测量并缓存曲目响度（进程内 EBU R128，需完整解码一次）。
 * 调用方应避免在切歌高频路径上自动触发。
 */
export function analyzeTrackLoudness(trackId: string): Promise<TrackLoudness | null> {
  if (!isTauriRuntime()) return Promise.resolve(null)
  return callCommand<TrackLoudness | null>('library_analyze_loudness', { trackId })
}

/** 曲库响度分析覆盖率：已分析曲目数 / 可分析曲目总数（不含 CUE/SACD 虚拟轨） */
export interface LoudnessCoverage {
  analyzed: number
  total: number
}

/** 读取曲库响度分析覆盖率（只读，不触发测量） */
export function getLoudnessCoverage(): Promise<LoudnessCoverage> {
  if (!isTauriRuntime()) return Promise.resolve({ analyzed: 0, total: 0 })
  return callCommand<LoudnessCoverage>('library_loudness_coverage')
}

/**
 * 一键分析曲库中「缺失响度数据」的曲目（后台串行，与播放期分析共享并发上限）。
 *
 * 返回本次成功分析并写回的数量；单批上限由 `limit` 控制（后端默认 500）。
 * 分析结果写回 tracks.replaygain_db/peak，因此**下次播放**即用真实增益。
 */
export function analyzeMissingLoudness(limit?: number): Promise<number> {
  if (!isTauriRuntime()) return Promise.resolve(0)
  return callCommand<number>(
    'library_analyze_loudness_missing',
    { limit },
    { timeoutMs: LIBRARY_SCAN_TIMEOUT_MS },
  )
}

/**
 * 强制重新分析曲目响度（**覆盖**内嵌 ReplayGain 标签值）。
 *
 * 与 `analyzeMissingLoudness` 的区别：那个只消化「完全没有响度数据」的曲目，
 * 因此扫描时从文件标签写入的 ReplayGain 值永远不会被自算 EBU R128 值覆盖。
 * 本入口按「未分析优先 → 分析时间由旧到新」逐批覆盖，库内增益最终统一来自自算。
 * 同样后台串行、与播放期分析共享并发上限，返回本批成功分析数量。
 */
export function reanalyzeAllLoudness(limit?: number): Promise<number> {
  if (!isTauriRuntime()) return Promise.resolve(0)
  return callCommand<number>(
    'library_analyze_loudness_reanalyze',
    { limit },
    { timeoutMs: LIBRARY_SCAN_TIMEOUT_MS },
  )
}
