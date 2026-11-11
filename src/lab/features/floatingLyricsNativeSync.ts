/**
 * Android 原生悬浮歌词数据同步
 *
 * 把前端播放状态（歌词 / 播放进度 / 外观配置）实时推送给原生悬浮窗：
 *  - 歌词与曲目变化 → setLyrics
 *  - 播放/暂停、seek → setPlayback
 *  - 外观配置变化 → setStyle
 *  - 低频率（1s）推送一次播放进度，作为「漂移校正」：原生悬浮窗自身用墙钟推算进度，
 *    即使应用退到后台 WebView 被冻结也能持续高亮当前行，回到前台后再校正。
 *
 * 仅原生模式下启用（由 App.vue 在 Android 构建调用）；其余平台为 no-op。
 */
import { onUnmounted, watch } from 'vue'

import { usePlayerStore } from '../../stores/player'
import { useLyricsStore } from '../../stores/lyrics'
import { useFloatingLyrics } from './floating-lyrics'
import { useFloatingLyricsSettings } from '../../stores/floatingLyricsSettings'
import { isAndroid } from '../../utils/platform'
import { androidFloatingLyrics } from '../../native/floatingLyrics'

export function useAndroidFloatingLyricsSync(): void {
  if (!isAndroid()) return

  const playerStore = usePlayerStore()
  const lyricsStore = useLyricsStore()
  const fl = useFloatingLyrics()
  const settings = useFloatingLyricsSettings()

  let intervalId: number | null = null

  function pushLyrics(): void {
    const l = lyricsStore.lyrics
    const lines = l
      ? l.lines.map((line) => ({
          timeMs: Math.round(line.timeMs ?? 0),
          text: line.text ?? '',
        }))
      : []
    androidFloatingLyrics.setLyrics(lines)
  }

  function pushPlayback(): void {
    const snap = playerStore.snapshot
    androidFloatingLyrics.setPlayback(Math.max(0, snap.positionMs | 0), snap.status === 'playing')
  }

  function pushStyle(): void {
    androidFloatingLyrics.setStyle({
      fontSizePx: settings.fontSize,
      opacity: settings.opacity,
      textColor: settings.textColor,
      bgColor: settings.bgColor,
      widthDp: settings.width,
    })
  }

  function startDriftCorrection(): void {
    if (intervalId === null) {
      intervalId = window.setInterval(pushPlayback, 1000)
    }
  }
  function stopDriftCorrection(): void {
    if (intervalId !== null) {
      window.clearInterval(intervalId)
      intervalId = null
    }
  }

  watch(
    () => fl.overlayVisible.value,
    (visible) => {
      if (visible) {
        pushStyle()
        pushLyrics()
        pushPlayback()
        startDriftCorrection()
      } else {
        stopDriftCorrection()
      }
    },
    { immediate: true },
  )

  watch(
    () => lyricsStore.lyrics,
    () => {
      if (fl.overlayVisible.value) pushLyrics()
    },
  )
  watch(
    () => playerStore.snapshot.trackId,
    () => {
      if (fl.overlayVisible.value) pushLyrics()
    },
  )
  watch(
    () => playerStore.snapshot.status,
    () => {
      if (fl.overlayVisible.value) pushPlayback()
    },
  )
  watch(
    () => [
      settings.fontSize,
      settings.opacity,
      settings.textColor,
      settings.bgColor,
      settings.width,
    ],
    () => {
      if (fl.overlayVisible.value) pushStyle()
    },
  )

  onUnmounted(stopDriftCorrection)
}
