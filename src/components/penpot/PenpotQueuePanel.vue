<script setup lang="ts">
/**
 * Penpot 外壳·播放队列浮层
 *
 * 播放条队列按钮唤起：右侧 420px 面板从右滑出（fixed + 半透明 scrim，点 scrim 关闭）。
 * 结构：头部（播放队列 + 关闭键）→ 正在播放块（大封面 + 曲名 + 徽标 + 迷你进度）→
 * 分区标题（顺序播放 · N 首，键集合一致性约束下用既有键组合表达「接下来播放」）→
 * 队列行列表（序号 / 曲名 / 歌手 / 时长，playing 行 accent 高亮，hover 显移除键）。
 * 行点击播放与 RightPanel 队列同款调用（playFromContext 沿用当前上下文）。
 */
import { computed } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useNowPlaying } from './useNowPlaying'
import { formatMs, progressRatio } from '../../utils/format'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'
import AudioQualityBadge from '../common/AudioQualityBadge.vue'
import defaultCover from '../../assets/default-cover.svg'

const emit = defineEmits<{ (e: 'close'): void }>()

const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const { snapshot, currentContext, queueTrackIds } = storeToRefs(playerStore)
const { coverUrl, track, isPlaying, quality, qualityTitle, qualityLabel } = useNowPlaying()

/** 正在播放块迷你进度比例 */
const miniRatio = computed(() =>
  progressRatio(snapshot.value.positionMs, snapshot.value.durationMs),
)

interface QueueRow {
  id: string
  /** 在队列中的原始下标（removeFromQueue 按下标移除） */
  index: number
  title: string
  artist: string
  durationText: string
  missing: boolean
  playing: boolean
}

const rows = computed<QueueRow[]>(() =>
  queueTrackIds.value.map((id, index) => {
    const row = libraryStore.getTrack(id)
    return {
      id,
      index,
      title: row?.title ?? t('queue.unknownTrack'),
      artist: row ? row.artists.join(' / ') : t('queue.missingTrack'),
      durationText: row ? formatMs(row.duration * 1000) : '',
      missing: !row,
      playing: id === snapshot.value.trackId,
    }
  }),
)

/** 行点击播放：与 RightPanel 队列同款调用（沿用当前上下文，从该曲目起播） */
function playAt(rowId: string): void {
  if (!currentContext.value) return
  void playerStore.playFromContext(rowId, { ...currentContext.value })
}

/** 从队列移除指定下标的曲目（移除当前播放曲目不打断播放） */
function removeFromQueue(index: number): void {
  void playerStore.removeFromQueue(index)
}
</script>

