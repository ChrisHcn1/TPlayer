<script setup lang="ts">
/**
 * 触屏外壳·宽屏分屏右侧「正在播放」栏
 *
 * 平板横屏 / 大屏（≥720px）时由 TouchShell 常驻在第三列：左列导航、中列曲库
 * 列表、右列正在播放 + 同步歌词。切歌、进度、歌词时间轴全部复用既有 store，
 * 不复制播放逻辑；中间列表可继续浏览而不打断当前播放。
 */
import { computed, nextTick, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLyricsStore } from '../../stores/lyrics'
import { useTrackCover } from '../../composables/useTrackCover'
import { useLayout } from '../../composables/useLayout'
import { useAppVisibility } from '../../composables/useAppVisibility'
import type { PlayMode } from '../../types'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'
import ProgressBar from '../player/ProgressBar.vue'
import SignalChainPanel from '../player/SignalChainPanel.vue'
import defaultCover from '../../assets/default-cover.svg'

const emit = defineEmits<{ (e: 'expand'): void }>()

/** 信号链面板显隐（宽屏侧栏内嵌切换） */
const signalOpen = ref(false)

const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const lyricsStore = useLyricsStore()
const { setPanelTab } = useLayout()
const { snapshot } = storeToRefs(playerStore)
const { lyrics: lyricsData, status: lyricsStatus } = storeToRefs(lyricsStore)
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)
const appVisibility = useAppVisibility()

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const hasTrack = computed(() => Boolean(track.value))
const isPlaying = computed(() => snapshot.value.status === 'playing')
const activeLyricIndex = computed(() =>
  lyricsData.value?.synced ? lyricsStore.activeLineIndexAt(snapshot.value.positionMs) : -1,
)

/** 播放模式（顺序 / 列表循环 / 单曲循环 / 随机）图标与文案，链路与全屏播放页一致 */
const MODE_META: Record<PlayMode, { icon: string; labelKey: string }> = {
  order: { icon: 'list-order', labelKey: 'player.modeOrder' },
  'repeat-all': { icon: 'repeat', labelKey: 'player.modeRepeatAll' },
  'repeat-one': { icon: 'repeat-one', labelKey: 'player.modeRepeatOne' },
  shuffle: { icon: 'shuffle', labelKey: 'player.modeShuffle' },
}
const modeMeta = computed(() => MODE_META[snapshot.value.mode] ?? MODE_META.order)

const lyricsListRef = ref<HTMLElement | null>(null)
const lineRefs = ref<HTMLElement[]>([])

watch(
  () => snapshot.value.trackId,
  (id) => {
    lineRefs.value = []
    if (lyricsListRef.value) lyricsListRef.value.scrollTop = 0
    if (id) void lyricsStore.load(id)
    else lyricsStore.clear()
  },
  { immediate: true },
)

/* 只滚动歌词容器自身，避免把封面与进度区一起推出视口 */
watch(activeLyricIndex, async (index) => {
  if (appVisibility.isHidden()) return
  if (index < 0) {
    // 歌词尚未到第一行 / 非同步歌词：回到顶部，否则首行会停在大 padding 的渐隐区
    if (lyricsListRef.value) lyricsListRef.value.scrollTop = 0
    return
  }
  await nextTick()
  const container = lyricsListRef.value
  const line = lineRefs.value[index]
  if (!container || !line) return
  const top = line.offsetTop - container.clientHeight / 2 + line.clientHeight / 2
  container.scrollTo({ top: Math.max(0, top), behavior: 'smooth' })
})

function setLineRef(el: Element | null, index: number): void {
  if (el) lineRefs.value[index] = el as HTMLElement
}

function onSeek(positionMs: number): void {
  void playerStore.seek(positionMs)
}

function seekToLine(timeMs: number): void {
  if (!lyricsData.value?.synced) return
  void playerStore.seek(timeMs + lyricsData.value.offsetMs)
}
</script>

