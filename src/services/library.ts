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

import type { Album, Artist, LibraryStats, Playlist, RecentEntry, Track, TrackInfo } from '../types'

import { callCommand, isTauriRuntime } from './ipc'
import { webLibrary } from './web/library'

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
  scan(force?: boolean): Promise<void>
  cancelScan(): Promise<void>
  tracks(): Promise<Track[]>
  /** 曲目封面（data URL，供播放条/取色使用）；无封面返回 null */
  cover(trackId: string): Promise<string | null>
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
  renamePlaylist(id: string, name: string): Promise<void>
  deletePlaylist(id: string): Promise<void>
  setPlaylistTracks(id: string, trackIds: string[]): Promise<void>
  addTracksToPlaylist(id: string, trackIds: string[]): Promise<void>
  removeTrackFromPlaylist(id: string, trackId: string): Promise<void>
}

/** Tauri 实现：M2 命令接通前，新增命令在 Rust 侧未注册时会按错误路径进入 store 的 error 态 */
const tauriLibrary: LibraryService = {
  scan: (force) => callCommand('library_scan', { force: !!force }),
  cancelScan: () => callCommand('library_cancel_scan'),
  tracks: () => callCommand<Track[]>('library_tracks'),
  // 单曲封面：后端返回 cover-cache 下的磁盘缓存路径（asset 协议），
  // 经 convertFileSrc 编码为可加载的 asset URL；同专辑曲目共享同一路径，不各自持有 base64。
  cover: (trackId) =>
    callCommand<string | null>('library_cover', { trackId }).then(toAssetUrl),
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
  recent: () => callCommand<RecentEntry[]>('library_recent'),
  recordPlayed: (trackId) => callCommand('library_record_played', { trackId }),
  removeTracks: (ids) => callCommand('library_remove_tracks', { ids }),
  importFiles: (paths) => callCommand<string[]>('library_import_files', { paths }),
  trackInfo: (trackId) => callCommand<TrackInfo | null>('library_track_info', { trackId }),
  resolveTrack: (trackId) => callCommand<Track[]>('library_resolve_track', { trackId }),
  resolveTracks: (ids) => callCommand<Track[]>('library_resolve_tracks', { ids }),
  addLibraryDir: (path) => callCommand('library_add_dir', { path }),
  removeLibraryDir: (path) => callCommand('library_remove_dir', { path }),
  listPlaylists: () => callCommand<Playlist[]>('library_list_playlists'),
  createPlaylist: (name) => callCommand<Playlist>('library_create_playlist', { name }),
  renamePlaylist: (id, name) => callCommand('library_rename_playlist', { id, name }),
  deletePlaylist: (id) => callCommand('library_delete_playlist', { id }),
  setPlaylistTracks: (id, trackIds) =>
    callCommand('library_set_playlist_tracks', { id, trackIds }),
  addTracksToPlaylist: (id, trackIds) =>
    callCommand('library_add_tracks_to_playlist', { id, trackIds }),
  removeTrackFromPlaylist: (id, trackId) =>
    callCommand('library_remove_track_from_playlist', { id, trackId }),
}

export const libraryService: LibraryService = isTauriRuntime() ? tauriLibrary : webLibrary