<template>
  <div class="penpot-queue" role="dialog" :aria-label="t('player.queuePanel')">
    <div class="penpot-queue__scrim" aria-hidden="true" @click="emit('close')" />

    <aside class="penpot-queue__panel">
      <header class="penpot-queue__head">
        <h2 class="penpot-queue__title">{{ t('player.queuePanel') }}</h2>
        <button
          type="button"
          class="penpot-queue__icon-btn"
          :aria-label="t('common.close')"
          :title="t('common.close')"
          @click="emit('close')"
        >
          <Icon name="close" :size="16" />
        </button>
      </header>

      <!-- 正在播放块 -->
      <div v-if="track" class="penpot-queue__now">
        <img
          class="penpot-queue__now-cover"
          :src="coverUrl ?? defaultCover"
          :alt="track.title"
          draggable="false"
        />
        <div class="penpot-queue__now-text">
          <p class="penpot-queue__now-caption">{{ t('queue.nowPlaying') }}</p>
          <div class="penpot-queue__now-row">
            <p class="penpot-queue__now-title" :title="track.title">{{ track.title }}</p>
            <AudioQualityBadge
              v-if="quality"
              :level="quality"
              :label="qualityLabel"
              :title="qualityTitle"
              class="penpot-queue__now-badge"
            />
          </div>
          <p class="penpot-queue__now-artist">{{ track.artists.join(' / ') }}</p>
          <div class="penpot-queue__now-progress" aria-hidden="true">
            <span class="penpot-queue__now-fill" :style="{ width: `${miniRatio * 100}%` }" />
          </div>
        </div>
      </div>

      <!-- 分区标题：顺序播放 · N 首（表达「接下来播放」语义，全部复用既有键） -->
      <div class="penpot-queue__section">
        <Icon name="next" :size="14" />
        <span>{{ t('player.modeOrder') }}</span>
        <span aria-hidden="true">·</span>
        <span class="u-tabular">{{ t('queue.trackCount', { count: rows.length }) }}</span>
      </div>

      <div v-if="rows.length === 0" class="penpot-queue__empty">
        <Icon name="queue" :size="26" />
        <p>{{ t('queue.empty') }}</p>
        <p class="penpot-queue__empty-hint">{{ t('queue.emptyHint') }}</p>
      </div>

      <ul v-else class="penpot-queue__list">
        <li v-for="row in rows" :key="`${row.id}-${row.index}`" class="penpot-queue__item">
          <button
            type="button"
            class="penpot-queue__row"
            :class="{
              'penpot-queue__row--playing': row.playing,
              'penpot-queue__row--missing': row.missing,
            }"
            :title="t('queue.playTitle', { title: row.title })"
            @click="playAt(row.id)"
          >
            <span class="penpot-queue__row-index u-tabular">
              <Icon v-if="row.playing && isPlaying" name="loader" :size="13" spin />
              <template v-else>{{ row.index + 1 }}</template>
            </span>
            <span class="penpot-queue__row-text">
              <span class="penpot-queue__row-title">{{ row.title }}</span>
              <span class="penpot-queue__row-artist">{{ row.artist }}</span>
            </span>
            <span v-if="row.durationText" class="penpot-queue__row-time u-tabular">{{ row.durationText }}</span>
          </button>
          <button
            type="button"
            class="penpot-queue__remove"
            :aria-label="t('queue.remove')"
            :title="t('queue.removeTitle', { title: row.title })"
            @click.stop="removeFromQueue(row.index)"
          >
            <Icon name="x" :size="12" />
          </button>
        </li>
      </ul>
    </aside>
  </div>
</template>

<style scoped>
/* 滑入滑出：外壳用 <Transition name="penpot-slide"> 包裹本组件，
   过渡类落在本组件根元素上，scrim 淡入淡出 + 面板从右滑出 */
.penpot-slide-enter-active,
.penpot-slide-leave-active {
  transition: opacity var(--duration-base) var(--ease-standard);
}

.penpot-slide-enter-active .penpot-queue__panel,
.penpot-slide-leave-active .penpot-queue__panel {
  transition: transform var(--duration-slow) var(--ease-emphasized);
}

.penpot-slide-enter-from,
.penpot-slide-leave-to {
  opacity: 0;
}

.penpot-slide-enter-from .penpot-queue__panel,
.penpot-slide-leave-to .penpot-queue__panel {
  transform: translateX(100%);
}

.penpot-queue {
  position: fixed;
  inset: 0;
  /* 高于内容与播放条、低于全局模态框 */
  z-index: var(--z-dropdown);
  display: flex;
  justify-content: flex-end;
}

.penpot-queue__scrim {
  position: absolute;
  inset: 0;
  background-color: var(--color-bg-scrim);
}

.penpot-queue__panel {
  position: relative;
  display: flex;
  flex-direction: column;
  width: var(--size-panel-w-max);
  max-width: 92vw;
  height: 100%;
  background-color: var(--color-bg-elevated);
  border-left: 1px solid var(--color-border-subtle);
  box-shadow: var(--shadow-elevation-4);
}

.penpot-queue__head {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: space-between;
  min-height: var(--size-toolbar-h);
  padding: var(--space-2) var(--space-3);
  border-bottom: 1px solid var(--color-border-subtle);
}

.penpot-queue__title {
  margin: 0;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
}

.penpot-queue__icon-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  color: var(--color-text-tertiary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-sm);
  cursor: pointer;
  transition: var(--transition-colors);
}

