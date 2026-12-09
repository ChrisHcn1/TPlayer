/**
 * playlist store（M0 骨架）
 *
 * 职责：歌单列表与当前歌单；歌单数据由 Rust 侧持久化在应用数据目录（不落盘到音频目录）。
 * 约定：system 歌单（如"最近播放"）由后端标记 isSystem，前端只允许读取与播放，禁止改名/删除。
 */
import { computed, ref } from 'vue'
import { defineStore } from 'pinia'

import { libraryService } from '../services/library'
import { normalizeError } from '../services/ipc'
import { pickPlaylistFile, savePlaylistFile } from '../services/dialog'
import { useLibraryStore } from './library'
import type { Playlist, SmartPlaylistRule, Track } from '../types'

/** 按规则在给定曲目集合上求值，返回匹配曲目（保原顺序） */
function matchRule(tracks: Track[], rule: SmartPlaylistRule): Track[] {
  const value = rule.value.trim()
  const num = Number(value)
  return tracks.filter((track) => {
    let actual: string | number
    switch (rule.field) {
      case 'artist': actual = track.artists.join(' / '); break
      case 'album': actual = track.album; break
      case 'title': actual = track.title; break
      case 'genre': actual = track.genre ?? ''; break
      case 'format': actual = track.format; break
      case 'rating': actual = track.rating ?? 0; break
      case 'year': actual = track.year ?? 0; break
    }
    switch (rule.op) {
      case 'eq': return typeof actual === 'number' ? actual === num : actual.toLowerCase() === value.toLowerCase()
      case 'neq': return typeof actual === 'number' ? actual !== num : actual.toLowerCase() !== value.toLowerCase()
      case 'contains': return String(actual).toLowerCase().includes(value.toLowerCase())
      case 'gte': return typeof actual === 'number' ? actual >= num : actual.toLowerCase() >= value.toLowerCase()
      case 'lte': return typeof actual === 'number' ? actual <= num : actual.toLowerCase() <= value.toLowerCase()
    }
  })
}

