/**
 * lyrics store（M0 骨架）
 *
 * 职责：持有当前曲目的歌词、加载状态与偏移校正。
 * 约定：歌词渲染只依赖本 store 的 lyrics + 播放位置（由 player store 提供），
 * 组件内不做时间轴计算。
 */
import { ref } from 'vue'
import { defineStore } from 'pinia'

import { lyricsService } from '../services/lyrics'
import { normalizeError } from '../services/ipc'
import type { Lyrics, LyricsStatus } from '../types'

export const useLyricsStore = defineStore('lyrics', () => {
  const lyrics = ref<Lyrics | null>(null)
  const status = ref<LyricsStatus>('idle')
  const error = ref<string | null>(null)

  /**
   * 加载指定曲目的歌词；无歌词时为 empty（非错误）。
   * 多个消费者（桌面歌词条 / 右面板歌词页签）会 watch 同一 trackId，
   * 默认对"同一曲目且已就绪"的请求去重；force=true 用于手动在线匹配强制重走歌词链。
   */
  /** 请求代际：快速切歌时只接受最后一次 load 的结果，避免旧歌词覆盖新曲目 */
  let loadGeneration = 0

  async function load(trackId: string, force = false): Promise<void> {
    if (!force && lyrics.value?.trackId === trackId && status.value === 'ready') return
    const generation = ++loadGeneration
    status.value = 'loading'
    error.value = null
    try {
      const loaded = await lyricsService.load(trackId)
      if (generation !== loadGeneration) return
      lyrics.value = loaded
      status.value = loaded ? 'ready' : 'empty'
    } catch (cause) {
      if (generation !== loadGeneration) return
      lyrics.value = null
      status.value = 'error'
      error.value = normalizeError(cause).message
    }
  }

  /** 用户手动校正偏移（毫秒，正数表示整体延后） */
  async function setOffset(offsetMs: number): Promise<void> {
    if (!lyrics.value) return
    const next = { ...lyrics.value, offsetMs }
    lyrics.value = next
    try {
      await lyricsService.saveOffset(next.trackId, offsetMs)
    } catch (cause) {
      error.value = normalizeError(cause).message
    }
  }

  /**
   * 按播放位置取当前歌词行下标（纯函数，不修改状态）。
   * lines 按 timeMs 升序，用二分查找最后一个 timeMs <= target 的行；
   * 长歌词（数千行）且多个组件每帧调用时，避免线性扫描的 O(n) 开销。
   */
  function activeLineIndexAt(positionMs: number): number {
    const current = lyrics.value
    // 无时间轴的歌词不参与逐行高亮，避免旧数据/其他来源绕过 synced 判断。
    if (!current?.synced) return -1
    const lines = current.lines
    if (lines.length === 0) return -1
    const offset = current.offsetMs ?? 0
    const target = positionMs - offset
    let lo = 0
    let hi = lines.length - 1
    let active = -1
    while (lo <= hi) {
      const mid = (lo + hi) >> 1
      if (lines[mid].timeMs <= target) {
        active = mid
        lo = mid + 1
      } else {
        hi = mid - 1
      }
    }
    return active
  }

  function clear(): void {
    // 让所有在途请求失效，否则 clear 之后迟到的歌词会重新写回界面
    loadGeneration += 1
    lyrics.value = null
    status.value = 'idle'
    error.value = null
  }

  return { lyrics, status, error, load, setOffset, activeLineIndexAt, clear }
})
