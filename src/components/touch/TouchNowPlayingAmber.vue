<script setup lang="ts">
/**
 * 实验室·琥珀金界面（amber-ui）—— 卡片式全屏播放页
 *
 * 设计语言：专业音频机的琥珀金 + 深灰。与 TouchNowPlaying（全出血封面+叠层歌词）
 * 并列：amber-ui 开启时由 TouchShell 挂载本组件，关闭时挂载原组件，互不影响。
 *
 * 结构：深灰底 + 淡金辉光背景；居中圆角封面卡（双击放大）；标题/艺术家 + 收藏；
 * 音质徽标行（格式 chip 金色 DSD + AudioQualityBadge 采样率徽标）；进度条；
 * 播放控制（金色大播放键）；8 个带文字标签的工具入口；内联工具面板（定时 /
 * 倍速 / AB / 音量 / 信号链）与均衡器浮层复用原实现；歌词 / 队列 / 曲目信息
 * 经 setPanelTab 打开右面板覆盖层。
 *
 * 性能约束（车机弱 GPU，与 TouchNowPlaying 同款）：封面 / 辉光背景 /
 * 合成层 translateZ(0)；歌词不在本页内联渲染（由右面板承载）；
 * 进度刷新只触发合成层重绘。
 */
import { computed, onUnmounted, ref } from 'vue'
import { storeToRefs } from 'pinia'
import { useRouter } from 'vue-router'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useSettingsStore } from '../../stores/settings'
import { useLayout } from '../../composables/useLayout'
import { useTheme } from '../../composables/useTheme'
import { useTrackCover } from '../../composables/useTrackCover'
import { useVolumeSlider } from '../../composables/useVolumeSlider'
import { classifyQuality, qualityChainDescKey, QUALITY_LEVELS, type AudioQualityLevel } from '../../services/audio-quality'
import { formatLabel, isDsdTrack, dsdRateLabel } from '../../composables/useFormatChip'
import type { PlayMode } from '../../types'
import { t } from '../../i18n'
import { BACK_PRIORITY, registerBackHandler } from '../../services/androidBack'
import Icon from '../common/Icon.vue'
import ProgressBar from '../player/ProgressBar.vue'
import EqPanel from '../player/EqPanel.vue'
import SignalChainPanel from '../player/SignalChainPanel.vue'
import AudioQualityBadge from '../common/AudioQualityBadge.vue'
import defaultCover from '../../assets/default-cover.svg'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ (e: 'close'): void }>()

const router = useRouter()
const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const settingsStore = useSettingsStore()
const { snapshot, sleepTimer } = storeToRefs(playerStore)
const { setPanelTab, openNowPlaying } = useLayout()
const { toggleTheme } = useTheme()
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)

const eqOpen = ref(false)
/** 展开中的工具区：null = 收起 */
const tool = ref<'sleep' | 'rate' | 'volume' | 'signal' | 'ab' | null>(null)

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const hasTrack = computed(() => Boolean(track.value))
const isPlaying = computed(() => snapshot.value.status === 'playing')
const isFavorite = computed(() =>
  snapshot.value.trackId ? libraryStore.isFavorite(snapshot.value.trackId) : false,
)

/* 音质徽标行：格式 chip（DSD 金色）+ 等级徽标（DSD 直接标注采样率） */
const formatText = computed(() => (track.value ? formatLabel(track.value) : ''))
const isDsd = computed(() => (track.value ? isDsdTrack(track.value) : false))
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
const qualityLabel = computed(() => (quality.value === 'dsd' && track.value ? dsdRateLabel(track.value) : undefined))

const MODE_META: Record<PlayMode, { icon: string; labelKey: string }> = {
  order: { icon: 'list-order', labelKey: 'player.modeOrder' },
  'repeat-all': { icon: 'repeat', labelKey: 'player.modeRepeatAll' },
  'repeat-one': { icon: 'repeat-one', labelKey: 'player.modeRepeatOne' },
  shuffle: { icon: 'shuffle', labelKey: 'player.modeShuffle' },
}
const modeMeta = computed(() => MODE_META[snapshot.value.mode] ?? MODE_META.order)