export const usePlaylistStore = defineStore('playlist', () => {
  const playlists = ref<Playlist[]>([])
  const currentId = ref<string | null>(null)
  const loading = ref(false)
  const error = ref<string | null>(null)

  /** id → 歌单索引（byId / current 均 O(1)，替代线性 find） */
  const byIdMap = computed(() => new Map(playlists.value.map((playlist) => [playlist.id, playlist])))

  /** 当前选中歌单 */
  const current = computed(() => byIdMap.value.get(currentId.value ?? '') ?? null)

  /** 系统歌单（只读） */
  const systemPlaylists = computed(() => playlists.value.filter((playlist) => playlist.isSystem))

  /** 用户可编辑歌单 */
  const editablePlaylists = computed(() => playlists.value.filter((playlist) => !playlist.isSystem))

  async function refresh(): Promise<void> {
    loading.value = true
    error.value = null
    try {
      playlists.value = await libraryService.listPlaylists()
    } catch (cause) {
      error.value = normalizeError(cause).message
    } finally {
      loading.value = false
    }
  }

  async function create(name: string): Promise<void> {
    loading.value = true
    error.value = null
    try {
      const created = await libraryService.createPlaylist(name)
      playlists.value = [...playlists.value, created]
      currentId.value = created.id
    } catch (cause) {
      error.value = normalizeError(cause).message
    } finally {
      loading.value = false
    }
  }

  /** 创建智能歌单并立即求值填充曲目 */
  async function createSmart(name: string, rule: SmartPlaylistRule): Promise<Playlist | null> {
    loading.value = true
    error.value = null
    try {
      const ruleJson = JSON.stringify(rule)
      const created = await libraryService.createSmartPlaylist(name, ruleJson)
      playlists.value = [...playlists.value, created]
      currentId.value = created.id
      await evaluateSmart(created.id)
      return byIdMap.value.get(created.id) ?? created
    } catch (cause) {
      error.value = normalizeError(cause).message
      return null
    } finally {
      loading.value = false
    }
  }

  /** 更新智能歌单规则并重新求值 */
  async function setRule(id: string, rule: SmartPlaylistRule): Promise<void> {
    try {
      const ruleJson = JSON.stringify(rule)
      await libraryService.setPlaylistRule(id, ruleJson)
      playlists.value = playlists.value.map((p) =>
        p.id === id ? { ...p, isSmart: true, ruleJson } : p,
      )
      await evaluateSmart(id)
    } catch (cause) {
      error.value = normalizeError(cause).message
    }
  }

  /** 重新求值智能歌单：内存过滤曲库 → 落库 trackIds */
  async function evaluateSmart(id: string): Promise<number> {
    const playlist = byIdMap.value.get(id)
    if (!playlist?.isSmart || !playlist.ruleJson) return 0
    let rule: SmartPlaylistRule
    try {
      rule = JSON.parse(playlist.ruleJson) as SmartPlaylistRule
    } catch {
      return 0
    }
    const matched = matchRule(useLibraryStore().tracks, rule).map((t) => t.id)
    await setTracks(id, matched)
    return matched.length
  }

  async function rename(id: string, name: string): Promise<void> {
    // 系统歌单不可编辑，前端先拦一层，后端仍会二次校验
    if (playlists.value.find((playlist) => playlist.id === id)?.isSystem) return
    try {
      await libraryService.renamePlaylist(id, name)
      playlists.value = playlists.value.map((playlist) =>
        playlist.id === id ? { ...playlist, name } : playlist,
      )
    } catch (cause) {
      error.value = normalizeError(cause).message
    }
  }

  async function remove(id: string): Promise<void> {
    if (playlists.value.find((playlist) => playlist.id === id)?.isSystem) return
    try {
      await libraryService.deletePlaylist(id)
      playlists.value = playlists.value.filter((playlist) => playlist.id !== id)
      if (currentId.value === id) currentId.value = null
    } catch (cause) {
      error.value = normalizeError(cause).message
    }
  }

  async function setTracks(id: string, trackIds: string[]): Promise<void> {
    try {
      await libraryService.setPlaylistTracks(id, trackIds)
      playlists.value = playlists.value.map((playlist) =>
        playlist.id === id ? { ...playlist, trackIds: [...trackIds] } : playlist,
      )
    } catch (cause) {
      error.value = normalizeError(cause).message
    }
  }

  /**
   * 从 M3U/PLS 文件导入为新歌单：选文件 → 后端解析并映射已入库曲目 → 新建歌单并填充。
   * 返回 { name, count } 供 UI 提示；用户取消返回 null。
   */
  async function importPlaylist(): Promise<{ name: string; count: number } | null> {
    const path = await pickPlaylistFile()
    if (!path) return null
    const ids = await libraryService.importPlaylist(path)
    const fileName = path.split(/[\\/]/).pop() ?? path
    const name = fileName.replace(/\.(m3u8?|pls)$/i, '') || fileName
    const created = await libraryService.createPlaylist(name)
    if (ids.length > 0) await libraryService.setPlaylistTracks(created.id, ids)
    playlists.value = [...playlists.value, { ...created, trackIds: [...ids] }]
    currentId.value = created.id
    return { name, count: ids.length }
  }

  /** 导出歌单到 M3U/PLS 文件；返回写出的曲目数，用户取消返回 null */
  async function exportPlaylist(id: string, kind: 'm3u' | 'pls'): Promise<number | null> {
    const target = playlists.value.find((p) => p.id === id)
    if (!target) return null
    const safeName = target.name.replace(/[\\/:*?"<>|]/g, '_')
    const path = await savePlaylistFile(`${safeName}.${kind}`, kind)
    if (!path) return null
    return await libraryService.exportPlaylist(id, path)
  }

  /** 向歌单追加曲目（去重）；系统歌单忽略 */
  async function addTracks(id: string, trackIds: string[]): Promise<void> {
    const target = playlists.value.find((playlist) => playlist.id === id)
    if (!target || target.isSystem || trackIds.length === 0) return
    // 全量去重：trackId 由文件绝对路径哈希生成（唯一标识），已存在的自动过滤
    const seen = new Set(target.trackIds)
    const merged = [...target.trackIds]
    for (const trackId of trackIds) {
      if (!seen.has(trackId)) {
        seen.add(trackId)
        merged.push(trackId)
      }
    }
    const previous = playlists.value
    playlists.value = playlists.value.map((playlist) =>
      playlist.id === id ? { ...playlist, trackIds: merged } : playlist,
    )
    try {
      await libraryService.addTracksToPlaylist(id, trackIds)
    } catch (cause) {
      playlists.value = previous
      error.value = normalizeError(cause).message
    }
  }

  /** 从歌单移除单曲；系统歌单忽略 */
  async function removeTrack(id: string, trackId: string): Promise<void> {
    const target = playlists.value.find((playlist) => playlist.id === id)
    if (!target || target.isSystem) return
    const previous = playlists.value
    playlists.value = playlists.value.map((playlist) =>
      playlist.id === id
        ? { ...playlist, trackIds: playlist.trackIds.filter((item) => item !== trackId) }
        : playlist,
    )
    try {
      await libraryService.removeTrackFromPlaylist(id, trackId)
    } catch (cause) {
      playlists.value = previous
      error.value = normalizeError(cause).message
    }
  }

  function byId(id: string): Playlist | undefined {
    return byIdMap.value.get(id)
  }

  function select(id: string | null): void {
    currentId.value = id
  }

  return {
    playlists,
    currentId,
    loading,
    error,
    current,
    systemPlaylists,
    editablePlaylists,
    refresh,
    create,
    createSmart,
    setRule,
    evaluateSmart,
    rename,
    remove,
    setTracks,
    importPlaylist,
    exportPlaylist,
    addTracks,
    removeTrack,
    byId,
    select,
  }
})
