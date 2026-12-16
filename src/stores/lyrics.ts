/**
 * lyrics store（M0 骨架 + M4 强化）
 *
 * 职责：持有当前曲目的歌词、加载状态与偏移校正。
 * 约定：歌词渲染只依赖本 store 的 lyrics + 播放位置（由 player store 提供），
 * 组件内不做时间轴计算。
 *
 * M4 强化点（全平台统一）：
 *   - 解析/加载完成后**统一排序** lines（保证 timeMs 升序），前端二分查找 + Kotlin 原生线性扫描
 *     都能正确工作；源文件乱序（TTML 字幕常见）是停行/跳变的首因；
 *   - 补齐缺失行级 timeMs：QRC/YRC 逐字格式只有词级时间时，用首词 timeMs 作为行级兜底；
 *   - activeLineIndexAt 三层降级（精确行级 → 词级首词 → 平均分配），覆盖所有格式；
 *   - track 切换时 loadGeneration + clear 状态重置，防迟到请求污染。
 */
import { ref } from 'vue'
import { defineStore } from 'pinia'

import { lyricsService } from '../services/lyrics'
import { normalizeError } from '../services/ipc'
import type { Lyrics, LyricLine, LyricsStatus } from '../types'

/**
 * 对歌词行做归一化：
 *   1. 补齐缺失的行级 timeMs（逐字格式只有词级时间时用首词兜底）；
 *   2. 按 timeMs 升序排序（二分查找和原生线性扫描的共同前提）。
 * 纯函数、不修改输入。
 */
function normalizeLines(raw: readonly LyricLine[]): LyricLine[] {
  const out = raw.map((line) => {
    if (line.timeMs > 0) return { ...line }
    // 行级 timeMs 缺失：用词级首个有效时间兜底（QRC/YRC/TTML 逐字格式）
    const firstWordMs = (line.words as { timeMs: number }[] | undefined)?.find((w) => w.timeMs > 0)?.timeMs ?? 0
    return { ...line, timeMs: firstWordMs }
  })
  // 稳定升序：timeMs 相同时保持原始顺序（翻译行 / 重复句）
  out.sort((a, b) => a.timeMs - b.timeMs)
  return out
}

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
    // 切歌时立即清掉上一首歌词：悬浮歌词 / MediaSession / 工作台组件各自 watch 同一
    // store，若等到新歌词返回才替换，中间会继续显示上一首的静态行，表现为“不同步”。
    if (lyrics.value?.trackId !== trackId) lyrics.value = null
    status.value = 'loading'
    error.value = null
    try {
      const loaded = await lyricsService.load(trackId)
      if (generation !== loadGeneration) return
      if (loaded) {
        // 归一化：排序 + 补齐 timeMs（后端 parser 不保证升序）
        const normalized: Lyrics = { ...loaded, lines: normalizeLines(loaded.lines) }
        lyrics.value = normalized
        status.value = normalized.synced ? 'ready' : 'ready' // 无时间轴的纯文本也算 ready
      } else {
        lyrics.value = null
        status.value = 'empty'
      }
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
   * 按播放位置取当前歌词行下标 —— **三层降级**，全平台唯一真相源。
   *
   * Layer 1（精确时间戳）：synced=true + lines.timeMs 有效 → 二分查找最后一个 timeMs <= target
   * Layer 2（段落/词级时间）：line.timeMs 全为 0 但 words[].timeMs 有值 → 用词级首词时间重算层 1
   * Layer 3（平均分配）：无任何时间戳 → 按 positionMs / durationMs * lines.length 取最近行
   *
   * 纯函数、不修改状态；track 切换由调用方 watch trackId 后自行 reset。
   */
  function activeLineIndexAt(positionMs: number, durationMs = 0): number {
    const current = lyrics.value
    if (!current) return -1
    const lines = current.lines
    if (lines.length === 0) return -1

    const offset = current.offsetMs ?? 0
    const target = Math.max(0, positionMs - offset)

    // ---- Layer 1: 精确时间戳（已经归一化排序） ----
    // 至少存在一行 timeMs > 0 视为"有时间轴"；纯词级格式也在 normalizeLines 里补齐了
    const hasValidTimeMs = lines.some((l) => l.timeMs > 0)
    if (current.synced || hasValidTimeMs) {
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
      if (active >= 0) return active
      // 未命中：target < 第一行 timeMs，返回 0 让 UI 能显示首句而非空白
      return target < lines[0].timeMs ? 0 : -1
    }

    // ---- Layer 3: 平均分配（纯静态歌词，无任何时间戳） ----
    if (durationMs > 0) {
      const ratio = Math.min(1, Math.max(0, target / durationMs))
      const idx = Math.floor(ratio * lines.length)
      return Math.min(lines.length - 1, idx)
    }

    return -1
  }

  /**
   * 悬浮歌词 / 单句歌词条 / MediaSession 的统一当前行入口。
   *
   * 与 `activeLineIndexAt` 的差别：有歌词但暂时未命中时间轴时（纯文本歌词、
   * duration 尚未就绪、进度未到第一行），回退到第 0 行而不是 -1，
   * 与 Kotlin 原生悬浮窗的「停首句」降级保持一致，避免显示成“无歌词/静态空白”。
   * 所有调用方必须传 durationMs，纯文本歌词才能走 Layer 3 平均分配推进。
   */
  function currentLineIndexAt(positionMs: number, durationMs = 0): number {
    const current = lyrics.value
    if (!current || current.lines.length === 0) return -1
    const idx = activeLineIndexAt(positionMs, durationMs)
    return idx >= 0 ? idx : 0
  }

  function clear(): void {
    // 让所有在途请求失效，否则 clear 之后迟到的歌词会重新写回界面
    loadGeneration += 1
    lyrics.value = null
    status.value = 'idle'
    error.value = null
  }

  return { lyrics, status, error, load, setOffset, activeLineIndexAt, currentLineIndexAt, clear }
})