<template>
  <div class="side-player">
    <header class="side-player__header">
      <span class="side-player__heading">{{ t('lab.touchUi.sideTitle') }}</span>
      <button
        type="button"
        class="side-player__expand"
        :class="{ 'side-player__expand--on': signalOpen }"
        :aria-label="t('chain.shortTitle')"
        :title="t('chain.shortTitle')"
        :aria-expanded="signalOpen"
        @click="signalOpen = !signalOpen"
      >
        <Icon name="layers" :size="18" />
      </button>
      <button
        type="button"
        class="side-player__expand"
        :aria-label="t('lab.touchUi.openPlayer')"
        :title="t('lab.touchUi.openPlayer')"
        @click="emit('expand')"
      >
        <Icon name="list-music" :size="18" />
      </button>
    </header>

    <div v-if="!hasTrack" class="side-player__empty">
      <Icon name="music-note" :size="40" />
      <p class="side-player__empty-title">{{ t('lab.touchUi.nothingPlaying') }}</p>
      <p class="side-player__empty-hint">{{ t('lab.touchUi.nothingPlayingHint') }}</p>
    </div>

    <template v-else>
      <!-- 歌词直接叠在封面上：封面负责氛围，遮罩保证文字可读，不再额外占一整块歌词区 -->
      <div class="side-player__stage">
        <div class="side-player__art">
          <img :src="coverUrl ?? defaultCover" :alt="track?.title ?? ''" loading="lazy" decoding="async" />
        </div>
        <div class="side-player__scrim" aria-hidden="true" />

        <section class="side-player__lyrics" :aria-label="t('player.lyrics')">
          <p class="side-player__lyrics-heading">{{ t('player.lyrics') }}</p>
          <p v-if="lyricsStatus === 'loading'" class="side-player__lyrics-state">{{ t('panel.lyricsLoading') }}</p>
          <p v-else-if="lyricsStatus === 'empty'" class="side-player__lyrics-state">{{ t('panel.noLyrics') }}</p>
          <p v-else-if="lyricsStatus === 'error'" class="side-player__lyrics-state">{{ t('panel.lyricsLoadFailed') }}</p>
          <p v-else-if="!lyricsData" class="side-player__lyrics-state">{{ t('panel.playTrackToShowLyrics') }}</p>
          <div
            v-else
            ref="lyricsListRef"
            class="side-player__lyrics-list"
            :class="{ 'side-player__lyrics-list--plain': !lyricsData.synced }"
          >
            <button
              v-for="(line, index) in lyricsData.lines"
              :key="index"
              :ref="(el) => setLineRef(el as Element | null, index)"
              type="button"
              class="side-player__lyrics-line"
              :class="{ 'side-player__lyrics-line--active': lyricsData.synced && index === activeLyricIndex }"
              @click="seekToLine(line.timeMs)"
            >
              {{ line.text }}
            </button>
          </div>
        </section>
      </div>

      <div class="side-player__meta">
        <p class="side-player__title">
          <span class="side-player__artist">{{ (track?.artists ?? []).join(' / ') }}</span>
          <span class="side-player__sep" aria-hidden="true">—</span>
          <span class="side-player__track">{{ track?.title }}</span>
        </p>
      </div>

      <div class="side-player__progress">
        <ProgressBar
          :position-ms="snapshot.positionMs"
          :duration-ms="snapshot.durationMs"
          @seek="onSeek"
        />
      </div>

      <div v-if="signalOpen" class="side-player__signal">
        <SignalChainPanel :show-loudness="true" compact />
      </div>

      <div class="side-player__controls">
        <!-- 播放模式：与全屏播放页同源（cycleMode），无需进入内层页面即可切换 -->
        <button
          type="button"
          class="side-player__btn side-player__btn--side"
          :aria-label="t(modeMeta.labelKey)"
          :title="t(modeMeta.labelKey)"
          @click="playerStore.cycleMode()"
        >
          <Icon :name="modeMeta.icon" :size="18" />
        </button>
        <button
          type="button"
          class="side-player__btn side-player__btn--side"
          :aria-label="t('lab.touchUi.miniPrevious')"
          @click="playerStore.previous()"
        >
          <Icon name="previous" :size="20" />
        </button>
        <button
          type="button"
          class="side-player__btn side-player__btn--main"
          :aria-label="isPlaying ? t('lab.touchUi.miniPause') : t('lab.touchUi.miniPlay')"
          @click="playerStore.toggle()"
        >
          <Icon :name="isPlaying ? 'pause' : 'play'" :size="26" />
        </button>
        <button
          type="button"
          class="side-player__btn side-player__btn--side"
          :aria-label="t('lab.touchUi.miniNext')"
          @click="playerStore.next()"
        >
          <Icon name="next" :size="20" />
        </button>
        <!-- 曲目信息：直接展开右侧「曲目信息」面板 -->
        <button
          type="button"
          class="side-player__btn side-player__btn--side"
          :aria-label="t('lab.touchUi.trackInfo')"
          :title="t('lab.touchUi.trackInfo')"
          @click="setPanelTab('info')"
        >
          <Icon name="info" :size="18" />
        </button>
      </div>
    </template>
  </div>
</template>

<style scoped>
.side-player {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  height: 100%;
  padding: var(--space-4);
  gap: var(--space-3);
}

.side-player__header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
  flex: 0 0 auto;
}

.side-player__heading {
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-secondary);
}