const SLEEP_PRESETS = [15, 30, 45, 60, 90]
const RATE_PRESETS = [0.5, 0.75, 1, 1.25, 1.5, 2]

function toggleTool(next: 'sleep' | 'rate' | 'volume' | 'signal' | 'ab'): void {
  tool.value = tool.value === next ? null : next
}

/**
 * 返回键：页内展开区（均衡器 / 工具面板）先收起；
 * 全屏页本身的关闭由 TouchShell 的 shellOverlay 层处理。
 */
const disposeBackHandler = registerBackHandler(() => {
  if (!props.open) return false
  if (eqOpen.value) {
    eqOpen.value = false
    return true
  }
  if (tool.value !== null) {
    tool.value = null
    return true
  }
  return false
}, BACK_PRIORITY.innerOverlay)
onUnmounted(disposeBackHandler)

// AB 循环输入（秒）；设置时把当前位置作为默认值 A，B 默认 +30s
const abA = ref(0)
const abB = ref(30)
function openAbPanel(): void {
  if (tool.value !== 'ab') {
    abA.value = Math.floor(snapshot.value.positionMs / 1000)
    abB.value = Math.min(Math.floor(snapshot.value.durationMs / 1000), abA.value + 30)
  }
  toggleTool('ab')
}
async function applyAb(): Promise<void> {
  const a = Number(abA.value)
  const b = Number(abB.value)
  if (!Number.isFinite(a) || !Number.isFinite(b) || a < 0 || b <= a) return
  await playerStore.setAbLoop({ aMs: Math.round(a * 1000), bMs: Math.round(b * 1000) })
  tool.value = null
}
async function clearAb(): Promise<void> {
  await playerStore.setAbLoop(null)
  tool.value = null
}

function formatRate(rate: number): string {
  return `${rate.toFixed(rate === Math.round(rate) ? 1 : 2).replace(/\.?0+$/, '')}x`
}

const volumeForSlider = computed(() => snapshot.value.volume)
const { preview: volumePreview, onInput: onVolumeInput, onChange: onVolumeChange } = useVolumeSlider({
  volume: volumeForSlider,
  commit: (value) => playerStore.setVolume(value),
  onUnmute: () => {
    if (snapshot.value.muted) void playerStore.setMuted(false)
  },
})
const volumePercent = computed(() => Math.round((snapshot.value.muted ? 0 : volumePreview.value) * 100))

/** 与 TouchNowPlaying.goAlbum / goArtist 同一套路由语义 */
function goAlbum(): void {
  const id = track.value?.albumId
  if (!id) return
  emit('close')
  if (
    libraryStore.cueAlbums.some((album) => album.id === id) ||
    libraryStore.sacdAlbums.some((album) => album.id === id)
  ) {
    void router.push(`/cue/${id}`)
  } else {
    void router.push(`/albums/${id}`)
  }
}

function goArtist(): void {
  const artist = track.value?.artists[0]
  if (!artist) return
  emit('close')
  void router.push(`/artists/${encodeURIComponent(artist)}`)
}

/* 触屏手势（与 TouchNowPlaying 一致）：下滑关闭；左右滑切歌；控件上起手不误判 */
let touchStartY = 0
let touchStartX = 0
let touchBlocked = false
function onTouchStart(event: TouchEvent): void {
  touchStartY = event.touches[0]?.clientY ?? 0
  touchStartX = event.touches[0]?.clientX ?? 0
  const target = event.target as HTMLElement | null
  touchBlocked = Boolean(target?.closest('input, button, a, [role="slider"]'))
}
function onTouchEnd(event: TouchEvent): void {
  const endY = event.changedTouches[0]?.clientY ?? 0
  const endX = event.changedTouches[0]?.clientX ?? 0
  const dy = endY - touchStartY
  const dx = endX - touchStartX
  if (touchBlocked) return
  if (dy > 90 && Math.abs(dx) < 60) {
    emit('close')
    return
  }
  if (Math.abs(dx) > 80 && Math.abs(dy) < 60) {
    if (dx < 0) void playerStore.next()
    else void playerStore.previous()
  }
}
</script>

