<script setup lang="ts">
/**
 * 播放甲板（Deck）—— 琥珀金外壳·AmberShell 的右侧 340px 交互中心
 *
 * 交互模型照专业音频机控制台重做，取代底部播放条：
 *  - 方形大封面 + 大字号曲名 / 歌手 + 音质徽标（AudioQualityBadge，与播放条同源判定）；
 *  - 播放控制仅两行：第 1 行＝当前时间 + 金色进度条 + 剩余时间；
 *    第 2 行＝左（模式 / 静音）、中（走带：上一曲 / 大播放键 / 下一曲）、右（音量滑条 + 百分比）；
 *  - 播放模式（cycleMode 轮换）+ 静音 + 横向音量滑条（useVolumeSlider 节流提交）；
 *  - 甲板内下部「歌词 / 队列」两页签直接内嵌，不再藏在弹层里。
 * 状态只读消费 player snapshot，动作经 player store，与 PlayerBar / RightPanel 一致。
 */
import { computed, ref } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useSettingsStore } from '../../stores/settings'
import AudioQualityBadge from '../common/AudioQualityBadge.vue'
import {
  classifyQuality,
  qualityChainDescKey,
  QUALITY_LEVELS,
  type AudioQualityLevel,
} from '../../services/audio-quality'
import { useVolumeSlider } from '../../composables/useVolumeSlider'
import { useTrackCover } from '../../composables/useTrackCover'
import { formatMs, progressRatio } from '../../utils/format'
import { t } from '../../i18n'
import type { PlayMode } from '../../types'
import Icon from '../common/Icon.vue'
import AmberHSlider from './AmberHSlider.vue'
import AmberDeckLyrics from './AmberDeckLyrics.vue'
import AmberDeckQueue from './AmberDeckQueue.vue'
import defaultCover from '../../assets/default-cover.svg'

/** 播放模式图标与文案（与 PlayerBar 同一映射） */
const MODE_META: Record<PlayMode, { icon: string; labelKey: string }> = {
  order: { icon: 'list-order', labelKey: 'player.modeOrder' },
  'repeat-all': { icon: 'repeat', labelKey: 'player.modeRepeatAll' },
  'repeat-one': { icon: 'repeat-one', labelKey: 'player.modeRepeatOne' },
  shuffle: { icon: 'shuffle', labelKey: 'player.modeShuffle' },
}

const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const settingsStore = useSettingsStore()
const { snapshot, inflightTransport } = storeToRefs(playerStore)
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const hasTrack = computed(() => Boolean(track.value))
/** 走带/寻址以播放器快照为准：曲库未收录的网络/临时曲目也应可控制。 */
const durationMs = computed(() => snapshot.value.durationMs)
const canControl = computed(() => Boolean(snapshot.value.trackId))
const canSeek = computed(() => canControl.value && durationMs.value > 0)
const isPlaying = computed(() => snapshot.value.status === 'playing')
const isLoading = computed(() => snapshot.value.status === 'loading')

/* ---- 进度：拖拽预览 + 松手提交 seek ---- */
const dragRatio = ref<number | null>(null)
const shownRatio = computed(() =>
  dragRatio.value !== null
    ? dragRatio.value
    : progressRatio(snapshot.value.positionMs, durationMs.value),
)
/** 拖拽期间跟随手指的预览位置，其余时刻取快照位置 */
const shownPositionMs = computed(() =>
  dragRatio.value !== null ? Math.round(dragRatio.value * durationMs.value) : snapshot.value.positionMs,
)
const currentText = computed(() => formatMs(shownPositionMs.value))
const remainingText = computed(() =>
  formatMs(Math.max(0, durationMs.value - shownPositionMs.value)),
)

function onProgressDrag(ratio: number): void {
  dragRatio.value = ratio
}

function onProgressCommit(ratio: number): void {
  dragRatio.value = null
  if (durationMs.value <= 0) return
  void playerStore.seek(Math.round(ratio * durationMs.value))
}

function onProgressCancel(): void {
  dragRatio.value = null
}