.side-player__expand,
.side-player__btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 44px;
  height: 44px;
  color: var(--color-text-primary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.side-player__expand:active,
.side-player__btn:active {
  background-color: var(--color-bg-active);
}

.side-player__expand--on {
  color: var(--color-brand);
  background-color: var(--color-bg-active);
}

.side-player__empty {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
  color: var(--color-text-tertiary);
  text-align: center;
}

.side-player__empty-title {
  margin: 0;
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}

.side-player__empty-hint {
  margin: 0;
  font-size: var(--font-size-xs);
}

.side-player__stage {
  position: relative;
  flex: 0 1 auto;
  width: min(100%, 320px);
  min-height: 180px;
  max-height: min(360px, 44vh);
  margin: 0 auto;
  border-radius: var(--radius-lg);
  overflow: hidden;
  background: var(--color-bg-elevated);
  box-shadow: var(--shadow-elevation-2);
}

.side-player__art {
  position: absolute;
  inset: 0;
}

.side-player__art img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.side-player__scrim {
  position: absolute;
  inset: 0;
  pointer-events: none;
  background: linear-gradient(
    180deg,
    rgba(0, 0, 0, 0.12),
    rgba(0, 0, 0, 0.42) 35%,
    rgba(0, 0, 0, 0.58) 65%,
    rgba(0, 0, 0, 0.18)
  );
}

.side-player__meta {
  flex: 0 0 auto;
  min-width: 0;
  text-align: center;
}

.side-player__title {
  margin: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--font-size-md);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
}

.side-player__artist {
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-normal);
  color: var(--color-text-tertiary);
}

.side-player__sep {
  margin: 0 4px;
  color: var(--color-text-tertiary);
}

.side-player__track {
  color: var(--color-text-primary);
}

.side-player__progress {
  flex: 0 0 auto;
  padding: 0 var(--space-2);
}

.side-player__signal {
  flex: 0 1 auto;
  min-height: 0;
  max-height: 40vh;
  overflow-y: auto;
  margin: var(--space-1) var(--space-3);
  padding: var(--space-2);
  border-radius: var(--radius-sm);
  background-color: var(--color-bg-hover);
  scrollbar-width: thin;
}

.side-player__controls {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
}

/* 侧栏窄：次级按钮（模式 / 上一首 / 下一首 / 信息）略小，5 键并排不换行 */
.side-player__btn--side {
  width: 38px;
  height: 38px;
}

.side-player__btn--main {
  width: 56px;
  height: 56px;
  color: var(--color-bg-base);
  background-color: var(--color-brand);
}

.side-player__lyrics {
  position: absolute;
  inset: 0;
  z-index: 1;
  display: flex;
  flex-direction: column;
  min-height: 0;
  padding: var(--space-3);
  color: var(--color-on-cover, #fff);
}

.side-player__lyrics-heading {
  display: none;
}

.side-player__lyrics-state {
  margin: auto 0;
  font-size: var(--font-size-xs);
  color: var(--color-on-cover-dim, rgba(255, 255, 255, 0.72));
  text-align: center;
  text-shadow: 0 1px 3px rgba(0, 0, 0, 0.65);
}

.side-player__lyrics-list {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  scrollbar-width: thin;
  padding: 28% 0;
  box-sizing: border-box;
  -webkit-mask-image: linear-gradient(
    to bottom,
    transparent,
    #000 20%,
    #000 80%,
    transparent
  );
  mask-image: linear-gradient(to bottom, transparent, #000 20%, #000 80%, transparent);
}

.side-player__lyrics-line {
  display: block;
  width: 100%;
  padding: var(--space-2) var(--space-1);
  font: inherit;
  font-size: var(--font-size-sm);
  color: var(--color-on-cover-faint, rgba(255, 255, 255, 0.5));
  text-align: center;
  text-shadow: 0 1px 3px rgba(0, 0, 0, 0.7);
  background: transparent;
  border: 0;
  border-radius: var(--radius-sm);
  cursor: pointer;
  transition: color 0.18s ease, opacity 0.18s ease;
}

.side-player__lyrics-list--plain .side-player__lyrics-line {
  cursor: default;
}

.side-player__lyrics-line--active {
  color: var(--color-on-cover, #fff);
  font-weight: var(--font-weight-semibold);
  font-size: var(--font-size-md);
  text-shadow: 0 2px 6px rgba(0, 0, 0, 0.8);
}

/* 车机横屏常见低高度：减少上下留白与渐隐比例，避免歌词看着像空白 */
@media (max-height: 560px) {
  .side-player {
    gap: var(--space-2);
    padding: var(--space-2) var(--space-3);
  }

  .side-player__stage {
    /* 800×480 车机横屏下 180px 封面台会把底部 transport 挤出可视区 */
    min-height: 110px;
    max-height: min(220px, 45vh);
  }

  .side-player__lyrics-list {
    padding: 14% 0;
    -webkit-mask-image: linear-gradient(to bottom, transparent, #000 10%, #000 90%, transparent);
    mask-image: linear-gradient(to bottom, transparent, #000 10%, #000 90%, transparent);
  }
}
</style>
