<script setup lang="ts">
/**
 * Penpot 外壳·全屏歌词页
 *
 * 播放条歌词按钮唤起：全屏覆盖层（--z-modal 级）。
 * 左半：大封面 380px + 曲名 / 歌手 + 音质徽标 + 波形进度条 + 传输控制行；
 * 右半：歌词逐行列表 —— 数据与激活行判定照 RightPanel（LyricsPanel）的方式：
 * watch trackId 加载、activeLineIndexAt 计算激活行、当前行 accent 高亮放大、
 * 点击歌词行 seek 到对应时间（含偏移校正；无时间轴歌词不可点）。
 */
import { computed, nextTick, ref, watch, type ComponentPublicInstance } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLyricsStore } from '../../stores/lyrics'
import { useNowPlaying } from './useNowPlaying'
import PenpotWaveSeekBar from './PenpotWaveSeekBar.vue'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'
import AudioQualityBadge from '../common/AudioQualityBadge.vue'
import defaultCover from '../../assets/default-cover.svg'

const emit = defineEmits<{ (e: 'close'): void }>()

const playerStore = usePlayerStore()
const lyricsStore = useLyricsStore()
const { snapshot, inflightTransport } = storeToRefs(playerStore)
const { lyrics, status } = storeToRefs(lyricsStore)
const { coverUrl, track, canControl, canSeek, isPlaying, isLoading, quality, qualityTitle, qualityLabel } =
  useNowPlaying()

/** 歌词加载跟随当前曲目（与 LyricsPanel 同款：组件挂载即加载当前曲目） */
watch(
  () => snapshot.value.trackId,
  (trackId) => {
    if (trackId) void lyricsStore.load(trackId)
    else lyricsStore.clear()
  },
  { immediate: true },
)

/** 激活行：仅含时间轴的歌词参与逐行高亮 */
const activeIndex = computed(() =>
  lyricsStore.currentLineIndexAt(snapshot.value.positionMs, snapshot.value.durationMs),
)

const lineRefs = ref<HTMLElement[]>([])
const lastActiveIndex = ref(-1)

/** 当前行变化时 smooth scroll 居中 */
watch(activeIndex, async (index) => {
  if (index === lastActiveIndex.value || index < 0) return
  lastActiveIndex.value = index
  await nextTick()
  lineRefs.value[index]?.scrollIntoView({ behavior: 'smooth', block: 'center' })
})

/** 稳定 ref 回调：避免每次渲染为每行创建新闭包导致 ref 反复解绑 / 重绑 */
function setLineRef(el: Element | ComponentPublicInstance | null): void {
  if (!(el instanceof HTMLElement)) return
  const index = Number(el.dataset.lineIndex)
  if (Number.isFinite(index)) lineRefs.value[index] = el
}

/** 点击歌词行 seek 到该行时间（含偏移校正；无时间轴歌词不可点） */
function seekToLine(timeMs: number): void {
  if (!lyrics.value?.synced) return
  void playerStore.seek(timeMs + lyrics.value.offsetMs)
}

function onToggle(): void {
  if (!canControl.value) return
  void playerStore.toggle()
}

function onSeek(positionMs: number): void {
  void playerStore.seek(positionMs)
}
</script>