<template>
  <Transition name="touch-npa">
    <section
      v-if="props.open"
      class="touch-npa"
      :aria-label="t('player.nowPlaying')"
      @touchstart.passive="onTouchStart"
      @touchend.passive="onTouchEnd"
    >
      <!-- 深灰底 + 淡金辉光（纯 CSS 渐变，无图片，弱 GPU 不逐帧重绘） -->
      <div class="touch-npa__bg" aria-hidden="true" />

      <header class="touch-npa__top">
        <button type="button" class="touch-npa__icon-btn" :aria-label="t('lab.touchUi.closePlayer')" @click="emit('close')">
          <Icon name="chevron-down" :size="24" />
        </button>
        <button type="button" class="touch-npa__icon-btn" :aria-label="t('lab.touchUi.themeToggle')" @click="toggleTheme()">
          <Icon name="sun" :size="20" />
        </button>
      </header>

      <div class="touch-npa__content">
        <template v-if="hasTrack">
          <!-- 居中圆角封面卡：双击打开放大层 -->
          <div class="touch-npa__cover-wrap">
            <img
              class="touch-npa__cover"
              :src="coverUrl ?? defaultCover"
              alt=""
              decoding="async"
              @dblclick="openNowPlaying()"
            />
          </div>

          <!-- 标题 / 艺术家 + 收藏 -->
          <div class="touch-npa__meta">
            <div class="touch-npa__titles">
              <button type="button" class="touch-npa__title" @click="goAlbum">{{ track?.title }}</button>
              <button type="button" class="touch-npa__artist" @click="goArtist">
                {{ (track?.artists ?? []).join(' / ') || '—' }}
              </button>
            </div>
            <button
              type="button"
              class="touch-npa__icon-btn"
              :class="{ 'touch-npa__icon-btn--fav': isFavorite }"
              :aria-label="isFavorite ? t('player.unfavorite') : t('player.favorite')"
              @click="track && libraryStore.toggleFavorite(track.id)"
            >
              <Icon :name="isFavorite ? 'heart-filled' : 'heart'" :size="24" />
            </button>
          </div>

          <!-- 音质徽标行：金色只出现在这里与当前播放（设计稿核心信号） -->
          <div class="touch-npa__badges">
            <span
              v-if="formatText"
              class="touch-npa__format"
              :class="{ 'touch-npa__format--dsd': isDsd }"
              >{{ formatText }}</span
            >
            <AudioQualityBadge
              v-if="quality"
              :level="quality"
              :label="qualityLabel"
              :title="qualityTitle"
            />
          </div>

          <ProgressBar
            class="touch-npa__progress"
            :position-ms="snapshot.positionMs"
            :duration-ms="snapshot.durationMs"
            @seek="playerStore.seek($event)"
          />

          <div class="touch-npa__transport">
            <button type="button" class="touch-npa__side-btn" :aria-label="t(modeMeta.labelKey)" @click="playerStore.cycleMode()">
              <Icon :name="modeMeta.icon" :size="22" />
            </button>
            <button type="button" class="touch-npa__skip" :aria-label="t('common.previous')" @click="playerStore.previous()">
              <Icon name="previous" :size="34" />
            </button>
            <button
              type="button"
              class="touch-npa__play"
              :aria-label="isPlaying ? t('common.pause') : t('common.play')"
              @click="playerStore.toggle()"
            >
              <Icon :name="isPlaying ? 'pause' : 'play'" :size="36" />
            </button>
            <button type="button" class="touch-npa__skip" :aria-label="t('common.next')" @click="playerStore.next()">
              <Icon name="next" :size="34" />
            </button>
            <button type="button" class="touch-npa__side-btn" :aria-label="t('lab.touchUi.trackInfo')" @click="setPanelTab('info')">
              <Icon name="info" :size="22" />
            </button>
          </div>

          <!-- 带文字标签的工具行：歌词 / 队列 / 定时 / 倍速 / AB / 音量 / 均衡器 / 信号链 -->
          <div class="touch-npa__tools">
            <button type="button" class="touch-npa__tool" @click="setPanelTab('lyrics')">
              <Icon name="captions" :size="20" />
              <span>{{ t('nav.panel-lyrics') }}</span>
            </button>
            <button type="button" class="touch-npa__tool" @click="setPanelTab('queue')">
              <Icon name="queue" :size="20" />
              <span>{{ t('player.queue') }}</span>
            </button>
            <button type="button" class="touch-npa__tool" :class="{ 'touch-npa__tool--on': tool === 'sleep' }" @click="toggleTool('sleep')">
              <Icon name="timer" :size="20" />
              <span>{{ t('player.sleepTimer') }}</span>
            </button>
            <button type="button" class="touch-npa__tool" :class="{ 'touch-npa__tool--on': tool === 'rate' }" @click="toggleTool('rate')">
              <Icon name="arrow-up-down" :size="20" />
              <span>{{ t('player.playbackRate') }}</span>
            </button>
            <button type="button" class="touch-npa__tool" :class="{ 'touch-npa__tool--on': tool === 'ab' }" @click="openAbPanel">
              <Icon name="repeat" :size="20" />
              <span>{{ t('player.abLoop') }}</span>
            </button>
            <button type="button" class="touch-npa__tool" :class="{ 'touch-npa__tool--on': tool === 'volume' }" @click="toggleTool('volume')">
              <Icon :name="snapshot.muted ? 'volume-mute' : 'volume-high'" :size="20" />
              <span>{{ t('player.volume') }}</span>
            </button>
            <button type="button" class="touch-npa__tool" @click="eqOpen = true">
              <Icon name="equalizer" :size="20" />
              <span>{{ t('player.eqNonVolume') }}</span>
            </button>
            <button type="button" class="touch-npa__tool" :class="{ 'touch-npa__tool--on': tool === 'signal' }" @click="toggleTool('signal')">
              <Icon name="info" :size="20" />
              <span>{{ t('chain.shortTitle') }}</span>
            </button>
          </div>

          <!-- 睡眠定时 -->
          <div v-if="tool === 'sleep'" class="touch-npa__inline">
            <div class="touch-npa__chips">
              <button v-for="minutes in SLEEP_PRESETS" :key="minutes" type="button" class="touch-npa__chip" @click="playerStore.setSleepTimer(minutes * 60_000, false)">
                {{ t('player.sleepPreset', { minutes }) }}
              </button>
              <button type="button" class="touch-npa__chip" @click="playerStore.setSleepTimer(0, true)">{{ t('player.sleepAfterTrack') }}</button>
              <button v-if="sleepTimer.active" type="button" class="touch-npa__chip touch-npa__chip--warn" @click="playerStore.cancelSleepTimer()">
                {{ t('player.cancelTimer') }}
              </button>
            </div>
          </div>

          <!-- 倍速 -->
          <div v-else-if="tool === 'rate'" class="touch-npa__inline">
            <div class="touch-npa__chips">
              <button
                v-for="rate in RATE_PRESETS"
                :key="rate"
                type="button"
                class="touch-npa__chip"
                :class="{ 'touch-npa__chip--active': Math.abs(snapshot.rate - rate) < 0.001 }"
                @click="playerStore.setRate(rate)"
              >
                {{ formatRate(rate) }}
              </button>
            </div>
          </div>

          <!-- AB 循环 -->
          <div v-else-if="tool === 'ab'" class="touch-npa__inline">
            <div class="touch-npa__ab">
              <label>
                {{ t('player.abPointA') }}
                <input v-model.number="abA" type="number" min="0" :max="abB - 1" step="1" />
              </label>
              <label>
                {{ t('player.abPointB') }}
                <input v-model.number="abB" type="number" :min="abA + 1" :max="Math.floor(snapshot.durationMs / 1000)" step="1" />
              </label>
              <button type="button" class="touch-npa__chip" @click="applyAb">{{ t('player.abApply') }}</button>
              <button type="button" class="touch-npa__chip touch-npa__chip--warn" @click="clearAb">{{ t('player.abClear') }}</button>
            </div>
          </div>

          <!-- 音量 -->
          <div v-else-if="tool === 'volume'" class="touch-npa__inline touch-npa__inline--volume">
            <div class="touch-npa__volume-track">
              <input
                class="touch-npa__slider"
                type="range"
                min="0"
                max="100"
                :value="volumePercent"
                :style="{ '--value': `${volumePercent}%` }"
                :aria-label="t('player.volume')"
                @input="onVolumeInput"
                @change="onVolumeChange"
              />
            </div>
            <div class="touch-npa__volume-side">
              <button type="button" class="touch-npa__icon-btn" :aria-label="snapshot.muted ? t('player.unmute') : t('player.mute')" @click="playerStore.setMuted(!snapshot.muted)">
                <Icon :name="snapshot.muted ? 'volume-mute' : 'volume-low'" :size="22" />
              </button>
              <span class="touch-npa__slider-value">{{ Math.round(snapshot.volume * 100) }}</span>
            </div>
          </div>

          <!-- 信号链 -->
          <div v-else-if="tool === 'signal'" class="touch-npa__inline touch-npa__inline--signal">
            <SignalChainPanel :show-loudness="true" compact />
          </div>

        </template>

        <div v-else class="touch-npa__empty">
          <Icon name="music-note" :size="48" />
          <p class="touch-npa__empty-title">{{ t('lab.touchUi.nothingPlaying') }}</p>
        </div>
      </div>

      <EqPanel :open="eqOpen" @close="eqOpen = false" />
    </section>
  </Transition>
