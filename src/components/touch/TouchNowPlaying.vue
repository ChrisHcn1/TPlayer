<script setup lang="ts">
/**
 * 实验室·触屏界面 —— 全屏播放页
 *
 * 由悬浮迷你播放条点按/上滑展开。把原 PlayerBar 桌面段 + Android 辅助面板
 * 的全部播放能力（进度/切歌/模式/收藏/音量/倍速/睡眠/均衡器/歌词/队列/
 * 曲目信息/封面放大）收进一页大热区布局，所有动作仍经 player store 下发，
 * 不复制业务逻辑。
 *
 * 布局：封面铺满作背景，歌词叠于其上（当前行高亮并居中滚动），标题/进度/
 * 控制按钮/工具行收在底部固定区 —— 与主流音乐 App「封面 + 浮层歌词」一致。
 */
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'
import { useRouter } from 'vue-router'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLyricsStore } from '../../stores/lyrics'
import { useLayout } from '../../composables/useLayout'
import { useTheme } from '../../composables/useTheme'
import { useTrackCover } from '../../composables/useTrackCover'
import { useVolumeSlider } from '../../composables/useVolumeSlider'
import { useAppVisibility } from '../../composables/useAppVisibility'
import type { PlayMode } from '../../types'
import { t } from '../../i18n'
import { BACK_PRIORITY, registerBackHandler } from '../../services/androidBack'
import Icon from '../common/Icon.vue'
import ProgressBar from '../player/ProgressBar.vue'
import EqPanel from '../player/EqPanel.vue'
import SignalChainPanel from '../player/SignalChainPanel.vue'
import defaultCover from '../../assets/default-cover.svg'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ (e: 'close'): void }>()

const router = useRouter()
const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const { snapshot, sleepTimer } = storeToRefs(playerStore)
const { setPanelTab, openNowPlaying } = useLayout()
const { toggleTheme } = useTheme()
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)
const appVisibility = useAppVisibility()

/* 页面内同步歌词：时间轴计算复用 lyricsStore，避免组件内复制一套逻辑 */
const lyricsStore = useLyricsStore()
const { lyrics: lyricsData, status: lyricsStatus } = storeToRefs(lyricsStore)
const lyricsListRef = ref<HTMLElement | null>(null)
const lyricLineRefs = ref<HTMLElement[]>([])

const activeLyricIndex = computed(() =>
  lyricsStore.currentLineIndexAt(snapshot.value.positionMs, snapshot.value.durationMs),
)

function setLyricLineRef(el: Element | null, index: number): void {
  if (el) lyricLineRefs.value[index] = el as HTMLElement
}

function seekToLyricLine(timeMs: number): void {
  if (!lyricsData.value?.synced) return
  void playerStore.seek(timeMs + lyricsData.value.offsetMs)
}

/* 仅全屏页打开时加载歌词，关闭后不后台常驻刷新，避免额外耗电 */
watch(
  () => [props.open, snapshot.value.trackId] as const,
  ([open, trackId]) => {
    if (!open) return
    lyricLineRefs.value = []
    if (lyricsListRef.value) lyricsListRef.value.scrollTop = 0
    if (trackId) void lyricsStore.load(trackId)
  },
  { immediate: true },
)

/* 只滚动歌词容器自身：scrollIntoView 会连带滚动整页，把封面推出视口 */
watch(activeLyricIndex, async (index) => {
  if (
    !props.open ||
    appVisibility.isHidden() ||
    index < 0
  ) {
    return
  }
  await nextTick()
  const container = lyricsListRef.value
  const line = lyricLineRefs.value[index]
  if (!container || !line) return
  const top = line.offsetTop - container.clientHeight / 2 + line.clientHeight / 2
  container.scrollTo({ top: Math.max(0, top), behavior: 'smooth' })
})

const eqOpen = ref(false)
/** 展开中的工具区：null = 收起 */
const tool = ref<'sleep' | 'rate' | 'volume' | 'signal' | 'ab' | null>(null)

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const hasTrack = computed(() => Boolean(track.value))
const isPlaying = computed(() => snapshot.value.status === 'playing')
const isFavorite = computed(() =>
  snapshot.value.trackId ? libraryStore.isFavorite(snapshot.value.trackId) : false,
)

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
 * 返回键：播放页内的展开区（均衡器 / 工具面板）先收起，
 * 全屏页本身的关闭由 TouchShell 处理，这里只在页面打开时接管。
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