.penpot-queue__icon-btn:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

/* ---- 正在播放块 ---- */
.penpot-queue__now {
  flex: 0 0 auto;
  display: flex;
  gap: var(--space-3);
  padding: var(--space-3);
  border-bottom: 1px solid var(--color-border-subtle);
}

.penpot-queue__now-cover {
  flex: 0 0 auto;
  width: 88px;
  height: 88px;
  object-fit: cover;
  border-radius: var(--radius-lg);
  background: var(--color-cover-placeholder);
  box-shadow: var(--shadow-elevation-2);
}

.penpot-queue__now-text {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: var(--space-1);
}

.penpot-queue__now-caption {
  margin: 0;
  font-size: var(--font-size-2xs);
  color: var(--color-text-tertiary);
}

.penpot-queue__now-row {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.penpot-queue__now-title {
  flex: 1 1 auto;
  min-width: 0;
  margin: 0;
  overflow: hidden;
  font-size: var(--font-size-md);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.penpot-queue__now-badge {
  flex: 0 0 auto;
}

.penpot-queue__now-artist {
  margin: 0;
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.penpot-queue__now-progress {
  height: 3px;
  margin-top: var(--space-1);
  overflow: hidden;
  background-color: var(--color-bg-hover);
  border-radius: var(--radius-full);
}

.penpot-queue__now-fill {
  display: block;
  height: 100%;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
  transition: width 250ms linear;
}

/* ---- 分区标题 ---- */
.penpot-queue__section {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: var(--space-1);
  padding: var(--space-3) var(--space-3) var(--space-1);
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-tertiary);
}

/* ---- 队列列表 ---- */
.penpot-queue__list {
  flex: 1 1 auto;
  min-height: 0;
  margin: 0;
  padding: 0 var(--space-2) var(--space-3);
  overflow-y: auto;
  list-style: none;
  scrollbar-width: thin;
}

.penpot-queue__item {
  position: relative;
}

.penpot-queue__row {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  width: 100%;
  padding: var(--space-1) var(--space-2);
  text-align: left;
  background: transparent;
  border: 0;
  border-left: 3px solid transparent;
  border-radius: var(--radius-sm);
  cursor: pointer;
  transition: var(--transition-colors);
}

.penpot-queue__row:hover {
  background-color: var(--color-bg-hover);
}

/* 正在播放行 accent 高亮 */
.penpot-queue__row--playing {
  border-left-color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.penpot-queue__row--playing .penpot-queue__row-title {
  color: var(--color-brand);
}

.penpot-queue__row--missing .penpot-queue__row-title,
.penpot-queue__row--missing .penpot-queue__row-artist {
  color: var(--color-text-disabled);
}

.penpot-queue__row-index {
  flex: 0 0 var(--size-control-h);
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.penpot-queue__row--playing .penpot-queue__row-index {
  color: var(--color-brand);
}

.penpot-queue__row-text {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
}

.penpot-queue__row-title {
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.penpot-queue__row-artist {
  overflow: hidden;
  font-size: var(--font-size-2xs);
  color: var(--color-text-tertiary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.penpot-queue__row-time {
  flex: 0 0 auto;
  font-size: var(--font-size-2xs);
  color: var(--color-text-tertiary);
}

/* hover 显移除键 */
.penpot-queue__remove {
  position: absolute;
  top: 50%;
  right: var(--space-2);
  z-index: 1;
  display: none;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  padding: 0;
  color: var(--color-text-tertiary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-xs);
  transform: translateY(-50%);
  cursor: pointer;
}

.penpot-queue__item:hover .penpot-queue__remove,
.penpot-queue__remove:focus-visible {
  display: flex;
}

.penpot-queue__remove:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

/* ---- 空态 ---- */
.penpot-queue__empty {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
  padding: var(--space-6) var(--space-3);
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
  text-align: center;
}

.penpot-queue__empty-hint {
  margin: 0;
  font-size: var(--font-size-2xs);
  color: var(--color-text-disabled);
}
</style>