</template>

<style scoped>
.touch-npa {
  position: fixed;
  inset: 0;
  /* 壳内整屏层：低于全屏接管（驾驶模式）与全局浮层（菜单 / 模态 / Toast） */
  z-index: var(--z-shell-overlay, 100);
  display: flex;
  flex-direction: column;
  padding-top: var(--app-inset-top, 0px);
  padding-bottom: var(--app-inset-bottom, 0px);
  padding-left: var(--app-inset-left, 0px);
  padding-right: var(--app-inset-right, 0px);
  color: var(--color-on-cover, #fff);
  overflow: hidden;
}

/* 深灰底 + 淡金辉光：两层 radial-gradient 独立合成层，进度刷新不连带重绘 */
.touch-npa__bg {
  position: absolute;
  inset: 0;
  z-index: 0;
  transform: translateZ(0);
  background:
    radial-gradient(60% 38% at 18% 0%, var(--amber-glow, rgb(240 178 84 / 10%)), transparent 70%),
    radial-gradient(52% 34% at 86% 10%, var(--amber-glow, rgb(240 178 84 / 10%)), transparent 72%),
    var(--color-bg-base);
}

.touch-npa__top {
  position: relative;
  z-index: 2;
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: space-between;
  height: 56px;
  padding: 0 var(--space-3);
}

.touch-npa__icon-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 44px;
  height: 44px;
  color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
  background: transparent;
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-npa__icon-btn:active {
  background-color: var(--color-cover-chip, rgba(255, 255, 255, 0.12));
}

.touch-npa__icon-btn--fav {
  color: var(--color-brand);
}

.touch-npa__content {
  position: relative;
  z-index: 1;
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
  flex-direction: column;
  padding: var(--space-1) var(--space-5) var(--space-5);
}

/* 居中圆角封面卡 */
.touch-npa__cover-wrap {
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: var(--space-2) 0;
}

.touch-npa__cover {
  width: min(64vw, 38vh, 340px);
  aspect-ratio: 1;
  object-fit: cover;
  border-radius: var(--radius-xl, 20px);
  box-shadow: 0 18px 48px rgb(0 0 0 / 45%);
  /* 独立合成层：进度事件刷新时不连带重绘 */
  transform: translateZ(0);
}

.touch-npa__meta {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: var(--space-3);
  margin-top: var(--space-2);
}

.touch-npa__titles {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.touch-npa__title,
.touch-npa__artist {
  display: block;
  width: 100%;
  padding: 0;
  text-align: left;
  background: transparent;
  border: 0;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--color-on-cover, #fff);
}

.touch-npa__title {
  font-size: 20px;
  font-weight: var(--font-weight-semibold);
}

.touch-npa__artist {
  font-size: var(--font-size-sm);
  color: var(--color-on-cover-dim, rgba(255, 255, 255, 0.72));
}

/* 音质徽标行：DSD 金 chip + 等级徽标 */
.touch-npa__badges {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: var(--space-2);
  margin-top: var(--space-2);
  min-height: 22px;
}

.touch-npa__format {
  flex: 0 0 auto;
  padding: 0 8px;
  font-size: 11px;
  line-height: 20px;
  color: var(--color-text-secondary);
  border: 1px solid var(--color-border-strong);
  border-radius: var(--radius-xs);
}

.touch-npa__format--dsd {
  font-weight: var(--font-weight-medium);
  color: var(--q-dsd-fg, #221a08);
  background: var(--q-dsd-bg, #f0b254);
  border-color: transparent;
}

.touch-npa__progress {
  flex: 0 0 auto;
  margin: var(--space-3) 0 var(--space-1);
}

.touch-npa__transport {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: clamp(10px, 3vw, 22px);
  margin: var(--space-2) 0;
}

.touch-npa__side-btn,
.touch-npa__skip {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 52px;
  height: 52px;
  color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
  background: var(--color-cover-chip, rgba(255, 255, 255, 0.12));
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-npa__side-btn:active,
.touch-npa__skip:active {
  background: var(--color-cover-chip-strong, rgba(255, 255, 255, 0.25));
}

.touch-npa__skip {
  color: var(--color-on-cover, #fff);
  width: 56px;
  height: 56px;
}

/* 金色大播放键：琥珀金界面中「当前播放」的金色锚点 */
.touch-npa__play {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 74px;
  height: 74px;
  color: var(--color-on-brand, #221a08);
  background-color: var(--color-brand-solid, #e09e32);
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
  box-shadow: 0 10px 28px rgb(224 158 50 / 32%);
}

.touch-npa__play:active {
  transform: scale(0.95);
}

/* 窄屏：工具行改为 4 列但缩小间距，避免占满屏幕 */
@media (max-width: 360px) {
  .touch-npa__tools {
    gap: 4px;
    margin-top: var(--space-2);
  }
  .touch-npa__tool {
    min-height: 48px;
    padding: 4px 2px;
  }
}

.touch-npa__tool {
  display: inline-flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 3px;
  min-width: 0;
  min-height: 58px;
  padding: var(--space-1) 0;
  font: inherit;
  font-size: 10px;
  color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
  background-color: var(--color-cover-chip, rgba(255, 255, 255, 0.12));
  border: 1px solid var(--color-cover-chip-border, rgba(255, 255, 255, 0.18));
  border-radius: 14px;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-npa__tool span {
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.touch-npa__tool:active {
  background-color: var(--color-cover-chip-strong, rgba(255, 255, 255, 0.25));
}

.touch-npa__tool--on {
  color: var(--color-brand);
  border-color: var(--color-brand);
  background-color: var(--color-brand-subtle, rgb(240 178 84 / 16%));
}

.touch-npa__inline {
  flex: 0 0 auto;
  margin-top: var(--space-3);
  padding: var(--space-3);
  background-color: rgba(0, 0, 0, 0.32);
  border-radius: var(--radius-md);
}

.touch-npa__inline--volume {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--space-4);
}

.touch-npa__inline--signal {
  background-color: rgba(0, 0, 0, 0.55);
  max-height: 46vh;
  overflow-y: auto;
  scrollbar-width: thin;
}

/* 竖向音量：range 旋转 -90°（与 TouchNowPlaying 同款） */
.touch-npa__volume-track {
  position: relative;
  width: 28px;
  height: 160px;
  flex: 0 0 auto;
}

.touch-npa__slider {
  position: absolute;
  top: 50%;
  left: 50%;
  width: 160px;
  height: 28px;
  margin: 0;
  transform: translate(-50%, -50%) rotate(-90deg);
  appearance: none;
  -webkit-appearance: none;
  background: transparent;
}

.touch-npa__slider::-webkit-slider-runnable-track {
  height: 6px;
  border-radius: var(--radius-full);
  background: linear-gradient(
    to right,
    var(--color-on-cover-soft, rgba(255, 255, 255, 0.86)) 0%,
    var(--color-on-cover-soft, rgba(255, 255, 255, 0.86)) var(--value, 50%),
    var(--color-cover-chip-strong, rgba(255, 255, 255, 0.25)) var(--value, 50%),
    var(--color-cover-chip-strong, rgba(255, 255, 255, 0.25)) 100%
  );
}

.touch-npa__slider::-webkit-slider-thumb {
  width: 20px;
  height: 20px;
  margin-top: -7px;
  appearance: none;
  -webkit-appearance: none;
  background-color: var(--color-brand, var(--color-brand-solid));
  border-radius: var(--radius-full);
}

.touch-npa__slider::-moz-range-track {
  height: 6px;
  border-radius: var(--radius-full);
  background-color: var(--color-cover-chip-strong, rgba(255, 255, 255, 0.25));
}

.touch-npa__slider::-moz-range-progress {
  height: 6px;
  border-radius: var(--radius-full);
  background-color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
}

.touch-npa__slider::-moz-range-thumb {
  width: 20px;
  height: 20px;
  border: none;
  background-color: var(--color-brand, var(--color-brand-solid));
  border-radius: var(--radius-full);
}

.touch-npa__volume-side {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-2);
}

.touch-npa__slider-value {
  flex: 0 0 auto;
  min-width: 28px;
  text-align: center;
  font-size: var(--font-size-xs);
  color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
  font-variant-numeric: tabular-nums;
}

.touch-npa__chips {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2);
}

.touch-npa__chip {
  min-height: 40px;
  padding: 0 var(--space-3);
  font: inherit;
  font-size: var(--font-size-xs);
  color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
  background-color: var(--color-cover-chip, rgba(255, 255, 255, 0.12));
  border: 1px solid var(--color-cover-chip-border, rgba(255, 255, 255, 0.18));
  border-radius: var(--radius-full);
  cursor: pointer;
}

.touch-npa__chip--active {
  color: var(--color-brand);
  border-color: var(--color-brand);
  background-color: var(--color-brand-subtle, rgb(240 178 84 / 16%));
}

.touch-npa__chip--warn {
  color: #ffd7d7;
  border-color: rgba(255, 120, 120, 0.6);
}

.touch-npa__ab {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2);
  width: 100%;
}
.touch-npa__ab label {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  color: var(--color-text-secondary);
  font-size: 0.85em;
}
.touch-npa__ab input {
  width: 4em;
  padding: 2px 4px;
  color: var(--color-text-primary);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
}

.touch-npa__empty {
  position: relative;
  z-index: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
  min-height: 60vh;
  color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
  text-align: center;
}

.touch-npa__empty-title {
  margin: var(--space-2) 0 0;
  font-size: var(--font-size-lg);
}

/* 平板 / 横屏：内容收窄居中 */
@media (min-width: 720px), (orientation: landscape) and (max-height: 520px) {
  .touch-npa__content {
    width: 100%;
    max-width: 680px;
    margin: 0 auto;
  }
}

.touch-npa-enter-active,
.touch-npa-leave-active {
  transition: transform 260ms cubic-bezier(0.2, 0.8, 0.2, 1), opacity 220ms ease;
}

.touch-npa-enter-from,
.touch-npa-leave-to {
  transform: translateY(100%);
  opacity: 0.6;
}

/* 车机 / 触屏：主要控件命中区域不小于 48dp */
@media (pointer: coarse) {
  .touch-npa__tool,
  .touch-npa__icon-btn,
  .touch-npa__side-btn,
  .touch-npa__skip {
    min-width: 48px;
    min-height: 48px;
  }
  .touch-npa__play {
    min-width: 64px;
    min-height: 64px;
  }
}
</style>
