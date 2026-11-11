<script setup lang="ts">
/**
 * 触屏外壳·宽屏分屏右侧「正在播放」栏
 *
 * 平板横屏 / 大屏（≥900px）时由 TouchShell 常驻在第三列：左列导航、中列曲库
 * 列表、右列正在播放 + 同步歌词。切歌、进度、歌词时间轴全部复用既有 store，
 * 不复制播放逻辑；中间列表可继续浏览而不打断当前播放。
 */
import { computed, nextTick, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLyricsStore } from '../../stores/lyrics'
import { useTrackCover } from '../../composables/useTrackCover'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'
import ProgressBar from '../player/ProgressBar.vue'
import defaultCover from '../../assets/default-cover.svg'

const emit = defineEmits<{ (e: 'expand'): void }>()

const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const lyricsStore = useLyricsStore()
const { snapshot } = storeToRefs(playerStore)
const { lyrics: lyricsData, status: lyricsStatus } = storeToRefs(lyricsStore)
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const hasTrack = computed(() => Boolean(track.value))
const isPlaying = computed(() => snapshot.value.status === 'playing')
const activeLyricIndex = computed(() =>
  lyricsData.value?.synced ? lyricsStore.activeLineIndexAt(snapshot.value.positionMs) : -1,
)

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
  if (index < 0 || typeof document === 'undefined' || document.visibilityState === 'hidden') return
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
      <div class="side-player__art">
        <img :src="coverUrl ?? defaultCover" :alt="track?.title ?? ''" />
      </div>

      <div class="side-player__meta">
        <p class="side-player__title">{{ track?.title }}</p>
        <p class="side-player__artist">{{ (track?.artists ?? []).join(' / ') }}</p>
      </div>

      <div class="side-player__progress">
        <ProgressBar
          :position-ms="snapshot.positionMs"
          :duration-ms="snapshot.durationMs"
          @seek="onSeek"
        />
      </div>

      <div class="side-player__controls">
        <button
          type="button"
          class="side-player__btn"
          :aria-label="t('lab.touchUi.miniPrevious')"
          @click="playerStore.previous()"
        >
          <Icon name="previous" :size="22" />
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
          class="side-player__btn"
          :aria-label="t('lab.touchUi.miniNext')"
          @click="playerStore.next()"
        >
          <Icon name="next" :size="22" />
        </button>
      </div>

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

.side-player__art {
  flex: 0 0 auto;
  width: min(100%, 240px);
  margin: 0 auto;
  aspect-ratio: 1;
  border-radius: var(--radius-lg);
  overflow: hidden;
  box-shadow: var(--shadow-elevation-2);
}

.side-player__art img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.side-player__meta {
  flex: 0 0 auto;
  min-width: 0;
  text-align: center;
}

.side-player__title,
.side-player__artist {
  margin: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.side-player__title {
  font-size: var(--font-size-md);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
}

.side-player__artist {
  margin-top: 2px;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.side-player__progress {
  flex: 0 0 auto;
  padding: 0 var(--space-2);
}

.side-player__controls {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--space-4);
}

.side-player__btn--main {
  width: 56px;
  height: 56px;
  color: var(--color-bg-base);
  background-color: var(--color-brand);
}

.side-player__lyrics {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  min-height: 0;
  border-top: 1px solid var(--color-border-subtle);
  padding-top: var(--space-2);
}

.side-player__lyrics-heading {
  flex: 0 0 auto;
  margin: 0 0 var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.side-player__lyrics-state {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.side-player__lyrics-list {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  scrollbar-width: thin;
}

.side-player__lyrics-line {
  display: block;
  width: 100%;
  padding: var(--space-2) var(--space-1);
  font: inherit;
  font-size: var(--font-size-sm);
  color: var(--color-text-tertiary);
  text-align: center;
  background: transparent;
  border: 0;
  border-radius: var(--radius-sm);
  cursor: pointer;
}

.side-player__lyrics-list--plain .side-player__lyrics-line {
  cursor: default;
}

.side-player__lyrics-line--active {
  color: var(--color-brand);
  font-weight: var(--font-weight-semibold);
}
</style>