<template>
  <div class="penpot-lyrics" role="dialog" :aria-label="t('player.lyrics')">
    <div class="penpot-lyrics__scrim" aria-hidden="true" @click="emit('close')" />

    <section class="penpot-lyrics__stage">
      <button
        type="button"
        class="penpot-lyrics__close"
        :aria-label="t('common.close')"
        :title="t('common.close')"
        @click="emit('close')"
      >
        <Icon name="close" :size="18" />
      </button>

      <!-- 左半：大封面 + 曲目信息 + 波形进度 + 传输控制 -->
      <div class="penpot-lyrics__left">
        <img
          v-if="track"
          class="penpot-lyrics__cover"
          :src="coverUrl ?? defaultCover"
          :alt="track.title"
          draggable="false"
        />
        <div v-else class="penpot-lyrics__cover penpot-lyrics__cover--empty" aria-hidden="true">
          <Icon name="music-note" :size="40" />
        </div>

        <div class="penpot-lyrics__meta">
          <p class="penpot-lyrics__title" :class="{ 'penpot-lyrics__title--idle': !track }">
            {{ track ? track.title : t('player.idle') }}
          </p>
          <p v-if="track" class="penpot-lyrics__artist">{{ track.artists.join(' / ') }}</p>
          <AudioQualityBadge
            v-if="quality"
            :level="quality"
            :label="qualityLabel"
            :title="qualityTitle"
            class="penpot-lyrics__badge"
          />
        </div>

        <PenpotWaveSeekBar
          class="penpot-lyrics__wave"
          :track-id="snapshot.trackId"
          :position-ms="snapshot.positionMs"
          :duration-ms="snapshot.durationMs"
          :disabled="!canSeek"
          @seek="onSeek"
        />

        <div class="penpot-lyrics__transport">
          <button
            type="button"
            class="penpot-lyrics__ctl"
            :aria-label="t('common.previous')"
            :title="t('common.previous')"
            :disabled="!canControl || inflightTransport"
            @click="playerStore.previous()"
          >
            <Icon name="previous" :size="22" />
          </button>
          <button
            type="button"
            class="penpot-lyrics__play"
            :aria-label="isPlaying ? t('common.pause') : t('common.play')"
            :disabled="(!canControl && !isLoading) || inflightTransport"
            @click="onToggle"
          >
            <Icon v-if="isLoading" name="loader" :size="26" spin />
            <Icon v-else :name="isPlaying ? 'pause' : 'play'" :size="26" />
          </button>
          <button
            type="button"
            class="penpot-lyrics__ctl"
            :aria-label="t('common.next')"
            :title="t('common.next')"
            :disabled="!canControl || inflightTransport"
            @click="playerStore.next()"
          >
            <Icon name="next" :size="22" />
          </button>
        </div>
      </div>

      <!-- 右半：歌词逐行列表 -->
      <div class="penpot-lyrics__right">
        <div v-if="status === 'loading'" class="penpot-lyrics__state">
          <Icon name="loader" :size="24" spin />
          <p>{{ t('panel.lyricsLoading') }}</p>
        </div>

        <div v-else-if="status === 'empty'" class="penpot-lyrics__state">
          <Icon name="lyrics" :size="26" />
          <p>{{ t('panel.noLyrics') }}</p>
        </div>

        <div v-else-if="status === 'error'" class="penpot-lyrics__state">
          <Icon name="alert-triangle" :size="26" />
          <p>{{ t('panel.lyricsLoadFailed') }}</p>
        </div>

        <div
          v-else-if="lyrics"
          class="penpot-lyrics__lines"
          :class="{ 'penpot-lyrics__lines--plain': !lyrics.synced }"
        >
          <button
            v-for="(line, index) in lyrics.lines"
            :key="index"
            :ref="setLineRef"
            :data-line-index="index"
            type="button"
            class="penpot-lyrics__line"
            :class="{ 'penpot-lyrics__line--active': lyrics.synced && index === activeIndex }"
            :disabled="!lyrics.synced"
            @click="seekToLine(line.timeMs)"
          >
            {{ line.text }}
            <!-- 双语歌词：后端解析双语 LRC 时已把译文合并到该行 translation -->
            <span v-if="line.translation" class="penpot-lyrics__translation">{{ line.translation }}</span>
          </button>
        </div>

        <div v-else class="penpot-lyrics__state">
          <Icon name="music-off" :size="26" />
          <p>{{ t('panel.playTrackToShowLyrics') }}</p>
        </div>
      </div>
    </section>
  </div>
</template>

<style scoped>
/* 滑入滑出：外壳用 <Transition name="penpot-lyric"> 包裹本组件，
   scrim 淡入淡出 + 舞台轻微上滑 */
.penpot-lyric-enter-active,
.penpot-lyric-leave-active {
  transition: opacity var(--duration-slow) var(--ease-standard);
}

.penpot-lyric-enter-active .penpot-lyrics__stage,
.penpot-lyric-leave-active .penpot-lyrics__stage {
  transition: transform var(--duration-slow) var(--ease-emphasized);
}

.penpot-lyric-enter-from,
.penpot-lyric-leave-to {
  opacity: 0;
}

