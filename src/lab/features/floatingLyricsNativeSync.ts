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
import { watch } from 'vue'

import { usePlayerStore } from '../../stores/player'
import { useLyricsStore } from '../../stores/lyrics'
import { useFloatingLyrics } from './floating-lyrics'
import { useFloatingLyricsSettings } from '../../stores/floatingLyricsSettings'
import { isAndroid } from '../../utils/platform'
import { toSingleLineLyric } from '../../utils/lyrics'
import { androidFloatingLyrics } from '../../native/floatingLyrics'

export function useAndroidFloatingLyricsSync(): void {
  if (!isAndroid()) return

  const playerStore = usePlayerStore()
  const lyricsStore = useLyricsStore()
  const fl = useFloatingLyrics()
  const settings = useFloatingLyricsSettings()

  /**
   * 歌词加载不能依赖界面外壳：车机（car-ui）外壳与未打开的驾驶模式都不会触发
   * `lyricsStore.load`，悬浮窗就会一直收到空歌词并显示「无歌词」。这里在悬浮窗
   * 开启期间自己按 trackId 加载（store 对「同曲目且已就绪」去重，与外壳并存无害）。
   */
  /**
   * 曲目切换时：先同步 track duration（供 Layer 3 纯静态歌词降级），再加载歌词。
   * duration 从 playerStore.snapshot.durationMs 取（Rust 后端 probe 过的真实时长，
   * 优于曲库元数据 track.duration * 1000 可能不一致）。
   */
  function onTrackChanged(): void {
    const durMs = Math.round(playerStore.snapshot.durationMs | 0)
    androidFloatingLyrics.setTrackDuration(durMs)
    // 曲目切换时重新加载歌词（store 内部对同曲目去重，但曲目变了必须重新 load）
    const id = playerStore.snapshot.trackId
    if (id) void lyricsStore.load(id)
    else {
      lyricsStore.clear()
      androidFloatingLyrics.setLyrics([])
    }
    // 主动推一次 positionMs 归零：避免 Kotlin 端还用上一首旧值
    androidFloatingLyrics.setPlayback(0, playerStore.snapshot.status === 'playing')
  }

  function pushLyrics(): void {
    const l = lyricsStore.lyrics
    // 页面端按 positionMs - offsetMs 命中行（stores/lyrics.ts activeLineIndexAt），
    // 原生端只有裸 positionMs；这里把偏移**烘进时间轴**，两边判定才等价，
    // 否则做过偏移校正的曲目在悬浮窗里会整体错位甚至停行。
    const offset = l?.offsetMs ?? 0
    const lines = l
        ? l.lines.map((line) => ({
          // 少数逐字格式只给词级时间；用它补齐行级时间，避免原生端按非同步歌词处理
          timeMs: Math.round((line.timeMs || line.words?.[0]?.timeMs || 0) + offset),
          text: toSingleLineLyric(line.text),
          translation: toSingleLineLyric(line.translation ?? ''),
          words: (line.words ?? []).map((w) => ({
            timeMs: Math.round((w.timeMs ?? 0) + offset),
            text: toSingleLineLyric(w.text),
          })),
        }))
      : []
    androidFloatingLyrics.setLyrics(lines)
  }

  /**
   * 关键改动：跟随 playback://event 同源推送 position，和主界面 LyricsPanel 同频。
   * 之前用 1s setInterval 做"漂移校正"，Android 悬浮窗中间 900ms 靠墙钟推算 →
   * Doze / WebView 后台冻结 / 车机省电模式下墙钟漂移 → 悬浮歌词停行或错位。
   * 现在 positionMs 每次收到后端增量事件（Rust tick ~20ms 间隔）就立即推给 Kotlin，
   * Kotlin 端完全信任前端推的值，不再自己算墙钟。一套源、一套判定。
   */
  let lastPushedPosMs = -1
  function pushPlayback(): void {
    const snap = playerStore.snapshot
    const pos = Math.max(0, snap.positionMs | 0)
    // 去抖：同一 position 不重复推（暂停时 position 不变，避免无意义 IPC）
    if (pos === lastPushedPosMs && snap.status !== 'playing') return
    lastPushedPosMs = pos
    androidFloatingLyrics.setPlayback(pos, snap.status === 'playing')
  }

  function pushStyle(): void {
    androidFloatingLyrics.setStyle({
      fontSizePx: settings.fontSize,
      textColor: settings.textColor,
    })
  }

  watch(
    () => fl.overlayVisible.value,
    (visible) => {
      if (visible) {
        pushStyle()
        onTrackChanged()  // 包含 setTrackDuration + 歌词加载 + position 归零
        pushLyrics()      // 已就绪歌词立即补推；切歌时旧歌词已被 store 清空，不会串台
        pushPlayback()
      }
      // 隐藏时不清理 watch：store 是全局单例，watch 自动随组件生命周期管理
    },
    { immediate: true },
  )

  // 同源同频！和主界面 LyricsPanel 一样通过 playback://event 驱动 position 更新。
  // 之前 1s interval 的漂移校正在这里被移除——positionMs 每次收到 Rust 后端增量事件
  // （~20ms 间隔）就立即推给 Android Kotlin 端，不再有墙钟漂移窗口。
  watch(
    () => playerStore.snapshot.positionMs,
    () => {
      if (fl.overlayVisible.value) pushPlayback()
    },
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
      if (fl.overlayVisible.value) onTrackChanged()
    },
  )
  // 切歌瞬间 durationMs 可能仍为 0（引擎尚未 probe）；后续补齐后必须再推一次，
  // 否则纯文本歌词在原生悬浮窗只能停首句，和列表歌词/组件不同步。
  watch(
    () => playerStore.snapshot.durationMs,
    (durationMs) => {
      if (fl.overlayVisible.value) androidFloatingLyrics.setTrackDuration(Math.round(durationMs) || 0)
    },
  )
  watch(
    () => playerStore.snapshot.status,
    () => {
      if (fl.overlayVisible.value) pushPlayback()
    },
  )
  watch(
    () => [settings.fontSize, settings.textColor],
    () => {
      if (fl.overlayVisible.value) pushStyle()
    },
  )

  // 不再需要 interval 清理：没有了 setInterval，所有更新都由 store 事件驱动
}
