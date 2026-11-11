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
import { computed, nextTick, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'
import { useRouter } from 'vue-router'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLyricsStore } from '../../stores/lyrics'
import { useLayout } from '../../composables/useLayout'
import { useTheme } from '../../composables/useTheme'
import { useTrackCover } from '../../composables/useTrackCover'
import type { PlayMode } from '../../types'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'
import ProgressBar from '../player/ProgressBar.vue'
import EqPanel from '../player/EqPanel.vue'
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

/* 页面内同步歌词：时间轴计算复用 lyricsStore，避免组件内复制一套逻辑 */
const lyricsStore = useLyricsStore()
const { lyrics: lyricsData, status: lyricsStatus } = storeToRefs(lyricsStore)
const lyricsListRef = ref<HTMLElement | null>(null)
const lyricLineRefs = ref<HTMLElement[]>([])

const activeLyricIndex = computed(() =>
  lyricsData.value?.synced ? lyricsStore.activeLineIndexAt(snapshot.value.positionMs) : -1,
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
    typeof document === 'undefined' ||
    document.visibilityState === 'hidden' ||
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
const tool = ref<'sleep' | 'rate' | 'volume' | null>(null)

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

function toggleTool(next: 'sleep' | 'rate' | 'volume'): void {
  tool.value = tool.value === next ? null : next
}

function formatRate(rate: number): string {
  return `${rate.toFixed(rate === Math.round(rate) ? 1 : 2).replace(/\.?0+$/, '')}x`
}

function onVolumeInput(event: Event): void {
  const value = Number((event.target as HTMLInputElement).value) / 100
  if (snapshot.value.muted && value > 0) void playerStore.setMuted(false)
  void playerStore.setVolume(value)
}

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

/* 触屏下滑关闭：只接受明显的向下短距拖拽，避免与横向切歌/滚动冲突 */
let touchStartY = 0
let touchStartX = 0
function onTouchStart(event: TouchEvent): void {
  touchStartY = event.touches[0]?.clientY ?? 0
  touchStartX = event.touches[0]?.clientX ?? 0
}
function onTouchEnd(event: TouchEvent): void {
  const endY = event.changedTouches[0]?.clientY ?? 0
  const endX = event.changedTouches[0]?.clientX ?? 0
  const dy = endY - touchStartY
  if (dy > 90 && Math.abs(endX - touchStartX) < 60) emit('close')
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
        <img class="touch-np__bg-cover" :src="coverUrl ?? defaultCover" alt="" @dblclick="openNowPlaying()" />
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
            <button type="button" class="touch-np__tool" :aria-label="t('player.lyrics')" :title="t('player.lyrics')" @click="setPanelTab('lyrics')">
              <Icon name="lyrics" :size="20" />
            </button>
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
            <button type="button" class="touch-np__tool" :class="{ 'touch-np__tool--on': tool === 'volume' }" :aria-label="t('player.volume')" :title="t('player.volume')" @click="toggleTool('volume')">
              <Icon :name="snapshot.muted ? 'volume-mute' : 'volume-high'" :size="20" />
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

          <!-- 音量 -->
          <div v-else-if="tool === 'volume'" class="touch-np__inline touch-np__inline--volume">
            <button type="button" class="touch-np__icon-btn" :aria-label="snapshot.muted ? t('player.unmute') : t('player.mute')" @click="playerStore.setMuted(!snapshot.muted)">
              <Icon :name="snapshot.muted ? 'volume-mute' : 'volume-low'" :size="22" />
            </button>
            <input
              class="touch-np__slider"
              type="range"
              min="0"
              max="100"
              :value="Math.round(snapshot.volume * 100)"
              :aria-label="t('player.volume')"
              @input="onVolumeInput"
            />
            <span class="touch-np__slider-value">{{ Math.round(snapshot.volume * 100) }}</span>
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
  z-index: var(--z-dropdown, 100);
  display: flex;
  flex-direction: column;
  padding-top: var(--app-inset-top, 0px);
  padding-bottom: var(--app-inset-bottom, 0px);
  color: #fff;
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
}

/* 暗化渐变遮罩：上下更暗、中部略透，保证浮层歌词始终可读 */
.touch-np__bg-scrim {
  position: absolute;
  inset: 0;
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
  color: rgba(255, 255, 255, 0.92);
  background: transparent;
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-np__icon-btn:active {
  background-color: rgba(255, 255, 255, 0.16);
}

.touch-np__icon-btn--on {
  color: var(--color-brand, #4c8bf5);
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
  color: #fff;
}

.touch-np__title {
  font-size: 20px;
  font-weight: var(--font-weight-semibold);
}

.touch-np__artist {
  font-size: var(--font-size-sm);
  color: rgba(255, 255, 255, 0.72);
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
  color: rgba(255, 255, 255, 0.7);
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
  color: rgba(255, 255, 255, 0.5);
  text-align: center;
  background: transparent;
  border: 0;
  border-radius: var(--radius-xs);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
  transition: color 240ms ease, font-size 240ms ease, opacity 240ms ease;
}

.touch-np__lyrics-line--active {
  font-size: var(--font-size-lg);
  font-weight: var(--font-weight-semibold);
  color: #fff;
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
  color: rgba(255, 255, 255, 0.86);
  background: rgba(255, 255, 255, 0.08);
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-np__side-btn:active,
.touch-np__skip:active {
  background: rgba(255, 255, 255, 0.18);
}

.touch-np__skip {
  color: #fff;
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
  display: grid;
  grid-template-columns: repeat(6, minmax(0, 1fr));
  align-items: center;
  gap: 8px;
  margin-top: var(--space-3);
}

.touch-np__tool {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 0;
  min-height: 50px;
  padding: 0;
  color: rgba(255, 255, 255, 0.86);
  background-color: rgba(255, 255, 255, 0.12);
  border: 1px solid rgba(255, 255, 255, 0.16);
  border-radius: 14px;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-np__tool:active {
  background-color: rgba(255, 255, 255, 0.2);
}

.touch-np__tool--on {
  color: #fff;
  border-color: var(--color-brand, #4c8bf5);
  background-color: rgba(76, 139, 245, 0.28);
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
  gap: var(--space-2);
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
  color: rgba(255, 255, 255, 0.85);
  background-color: rgba(255, 255, 255, 0.14);
  border: 1px solid rgba(255, 255, 255, 0.18);
  border-radius: var(--radius-full);
  cursor: pointer;
}

.touch-np__chip--active {
  color: #fff;
  border-color: var(--color-brand, #4c8bf5);
  background-color: rgba(76, 139, 245, 0.3);
}

.touch-np__chip--warn {
  color: #ffd7d7;
  border-color: rgba(255, 120, 120, 0.6);
}

.touch-np__slider {
  flex: 1 1 auto;
  min-width: 0;
  height: 32px;
  accent-color: #fff;
}

.touch-np__slider-value {
  flex: 0 0 auto;
  width: 28px;
  text-align: right;
  font-size: var(--font-size-xs);
  color: rgba(255, 255, 255, 0.8);
  font-variant-numeric: tabular-nums;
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
  color: rgba(255, 255, 255, 0.85);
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
</style>
