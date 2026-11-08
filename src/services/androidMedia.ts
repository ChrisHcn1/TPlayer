/**
 * 把当前曲目与播放状态推送给 Android 原生 MediaSession。
 *
 * 前端通过 `window.AndroidMediaBridge`（由 MainActivity 经 addJavascriptInterface 注入）
 * 调用原生方法，刷新蓝牙耳机 / 系统锁屏显示的歌名、艺术家与控制状态。
 * 非 Android 平台或桥尚未注入时静默跳过，不影响其它平台。
 */
import { usePlayerStore } from '../stores/player'
import { useLibraryStore } from '../stores/library'

interface MediaBridge {
  updateMetadata: (title: string, artist: string) => void
  updatePlayback: (playing: boolean) => void
  updateLyric?: (line: string) => void
  updateProgress?: (positionMs: number, durationMs: number) => void
  stopForegroundPlayback?: () => void
}

const bridge = (): MediaBridge | undefined =>
  (window as unknown as { AndroidMediaBridge?: MediaBridge }).AndroidMediaBridge

/** 进度基准推送节流：系统按 playbackSpeed 自行外推，无需高频 IPC */
const PROGRESS_SYNC_INTERVAL_MS = 1000
let lastProgressSyncAt = 0

export function syncAndroidMedia(): void {
  const native = bridge()
  if (!native) return
  const player = usePlayerStore()
  const playing = player.snapshot.status === 'playing'
  native.updatePlayback(playing)
  const id = player.snapshot.trackId
  if (!id) {
    // 无曲目时结束前台服务，避免后台常驻耗电
    native.stopForegroundPlayback?.()
    return
  }
  const track = useLibraryStore().getTrack(id)
  if (!track) return
  native.updateMetadata(track.title ?? '', (track.artists ?? []).join(' / '))
  native.updateProgress?.(player.snapshot.positionMs, (track.duration ?? 0) * 1000)
  lastProgressSyncAt = Date.now()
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
  if (!force && now - lastProgressSyncAt < PROGRESS_SYNC_INTERVAL_MS) return
  lastProgressSyncAt = now
  const player = usePlayerStore()
  const id = player.snapshot.trackId
  if (!id) return
  const track = useLibraryStore().getTrack(id)
  native.updateProgress(player.snapshot.positionMs, (track?.duration ?? 0) * 1000)
}

/**
 * 把当前歌词行推送到 Android 原生 MediaSession（锁屏 / 通知显示）。
 * 非 Android 平台或桥尚未注入时静默跳过。
 */
export function syncAndroidLyric(line: string): void {
  const native = bridge()
  if (!native?.updateLyric) return
  native.updateLyric(line)
}