/** 与 PlayerBar.openAlbum / openArtist 保持同一套路由语义 */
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

/* 触屏手势：
 *  - 明显下滑关闭全屏播放页（沿用原行为）；
 *  - 左右滑切歌：拇指在封面/歌词空白区快速横划即可上一首/下一首；
 *  - 起手落在按钮、滑杆、进度条上时不做手势，避免与拖动进度冲突。
 */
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
  // 横向位移明显大于纵向，且超过 80px 才切歌，避免与纵向滚动/关闭手势混淆
  if (Math.abs(dx) > 80 && Math.abs(dy) < 60) {
    if (dx < 0) void playerStore.next()
    else void playerStore.previous()
  }
}
</script>

<template>
  <Transition name="touch-player">
    <section
      v-if="props.open"
      class="touch-np"
      :aria-label="t('player.nowPlaying')"
      @touchstart.passive="onTouchStart"
      @touchend.passive="onTouchEnd"
    >
      <!-- 封面作全屏背景，歌词叠于其上；双击封面打开放大层 -->
      <div class="touch-np__bg" aria-hidden="true">
        <img class="touch-np__bg-cover" :src="coverUrl ?? defaultCover" alt="" decoding="async" @dblclick="openNowPlaying()" />
        <div class="touch-np__bg-scrim" />
      </div>

      <header class="touch-np__top">
        <button type="button" class="touch-np__icon-btn" :aria-label="t('lab.touchUi.closePlayer')" @click="emit('close')">
          <Icon name="chevron-down" :size="24" />
        </button>
        <button type="button" class="touch-np__icon-btn" :aria-label="t('lab.touchUi.themeToggle')" @click="toggleTheme()">
          <Icon name="sun" :size="20" />
        </button>
      </header>

      <div class="touch-np__content">
        <template v-if="hasTrack">
          <div class="touch-np__meta">
            <div class="touch-np__titles">
              <button type="button" class="touch-np__title" @click="goAlbum">{{ track?.title }}</button>
              <button type="button" class="touch-np__artist" @click="goArtist">
                {{ (track?.artists ?? []).join(' / ') || '—' }}
              </button>
            </div>
            <button
              type="button"
              class="touch-np__icon-btn"
              :class="{ 'touch-np__icon-btn--on': isFavorite }"
              :aria-label="isFavorite ? t('player.unfavorite') : t('player.favorite')"
              @click="track && libraryStore.toggleFavorite(track.id)"
            >
              <Icon :name="isFavorite ? 'heart-filled' : 'heart'" :size="24" />
            </button>
          </div>

          <!-- 歌词嵌入封面：当前行随播放进度高亮并居中滚动 -->
          <section class="touch-np__lyrics" :aria-label="t('player.lyrics')">
            <p v-if="lyricsStatus === 'loading'" class="touch-np__lyrics-state">{{ t('panel.lyricsLoading') }}</p>
            <p v-else-if="lyricsStatus === 'empty'" class="touch-np__lyrics-state">{{ t('panel.noLyrics') }}</p>
            <p v-else-if="lyricsStatus === 'error'" class="touch-np__lyrics-state">{{ t('panel.lyricsLoadFailed') }}</p>
            <p v-else-if="!lyricsData" class="touch-np__lyrics-state">{{ t('panel.playTrackToShowLyrics') }}</p>
            <div
              v-else
              ref="lyricsListRef"
              class="touch-np__lyrics-list"
              :class="{ 'touch-np__lyrics-list--plain': !lyricsData.synced }"
            >
              <button
                v-for="(line, index) in lyricsData.lines"
                :key="index"
                :ref="(el) => setLyricLineRef(el as Element | null, index)"
                type="button"
                class="touch-np__lyrics-line"
                :class="{ 'touch-np__lyrics-line--active': lyricsData.synced && index === activeLyricIndex }"
                @click="seekToLyricLine(line.timeMs)"
              >
                {{ line.text }}
              </button>
            </div>
          </section>

          <!-- 时间码由 ProgressBar 自带，页面不再重复渲染一组 -->
          <ProgressBar
            class="touch-np__progress"
            :position-ms="snapshot.positionMs"
            :duration-ms="snapshot.durationMs"
            @seek="playerStore.seek($event)"
          />

          <div class="touch-np__transport">
            <button
              type="button"
              class="touch-np__side-btn"
              :aria-label="t(modeMeta.labelKey)"
              @click="playerStore.cycleMode()"
            >
              <Icon :name="modeMeta.icon" :size="22" />
            </button>
            <button type="button" class="touch-np__skip" :aria-label="t('common.previous')" @click="playerStore.previous()">
              <Icon name="previous" :size="34" />
            </button>
            <button
              type="button"
              class="touch-np__play"
              :aria-label="isPlaying ? t('common.pause') : t('common.play')"
              @click="playerStore.toggle()"
            >
              <Icon :name="isPlaying ? 'pause' : 'play'" :size="36" />
            </button>
            <button type="button" class="touch-np__skip" :aria-label="t('common.next')" @click="playerStore.next()">
              <Icon name="next" :size="34" />
            </button>
            <button type="button" class="touch-np__side-btn" :aria-label="t('lab.touchUi.trackInfo')" @click="setPanelTab('info')">
              <Icon name="info" :size="22" />
            </button>
          </div>

          <!-- 工具行：原播放条的全部辅助功能压成一行图标热区；名称走 aria-label/title，
               去掉满屏重复文字，纵向空间让给封面与歌词 -->
          <div class="touch-np__tools">
            <button type="button" class="touch-np__tool" :aria-label="t('player.queue')" :title="t('player.queue')" @click="setPanelTab('queue')">
              <Icon name="queue" :size="20" />
            </button>
            <button type="button" class="touch-np__tool" :aria-label="t('player.eq')" :title="t('player.eq')" @click="eqOpen = true">
              <Icon name="equalizer" :size="20" />
            </button>
            <button type="button" class="touch-np__tool" :class="{ 'touch-np__tool--on': tool === 'sleep' }" :aria-label="t('player.sleepTimer')" :title="t('player.sleepTimer')" @click="toggleTool('sleep')">
              <Icon name="timer" :size="20" />
            </button>
            <button type="button" class="touch-np__tool" :class="{ 'touch-np__tool--on': tool === 'rate' }" :aria-label="t('player.playbackRate')" :title="t('player.playbackRate')" @click="toggleTool('rate')">
              <Icon name="arrow-up-down" :size="20" />
            </button>
            <button type="button" class="touch-np__tool" :class="{ 'touch-np__tool--on': tool === 'ab' }" :aria-label="t('player.abLoop')" :title="t('player.abLoop')" @click="openAbPanel">
              <Icon name="repeat" :size="20" />
            </button>
            <button type="button" class="touch-np__tool" :class="{ 'touch-np__tool--on': tool === 'volume' }" :aria-label="t('player.volume')" :title="t('player.volume')" @click="toggleTool('volume')">
              <Icon :name="snapshot.muted ? 'volume-mute' : 'volume-high'" :size="20" />
            </button>
            <button type="button" class="touch-np__tool" :class="{ 'touch-np__tool--on': tool === 'signal' }" :aria-label="t('chain.shortTitle')" :title="t('chain.shortTitle')" @click="toggleTool('signal')">
              <Icon name="info" :size="20" />
            </button>
          </div>

          <!-- 睡眠定时 -->
          <div v-if="tool === 'sleep'" class="touch-np__inline">
            <div class="touch-np__chips">
              <button v-for="minutes in SLEEP_PRESETS" :key="minutes" type="button" class="touch-np__chip" @click="playerStore.setSleepTimer(minutes * 60_000, false)">
                {{ t('player.sleepPreset', { minutes }) }}
              </button>
              <button type="button" class="touch-np__chip" @click="playerStore.setSleepTimer(0, true)">{{ t('player.sleepAfterTrack') }}</button>
              <button v-if="sleepTimer.active" type="button" class="touch-np__chip touch-np__chip--warn" @click="playerStore.cancelSleepTimer()">
                {{ t('player.cancelTimer') }}
              </button>
            </div>
          </div>

          <!-- 倍速 -->
          <div v-else-if="tool === 'rate'" class="touch-np__inline">
            <div class="touch-np__chips">
              <button
                v-for="rate in RATE_PRESETS"
                :key="rate"
                type="button"
                class="touch-np__chip"
                :class="{ 'touch-np__chip--active': Math.abs(snapshot.rate - rate) < 0.001 }"
                @click="playerStore.setRate(rate)"
              >
                {{ formatRate(rate) }}
              </button>
            </div>
          </div>

          <!-- AB 循环：A/B 秒数，设置后到 B 点自动跳回 A，切歌自动清除 -->
          <div v-else-if="tool === 'ab'" class="touch-np__inline">
            <div class="touch-np__ab">
              <label>
                {{ t('player.abPointA') }}
                <input v-model.number="abA" type="number" min="0" :max="abB - 1" step="1" />
              </label>
              <label>
                {{ t('player.abPointB') }}
                <input v-model.number="abB" type="number" :min="abA + 1" :max="Math.floor(snapshot.durationMs / 1000)" step="1" />
              </label>
              <button type="button" class="touch-np__chip" @click="applyAb">{{ t('player.abApply') }}</button>
              <button type="button" class="touch-np__chip touch-np__chip--warn" @click="clearAb">{{ t('player.abClear') }}</button>
            </div>
          </div>

          <!-- 音量（竖向滑杆，自下而上填充） -->
          <div v-else-if="tool === 'volume'" class="touch-np__inline touch-np__inline--volume">
            <div class="touch-np__volume-track">
              <input
                class="touch-np__slider"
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
            <div class="touch-np__volume-side">
              <button type="button" class="touch-np__icon-btn" :aria-label="snapshot.muted ? t('player.unmute') : t('player.mute')" @click="playerStore.setMuted(!snapshot.muted)">
                <Icon :name="snapshot.muted ? 'volume-mute' : 'volume-low'" :size="22" />
              </button>
              <span class="touch-np__slider-value">{{ Math.round(snapshot.volume * 100) }}</span>
            </div>
          </div>

          <!-- 信号链（输入 → 解码 → DSP → 输出 + 响度详情） -->
          <div v-else-if="tool === 'signal'" class="touch-np__inline touch-np__inline--signal">
            <SignalChainPanel :show-loudness="true" compact />
          </div>

        </template>

        <div v-else class="touch-np__empty">
          <Icon name="music-note" :size="48" />
          <p class="touch-np__empty-title">{{ t('lab.touchUi.nothingPlaying') }}</p>
        </div>
      </div>

      <EqPanel :open="eqOpen" @close="eqOpen = false" />
    </section>
  </Transition>