/* ---- 音质徽标（与 PlayerBar 同源：classifyQuality + 处理链说明） ---- */
const quality = computed<AudioQualityLevel | null>(() => {
  if (!settingsStore.showAudioQuality || !track.value) return null
  const q = classifyQuality(track.value)
  return q && q !== 'standard' ? q : null
})
const qualityTitle = computed(() => {
  if (!quality.value || !track.value) return ''
  const desc = t(QUALITY_LEVELS[quality.value].descKey)
  const chain = t(`chain.path.${qualityChainDescKey(track.value)}`)
  return `${desc} · ${chain}`
})
/** DSD 徽章直接标注采样率（如 "DSD 2.8MHz"） */
const qualityLabel = computed(() => {
  if (quality.value !== 'dsd' || !track.value) return undefined
  const rate = track.value.sacdDsdRate ?? track.value.sampleRate ?? 0
  if (rate >= 1_000_000) return `DSD ${(rate / 1_000_000).toFixed(1)}MHz`
  if (rate >= 1000) return `DSD ${Math.round(rate / 1000)}kHz`
  return undefined
})

/* ---- 播放模式 ---- */
const modeMeta = computed(() => MODE_META[snapshot.value.mode] ?? MODE_META.order)
const modeLabel = computed(() => t(modeMeta.value.labelKey))

/* ---- 走带 ---- */
function onToggle(): void {
  if (!canControl.value) return
  void playerStore.toggle()
}

/* ---- 音量：横向滑条（useVolumeSlider 本地预览 + trailing 节流提交） ---- */
const volumeForSlider = computed(() => snapshot.value.volume)
const { preview: volumePreview, onInput: onVolumeInput, onChange: onVolumeChange } = useVolumeSlider({
  volume: volumeForSlider,
  commit: (value) => playerStore.setVolume(value),
  onUnmute: () => {
    if (snapshot.value.muted) void playerStore.setMuted(false)
  },
})
const volumePercent = computed(() => Math.round((snapshot.value.muted ? 0 : volumePreview.value) * 100))
const volumeIcon = computed(() => (volumePreview.value < 0.5 ? 'volume-low' : 'volume-high'))

function toggleMute(): void {
  void playerStore.setMuted(!snapshot.value.muted)
}

/* ---- 甲板内嵌页签：歌词 / 队列 ---- */
type DeckTab = 'lyrics' | 'queue'
const deckTab = ref<DeckTab>('lyrics')
</script>

