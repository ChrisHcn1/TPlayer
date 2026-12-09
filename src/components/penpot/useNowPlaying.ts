/**
 * Penpot 外壳·当前播放曲目视图模型
 *
 * 播放条 / 队列浮层 / 全屏歌词页三处共用同一套「当前曲目」派生状态：
 * 封面（useTrackCover 两级缓存）、音质徽标（classifyQuality，与 PlayerBar 同源逻辑）。
 * 只做只读派生，不持有可变状态；传输动作仍由各组件直接调用 player store。
 */
import { computed } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useSettingsStore } from '../../stores/settings'
import { useTrackCover } from '../../composables/useTrackCover'
import {
  classifyQuality,
  qualityChainDescKey,
  QUALITY_LEVELS,
  type AudioQualityLevel,
} from '../../services/audio-quality'
import { t } from '../../i18n'

export function useNowPlaying() {
  const playerStore = usePlayerStore()
  const libraryStore = useLibraryStore()
  const settingsStore = useSettingsStore()
  const { snapshot, inflightTransport } = storeToRefs(playerStore)
  const { coverUrl } = useTrackCover(() => snapshot.value.trackId)

  const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
  const hasTrack = computed(() => Boolean(track.value))
  /** 是否允许走带/寻址：以播放器快照为准，曲库未收录的网络/临时曲目也应可控制。 */
  const canControl = computed(() => Boolean(snapshot.value.trackId))
  const canSeek = computed(() => canControl.value && snapshot.value.durationMs > 0)
  const durationMs = computed(() => snapshot.value.durationMs)
  const isPlaying = computed(() => snapshot.value.status === 'playing')
  const isLoading = computed(() => snapshot.value.status === 'loading')

  /** 音质徽标等级：受「显示音质标识」开关控制，standard / 未识别不显示（与 PlayerBar 同源） */
  const quality = computed<AudioQualityLevel | null>(() => {
    if (!settingsStore.showAudioQuality || !track.value) return null
    const q = classifyQuality(track.value)
    return q && q !== 'standard' ? q : null
  })

  /** 徽标悬停说明：等级描述 + 实际处理链 */
  const qualityTitle = computed(() => {
    if (!quality.value || !track.value) return ''
    const desc = t(QUALITY_LEVELS[quality.value].descKey)
    const chain = t(`chain.path.${qualityChainDescKey(track.value)}`)
    return `${desc} · ${chain}`
  })

  /** DSD 徽章直接标注采样率（如 "DSD 2.8MHz"）：高解析是 TPlayer 的旗舰信号 */
  const qualityLabel = computed(() => {
    if (quality.value !== 'dsd' || !track.value) return undefined
    const rate = track.value.sacdDsdRate ?? track.value.sampleRate ?? 0
    if (rate >= 1_000_000) return `DSD ${(rate / 1_000_000).toFixed(1)}MHz`
    if (rate >= 1000) return `DSD ${Math.round(rate / 1000)}kHz`
    return undefined
  })

  return {
    playerStore,
    snapshot,
    inflightTransport,
    coverUrl,
    track,
    hasTrack,
    canControl,
    canSeek,
    durationMs,
    isPlaying,
    isLoading,
    quality,
    qualityTitle,
    qualityLabel,
  }
}