.penpot-lyric-enter-from .penpot-lyrics__stage,
.penpot-lyric-leave-to .penpot-lyrics__stage {
  transform: translateY(24px);
}

.penpot-lyrics {
  position: fixed;
  inset: 0;
  /* 全屏覆盖层使用 --z-modal 级 */
  z-index: var(--z-modal);
}

.penpot-lyrics__scrim {
  position: absolute;
  inset: 0;
  background-color: var(--color-overlay-strong);
}

.penpot-lyrics__stage {
  position: relative;
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  height: 100%;
}

.penpot-lyrics__close {
  position: absolute;
  top: var(--space-3);
  right: var(--space-3);
  z-index: 1;
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h-lg);
  height: var(--size-control-h-lg);
  color: var(--color-text-secondary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  transition: var(--transition-colors);
}

.penpot-lyrics__close:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

/* ---- 左半 ---- */
.penpot-lyrics__left {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-4);
  min-width: 0;
  min-height: 0;
  padding: var(--space-8) var(--space-6);
}

.penpot-lyrics__cover {
  /* 交付包画板：大封面 380px（theme.css 无对应尺寸 token，按规格固定） */
  width: 380px;
  height: 380px;
  max-width: 100%;
  object-fit: cover;
  border-radius: var(--radius-lg);
  box-shadow: var(--shadow-elevation-3);
}

.penpot-lyrics__cover--empty {
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--color-text-tertiary);
  background: var(--color-cover-placeholder);
}

.penpot-lyrics__meta {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-1);
  max-width: 100%;
  text-align: center;
}

.penpot-lyrics__title {
  margin: 0;
  max-width: 100%;
  overflow: hidden;
  font-size: var(--font-size-lg);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.penpot-lyrics__title--idle {
  color: var(--color-text-tertiary);
  font-weight: var(--font-weight-regular);
}

.penpot-lyrics__artist {
  margin: 0;
  max-width: 100%;
  overflow: hidden;
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.penpot-lyrics__wave {
  width: min(480px, 100%);
}

.penpot-lyrics__transport {
  display: flex;
  align-items: center;
  gap: var(--space-4);
}

.penpot-lyrics__ctl {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h-lg);
  height: var(--size-control-h-lg);
  color: var(--color-text-secondary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  transition: var(--transition-colors);
}

.penpot-lyrics__ctl:hover:not(:disabled) {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.penpot-lyrics__ctl:disabled {
  color: var(--color-text-disabled);
  cursor: default;
}

.penpot-lyrics__play {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 56px;
  height: 56px;
  color: var(--color-on-brand);
  background-color: var(--color-brand-solid);
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  transition: var(--transition-colors);
}

.penpot-lyrics__play:hover:not(:disabled) {
  background-color: var(--color-brand-hover);
}

.penpot-lyrics__play:disabled {
  color: var(--color-text-disabled);
  background-color: var(--color-bg-hover);
  cursor: default;
}

/* ---- 右半 ---- */
.penpot-lyrics__right {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
}

.penpot-lyrics__state {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-3);
  padding: var(--space-8) var(--space-4);
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
  text-align: center;
}

.penpot-lyrics__lines {
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  padding: 30% var(--space-4);
  overflow-y: auto;
  scrollbar-width: thin;
}

.penpot-lyrics__line {
  padding: var(--space-1) var(--space-2);
  font: inherit;
  font-size: var(--font-size-base);
  line-height: var(--line-height-md);
  color: var(--color-text-secondary);
  text-align: left;
  background: transparent;
  border: 0;
  border-radius: var(--radius-sm);
  cursor: pointer;
  transition: color var(--transition-colors), font-size var(--transition-colors);
}

.penpot-lyrics__line:hover:not(:disabled) {
  color: var(--color-text-primary);
}

.penpot-lyrics__line:disabled {
  cursor: default;
}

/* 当前行 accent 高亮放大 */
.penpot-lyrics__line--active {
  font-size: var(--font-size-lg);
  font-weight: var(--font-weight-semibold);
  color: var(--color-brand);
}

.penpot-lyrics__translation {
  display: block;
  margin-top: 2px;
  font-size: 0.85em;
  font-weight: var(--font-weight-regular);
  color: var(--color-text-tertiary);
  opacity: 0.82;
}
</style>