<template>
  <aside class="amber-deck" :aria-label="t('player.nowPlaying')">
    <!-- 方形大封面：整条封面链（内嵌/边车/在线）未命中时回落内置默认封面 -->
    <div class="amber-deck__cover">
      <img
        v-if="hasTrack"
        class="amber-deck__cover-img"
        :src="coverUrl ?? defaultCover"
        :alt="track?.title ?? ''"
        draggable="false"
      />
      <Icon v-else name="disc" :size="44" />
    </div>

    <!-- 大字号曲名 / 歌手 + 音质徽标 -->
    <div class="amber-deck__meta">
      <p class="amber-deck__title" :class="{ 'amber-deck__title--idle': !hasTrack }">
        <span v-if="track" class="amber-deck__artist">{{ track.artists.join(' / ') }}</span>
        <span v-if="track" class="amber-deck__sep" aria-hidden="true">—</span>
        {{ track ? track.title : t('player.idle') }}
      </p>
      <div v-if="quality" class="amber-deck__badges">
        <AudioQualityBadge :level="quality" :label="qualityLabel" :title="qualityTitle" />
      </div>
    </div>

    <!-- 进度（第 1 行）：当前时间 + 金色进度条 + 剩余时间 -->
    <div class="amber-deck__progress">
      <span class="amber-deck__time u-tabular">{{ currentText }}</span>
      <div class="amber-deck__progress-slider">
        <AmberHSlider
          :ratio="shownRatio"
          :disabled="!canSeek"
          :ariaLabel="t('player.progress')"
          @drag="onProgressDrag"
          @commit="onProgressCommit"
          @cancel="onProgressCancel"
        />
      </div>
      <span class="amber-deck__time amber-deck__time--remaining u-tabular">-{{ remainingText }}</span>
    </div>

    <!-- 控制行（第 2 行）：左＝模式/静音，中＝走带，右＝音量；走带严格居中 -->
    <div class="amber-deck__controls">
      <!-- 左：播放模式 + 静音（静音键图标兼作音量档位指示） -->
      <div class="amber-deck__ctl-side">
        <button
          type="button"
          class="amber-deck__tbtn amber-deck__tbtn--aux"
          :aria-label="modeLabel"
          :title="t('player.playMode')"
          @click="playerStore.cycleMode()"
        >
          <Icon :name="modeMeta.icon" :size="15" />
        </button>
        <button
          type="button"
          class="amber-deck__tbtn amber-deck__tbtn--aux"
          :aria-label="snapshot.muted ? t('player.unmute') : t('player.mute')"
          :title="snapshot.muted ? t('player.unmuteHint') : t('player.muteHint')"
          @click="toggleMute"
        >
          <Icon :name="snapshot.muted ? 'volume-mute' : volumeIcon" :size="15" />
        </button>
      </div>

      <!-- 中：走带控制：上一曲 / 大播放键 / 下一曲（在途时 disabled） -->
      <div class="amber-deck__transport">
        <button
          type="button"
          class="amber-deck__tbtn"
          :aria-label="t('common.previous')"
          :title="t('common.previous')"
          :disabled="!canControl || inflightTransport"
          @click="playerStore.previous()"
        >
          <Icon name="previous" :size="22" />
        </button>
        <button
          type="button"
          class="amber-deck__play"
          :aria-label="isPlaying ? t('common.pause') : t('common.play')"
          :disabled="(!canControl && !isLoading) || inflightTransport"
          @click="onToggle"
        >
          <Icon v-if="isLoading" name="loader" :size="24" spin />
          <Icon v-else :name="isPlaying ? 'pause' : 'play'" :size="24" />
        </button>
        <button
          type="button"
          class="amber-deck__tbtn"
          :aria-label="t('common.next')"
          :title="t('common.next')"
          :disabled="!canControl || inflightTransport"
          @click="playerStore.next()"
        >
          <Icon name="next" :size="22" />
        </button>
      </div>

      <!-- 右：横向音量滑条 + 百分比 -->
      <div class="amber-deck__ctl-side amber-deck__ctl-side--end">
        <input
          class="amber-deck__volume u-scroll"
          type="range"
          min="0"
          max="100"
          step="1"
          :value="volumePercent"
          :style="{ '--value': `${volumePercent}%` }"
          :aria-label="t('player.volume')"
          :title="`${volumePercent}%`"
          @input="onVolumeInput"
          @change="onVolumeChange"
        />
        <span class="amber-deck__volume-value u-tabular">{{ volumePercent }}</span>
      </div>
    </div>

    <!-- 内容页签（歌词 / 队列）：属于内容区导航，不再占用播放控制行 -->
    <div class="amber-deck__tabs" role="tablist" :aria-label="t('nav.panel-label')">
      <button
        type="button"
        class="amber-deck__tab"
        role="tab"
        :class="{ 'amber-deck__tab--active': deckTab === 'lyrics' }"
        :aria-selected="deckTab === 'lyrics'"
        @click="deckTab = 'lyrics'"
      >
        {{ t('nav.panel-lyrics') }}
      </button>
      <button
        type="button"
        class="amber-deck__tab"
        role="tab"
        :class="{ 'amber-deck__tab--active': deckTab === 'queue' }"
        :aria-selected="deckTab === 'queue'"
        @click="deckTab = 'queue'"
      >
        {{ t('nav.panel-queue') }}
      </button>
    </div>

    <div class="amber-deck__tabbody" role="tabpanel">
      <AmberDeckLyrics v-if="deckTab === 'lyrics'" />
      <AmberDeckQueue v-else />
    </div>
  </aside>
</template>

<style scoped>
.amber-deck {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
  height: 100%;
  min-width: 0;
  min-height: 0;
  padding: var(--space-4);
  background-color: var(--color-bg-sidebar);
  border-left: 1px solid var(--color-border-subtle);
  overflow: hidden;
}

/* ---- 方形大封面 ---- */
.amber-deck__cover {
  flex: 0 0 auto;
  width: 100%;
  aspect-ratio: 1 / 1;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  color: var(--color-text-tertiary);
  background: var(--color-cover-placeholder);
  border-radius: var(--radius-lg);
}

.amber-deck__cover-img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

/* ---- 曲目信息 ---- */
.amber-deck__meta {
  flex: 0 0 auto;
  min-width: 0;
}