</template>

<style scoped>
.touch-np {
  position: fixed;
  inset: 0;
  /* 壳内整屏层：低于全屏接管（驾驶模式）与全局浮层（菜单 / 模态 / Toast） */
  z-index: var(--z-shell-overlay, 100);
  display: flex;
  flex-direction: column;
  padding-top: var(--app-inset-top, 0px);
  padding-bottom: var(--app-inset-bottom, 0px);
  /* fixed 层相对视口定位，必须自己避让左右刘海/曲面屏/分屏安全区 */
  padding-left: var(--app-inset-left, 0px);
  padding-right: var(--app-inset-right, 0px);
  color: var(--color-on-cover, #fff);
  overflow: hidden;
}

/* 封面作全屏背景，歌词浮于其上 */
.touch-np__bg {
  position: absolute;
  inset: 0;
  z-index: 0;
  background-color: var(--color-bg-base);
}

.touch-np__bg-cover {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
  /* 提升为独立合成层：250ms 进度事件刷新歌词/进度时不连带重绘全屏封面 */
  transform: translateZ(0);
}

/* 暗化渐变遮罩：上下更暗、中部略透，保证浮层歌词始终可读 */
.touch-np__bg-scrim {
  position: absolute;
  inset: 0;
  /* 与封面同层缓存，避免每 tick 连带重绘全屏渐变 */
  transform: translateZ(0);
  background: linear-gradient(
    to bottom,
    rgba(0, 0, 0, 0.55) 0%,
    rgba(0, 0, 0, 0.28) 26%,
    rgba(0, 0, 0, 0.42) 68%,
    rgba(0, 0, 0, 0.82) 100%
  );
}

.touch-np__top {
  position: relative;
  z-index: 2;
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: space-between;
  height: 56px;
  padding: 0 var(--space-3);
}

.touch-np__icon-btn {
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

.touch-np__icon-btn:active {
  background-color: var(--color-cover-chip, rgba(255, 255, 255, 0.12));
}

.touch-np__icon-btn--on {
  color: var(--color-brand);
}

.touch-np__content {
  position: relative;
  z-index: 1;
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
  flex-direction: column;
  padding: var(--space-2) var(--space-5) var(--space-5);
}

.touch-np__meta {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: var(--space-3);
  margin-bottom: var(--space-3);
}

.touch-np__titles {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.touch-np__title,
.touch-np__artist {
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

.touch-np__title {
  font-size: 20px;
  font-weight: var(--font-weight-semibold);
}

.touch-np__artist {
  font-size: var(--font-size-sm);
  color: var(--color-on-cover-dim, rgba(255, 255, 255, 0.72));
}

/* 歌词嵌入封面：弹性填充中部，当前行居中滚动 */
.touch-np__lyrics {
  flex: 1 1 auto;
  min-height: 120px;
  position: relative;
  overflow: hidden;
  -webkit-mask-image: linear-gradient(to bottom, transparent, #000 16%, #000 84%, transparent);
  mask-image: linear-gradient(to bottom, transparent, #000 16%, #000 84%, transparent);
}

.touch-np__lyrics-state {
  display: flex;
  align-items: center;
  justify-content: center;
  height: 100%;
  margin: 0;
  padding: 0 var(--space-4);
  font-size: var(--font-size-sm);
  color: var(--color-on-cover-dim, rgba(255, 255, 255, 0.72));
  text-align: center;
}

.touch-np__lyrics-list {
  position: relative;
  height: 100%;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
  /* 上下留出半屏空白，让首/尾行也能滚到中央高亮 */
  padding: 42% 0;
  scrollbar-width: none;
  -webkit-overflow-scrolling: touch;
  /* 独立合成层：滚动由合成器驱动，弱 GPU 车机上不逐帧重排重绘歌词区 */
  transform: translateZ(0);
}

.touch-np__lyrics-list::-webkit-scrollbar {
  display: none;
}

.touch-np__lyrics-line {
  flex: 0 0 auto;
  padding: 2px var(--space-2);
  font: inherit;
  font-size: var(--font-size-md);
  line-height: var(--line-height-md);
  color: var(--color-on-cover-faint, rgba(255, 255, 255, 0.5));
  text-align: center;
  background: transparent;
  border: 0;
  border-radius: var(--radius-xs);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
  /* 不做 font-size 过渡：字号动画会在切换瞬间触发连续布局（弱 GPU 车机卡顿源） */
  transition: color 240ms ease, opacity 240ms ease;
}

.touch-np__lyrics-line--active {
  font-size: var(--font-size-lg);
  font-weight: var(--font-weight-semibold);
  color: var(--color-on-cover, #fff);
  opacity: 1;
}

.touch-np__progress {
  flex: 0 0 auto;
  margin: var(--space-3) 0;
}

.touch-np__transport {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: clamp(10px, 3vw, 22px);
  margin: var(--space-2) 0;
}

.touch-np__side-btn,
.touch-np__skip {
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

.touch-np__side-btn:active,
.touch-np__skip:active {
  background: var(--color-cover-chip-strong, rgba(255, 255, 255, 0.25));
}

.touch-np__skip {
  color: var(--color-on-cover, #fff);
  width: 56px;
  height: 56px;
}

.touch-np__play {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 74px;
  height: 74px;
  color: var(--color-bg-base, #0b0b0f);
  background-color: #fff;
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
  box-shadow: 0 10px 28px rgb(0 0 0 / 38%);
}

.touch-np__play:active {
  transform: scale(0.95);
}

.touch-np__tools {
  flex: 0 0 auto;
  /* 7 个入口：窄屏 4+3 两行，末行自动拉伸填满，避免 6 列网格留下空位 */
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  margin-top: var(--space-3);
}

.touch-np__tool {
  flex: 1 1 calc(25% - 8px);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 0;
  min-height: 50px;
  padding: 0;
  color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
  background-color: var(--color-cover-chip, rgba(255, 255, 255, 0.12));
  border: 1px solid var(--color-cover-chip-border, rgba(255, 255, 255, 0.18));
  border-radius: 14px;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-np__tool:active {
  background-color: var(--color-cover-chip-strong, rgba(255, 255, 255, 0.25));
}

.touch-np__tool--on {
  color: var(--color-on-cover, #fff);
  border-color: var(--color-brand);
  background-color: color-mix(in srgb, var(--color-brand) 28%, transparent);
}

.touch-np__inline {
  flex: 0 0 auto;
  margin-top: var(--space-3);
  padding: var(--space-3);
  background-color: rgba(0, 0, 0, 0.32);
  border-radius: var(--radius-md);
}

.touch-np__inline--volume {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--space-4);
}

.touch-np__inline--signal {
  background-color: rgba(0, 0, 0, 0.55);
  max-height: 46vh;
  overflow-y: auto;
  scrollbar-width: thin;
}

/* 竖向音量：range 旋转 -90°，外层固定尺寸；大 thumb 便于车机/触屏拖动 */
.touch-np__volume-track {
  position: relative;
  width: 28px;
  height: 160px;
  flex: 0 0 auto;
}

.touch-np__slider {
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

.touch-np__slider::-webkit-slider-runnable-track {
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

.touch-np__slider::-webkit-slider-thumb {
  width: 20px;
  height: 20px;
  margin-top: -7px;
  appearance: none;
  -webkit-appearance: none;
  background-color: #fff;
  border-radius: var(--radius-full);
}

.touch-np__slider::-moz-range-track {
  height: 6px;
  border-radius: var(--radius-full);
  background-color: var(--color-cover-chip-strong, rgba(255, 255, 255, 0.25));
}

.touch-np__slider::-moz-range-progress {
  height: 6px;
  border-radius: var(--radius-full);
  background-color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
}

.touch-np__slider::-moz-range-thumb {
  width: 20px;
  height: 20px;
  border: none;
  background-color: #fff;
  border-radius: var(--radius-full);
}

.touch-np__volume-side {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-2);
}

.touch-np__slider-value {
  flex: 0 0 auto;
  min-width: 28px;
  text-align: center;
  font-size: var(--font-size-xs);
  color: var(--color-on-cover-soft, rgba(255, 255, 255, 0.86));
  font-variant-numeric: tabular-nums;
}

.touch-np__chips {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2);
}

.touch-np__chip {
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

.touch-np__chip--active {
  color: var(--color-on-cover, #fff);
  border-color: var(--color-brand);
  background-color: color-mix(in srgb, var(--color-brand) 30%, transparent);
}

.touch-np__chip--warn {
  color: #ffd7d7;
  border-color: rgba(255, 120, 120, 0.6);
}

.touch-np__empty {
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

.touch-np__empty-title {
  margin: var(--space-2) 0 0;
  font-size: var(--font-size-lg);
}

/* 平板/横屏：内容收窄居中，封面背景仍铺满两侧，视觉更协调 */
@media (min-width: 720px), (orientation: landscape) and (max-height: 520px) {
  .touch-np__content {
    width: 100%;
    max-width: 680px;
    margin: 0 auto;
  }
}

.touch-player-enter-active,
.touch-player-leave-active {
  transition: transform 260ms cubic-bezier(0.2, 0.8, 0.2, 1), opacity 220ms ease;
}

.touch-player-enter-from,
.touch-player-leave-to {
  transform: translateY(100%);
  opacity: 0.6;
}

.touch-np__ab {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2);
  width: 100%;
}
.touch-np__ab label {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  color: var(--color-text-secondary);
  font-size: 0.85em;
}
.touch-np__ab input {
  width: 4em;
  padding: 2px 4px;
  color: var(--color-text-primary);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
}

/* 车机 / 触屏：所有主要控件命中区域不小于 48dp，减少行驶中的误触 */
@media (pointer: coarse) {
  .touch-np__tool,
  .touch-np__icon-btn,
  .touch-np__side-btn,
  .touch-np__skip {
    min-width: 48px;
    min-height: 48px;
  }
  .touch-np__play {
    min-width: 64px;
    min-height: 64px;
  }
}
</style>
