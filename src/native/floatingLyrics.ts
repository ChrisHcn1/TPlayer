/**
 * Android 原生悬浮歌词桥封装
 *
 * 仅 Android Tauri 构建注入 `window.AndroidFloatingLyrics`（见
 * src-tauri/android/floating/FloatingLyricsController.kt），通过它把歌词 /
 * 播放进度 / 样式推给系统级悬浮窗（WindowManager），并接收其关闭回传。
 *
 * 与桌面端「独立窗口」、浏览器「应用内浮层」不同：原生悬浮窗在应用退到后台 /
 * 锁屏后仍由 Android 进程持有，能覆盖在任意 App 之上，满足车机与后台播放场景。
 *
 * 所有方法都对「桥不存在」（非 Android / 旧构建）做了空值守卫，调用方无需判平台。
 */

/** 逐字歌词时间点（QRC / YRC / TTML 等格式才有；LRC 普通行无此字段） */
export interface FloatingLyricWord {
  timeMs: number
  text: string
}

/** 单行歌词：timeMs 为毫秒时间戳（0 表示非同步歌词）；translation 为可选译文 */
export interface FloatingLyricsLine {
  timeMs: number
  text: string
  translation?: string
  /** 逐字时间轴；缺失表示普通整行同步歌词 */
  words?: FloatingLyricWord[]
}

/** 悬浮窗样式：纯文字，仅字号与颜色可配置 */
export interface FloatingLyricsStyle {
  /** 字号（px） */
  fontSizePx: number
  /** 文字颜色（#rrggbb） */
  textColor: string
}

interface AndroidFloatingLyricsBridge {
  canDrawOverlay(): boolean
  requestPermission(): void
  isVisible(): boolean
  show(): void
  hide(): void
  setLyrics(json: string): void
  setPlayback(positionMs: number, playing: boolean): void
  setStyle(json: string): void
  /** 新增：曲目总时长（毫秒），供 Layer 3 纯静态歌词降级用 */
  setTrackDuration(durationMs: number): void
}

function bridge(): AndroidFloatingLyricsBridge | null {
  if (typeof window === 'undefined') return null
  const b = (window as unknown as { AndroidFloatingLyrics?: AndroidFloatingLyricsBridge })
    .AndroidFloatingLyrics
  return b ?? null
}

export const androidFloatingLyrics = {
  /** 当前构建是否提供原生悬浮窗（Android Tauri 为 true） */
  available(): boolean {
    return bridge() !== null
  },
  /** 是否已授予「显示在其他应用上」权限 */
  canDrawOverlay(): boolean {
    return bridge()?.canDrawOverlay() ?? false
  },
  /** 跳转系统设置申请悬浮窗权限 */
  requestPermission(): void {
    bridge()?.requestPermission()
  },
  show(): void {
    bridge()?.show()
  },
  hide(): void {
    bridge()?.hide()
  },
  setLyrics(lines: FloatingLyricsLine[]): void {
    const b = bridge()
    if (!b) return
    try {
      b.setLyrics(JSON.stringify(lines))
    } catch (e) {
      console.error('[floating-lyrics] setLyrics failed:', e)
    }
  },
  setPlayback(positionMs: number, playing: boolean): void {
    bridge()?.setPlayback(Math.max(0, Math.round(positionMs)), playing)
  },
  setStyle(style: FloatingLyricsStyle): void {
    const b = bridge()
    if (!b) return
    try {
      b.setStyle(JSON.stringify(style))
    } catch (e) {
      console.error('[floating-lyrics] setStyle failed:', e)
    }
  },
  setTrackDuration(durationMs: number): void {
    bridge()?.setTrackDuration(Math.max(0, Math.round(durationMs)))
  },
}