.amber-deck__title {
  margin: 0;
  overflow: hidden;
  font-size: var(--font-size-md);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.amber-deck__title--idle {
  color: var(--color-text-tertiary);
  font-weight: var(--font-weight-regular);
}

.amber-deck__artist {
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}

.amber-deck__sep {
  margin: 0 4px;
  color: var(--color-text-tertiary);
}

.amber-deck__badges {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  margin-top: var(--space-1);
}

/* ---- 进度行：当前时间 + 滑条 + 剩余时间（单行） ---- */
.amber-deck__progress {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.amber-deck__progress-slider {
  flex: 1 1 auto;
  min-width: 0;
}

.amber-deck__time {
  flex: 0 0 auto;
  min-width: 3.2ch;
  font-family: var(--font-family-mono);
  font-size: var(--font-size-xs);
  color: var(--color-text-primary);
  white-space: nowrap;
}

.amber-deck__time--remaining {
  color: var(--color-text-tertiary);
  text-align: right;
}

/* ---- 控制行：左＝模式/静音，中＝走带，右＝音量（同一行） ---- */
.amber-deck__controls {
  flex: 0 0 auto;
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

/* 控制行左右两翼：滑条需要比图标更宽的可用空间 */
.amber-deck__ctl-side {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  min-width: 0;
}

.amber-deck__ctl-side--end {
  justify-content: flex-end;
  gap: var(--space-2);
}

/* ---- 走带 ---- */
.amber-deck__transport {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--space-1);
}

.amber-deck__tbtn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 36px;
  height: 36px;
  color: var(--color-text-secondary);
  background: transparent;
  border: none;
  border-radius: var(--radius-full);
  cursor: pointer;
  transition: var(--transition-colors);
}

.amber-deck__tbtn:hover:not(:disabled) {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.amber-deck__tbtn:disabled {
  color: var(--color-text-disabled);
  cursor: default;
}

.amber-deck__tbtn:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}

.amber-deck__play {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 48px;
  height: 48px;
  color: var(--color-on-brand);
  background-color: var(--color-brand-solid);
  border: none;
  border-radius: var(--radius-full);
  cursor: pointer;
  transition: var(--transition-colors);
}

.amber-deck__play:hover:not(:disabled) {
  background-color: var(--color-brand-hover);
}

.amber-deck__play:disabled {
  color: var(--color-text-disabled);
  background-color: var(--color-bg-hover);
  cursor: default;
}

.amber-deck__play:focus-visible {
  outline: none;
  box-shadow: 0 0 0 3px var(--color-focus-ring);
}

.amber-deck__tbtn--aux {
  flex: 0 0 auto;
  width: 28px;
  height: 28px;
}

/* 甲板风格横向音量滑条：原生 range + 渐变填充（与 VolumeControl 同做法） */
.amber-deck__volume {
  flex: 1 1 auto;
  min-width: 32px;
  height: 20px;
  margin: 0;
  appearance: none;
  -webkit-appearance: none;
  background: transparent;
  cursor: pointer;
}

.amber-deck__volume::-webkit-slider-runnable-track {
  height: 4px;
  border-radius: var(--radius-full);
  background: linear-gradient(
    to right,
    var(--color-brand) 0%,
    var(--color-brand) var(--value, 50%),
    var(--color-bg-hover) var(--value, 50%),
    var(--color-bg-hover) 100%
  );
}

.amber-deck__volume::-webkit-slider-thumb {
  width: 12px;
  height: 12px;
  margin-top: -4px;
  appearance: none;
  -webkit-appearance: none;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}

.amber-deck__volume::-moz-range-track {
  height: 4px;
  border-radius: var(--radius-full);
  background-color: var(--color-bg-hover);
}

.amber-deck__volume::-moz-range-progress {
  height: 4px;
  border-radius: var(--radius-full);
  background-color: var(--color-brand);
}

.amber-deck__volume::-moz-range-thumb {
  width: 12px;
  height: 12px;
  border: none;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}

.amber-deck__volume-value {
  flex: 0 0 auto;
  min-width: 2.5ch;
  font-size: var(--font-size-2xs, 10px);
  color: var(--color-text-secondary);
  text-align: right;
}

/* ---- 内容页签（歌词 / 队列）：内容区导航，不计入播放控制行 ---- */
.amber-deck__tabs {
  flex: 0 0 auto;
  display: flex;
  gap: var(--space-1);
}

.amber-deck__tab {
  flex: 1 1 0;
  height: 28px;
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-tertiary);
  background: transparent;
  border: none;
  border-radius: var(--radius-full);
  cursor: pointer;
  transition: var(--transition-colors);
}

.amber-deck__tab:hover {
  color: var(--color-text-secondary);
  background-color: var(--color-bg-hover);
}

/* 激活页签金色胶囊（琥珀金界面开启时 --color-bg-selected 即淡金） */
.amber-deck__tab--active {
  color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.amber-deck__tab:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}

.amber-deck__tabbody {
  flex: 1 1 auto;
  min-height: 0;
}
</style>
