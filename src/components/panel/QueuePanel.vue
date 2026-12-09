<script setup lang="ts">
/**
 * 右面板 · 播放队列页签
 *
 * 渲染 player store 的 currentContext.trackIds；当前曲目高亮；
 * 双击某行以同一上下文从该曲目开始播放（playFromContext）；
 * 行尾 × 按钮从队列移除该项（移除当前播放曲目不打断播放）。
 */
import { computed, ref } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useSyncPromptStore } from '../../stores/syncPrompt'
import { PLATFORM_CAPS } from '../../utils/platform'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'

const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const { snapshot, currentContext, queueTrackIds, currentIndex } = storeToRefs(playerStore)
const syncPromptStore = useSyncPromptStore()
const { offer } = storeToRefs(syncPromptStore)

interface QueueRow {
  id: string
  title: string
  artist: string
  missing: boolean
}

const rows = computed<QueueRow[]>(() =>
  queueTrackIds.value.map((id) => {
    const track = libraryStore.getTrack(id)
    return {
      id,
      title: track?.title ?? t('queue.unknownTrack'),
      artist: track ? track.artists.join(' / ') : t('queue.missingTrack'),
      missing: !track,
    }
  }),
)

const contextName = computed(() => {
  switch (currentContext.value?.source) {
    case 'album':
      return t('queue.contextAlbum')
    case 'artist':
      return t('queue.contextArtist')
    case 'playlist':
      return t('queue.contextPlaylist')
    case 'search':
      return t('queue.contextSearch')
    default:
      return t('queue.contextLibrary')
  }
})

function playAt(rowId: string): void {
  if (!currentContext.value) return
  void playerStore.playFromContext(rowId, { ...currentContext.value })
}

/** 从队列移除指定下标的曲目（当前播放曲目被移除时播放不受影响） */
function removeFromQueue(index: number): void {
  void playerStore.removeFromQueue(index)
}

/** 拖放排序：dragstart 记源下标，drop 时调用后端 move_in_queue */
const dragFrom = ref<number | null>(null)
const dragOver = ref<number | null>(null)

function onDragStart(event: DragEvent, index: number): void {
  if (!event.dataTransfer) return
  dragFrom.value = index
  event.dataTransfer.effectAllowed = 'move'
  // Firefox 需要设置数据才能启动拖拽
  event.dataTransfer.setData('text/plain', String(index))
}

function onDragOver(event: DragEvent, index: number): void {
  if (dragFrom.value === null) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
  dragOver.value = index
}

function onDrop(event: DragEvent, index: number): void {
  event.preventDefault()
  const from = dragFrom.value
  dragFrom.value = null
  dragOver.value = null
  if (from === null || from === index) return
  void playerStore.moveInQueue(from, index)
}

function onDragEnd(): void {
  dragFrom.value = null
  dragOver.value = null
}

/** 触屏无 HTML5 DnD：用上移/下移按钮调用同一个 moveInQueue */
function moveBy(index: number, delta: number): void {
  const to = index + delta
  if (to < 0 || to >= rows.value.length) return
  void playerStore.moveInQueue(index, to)
}
</script>

<template>
  <div class="queue-panel">
    <div class="queue-panel__head">
      <span class="queue-panel__name">{{ t('queue.title', { context: contextName }) }}</span>
      <span class="queue-panel__count">{{ t('queue.trackCount', { count: rows.length }) }}</span>
    </div>

    <div v-if="rows.length === 0" class="queue-panel__empty">
      <Icon name="queue" :size="26" />
      <p>{{ t('queue.empty') }}</p>
      <p class="queue-panel__empty-hint">{{ t('queue.emptyHint') }}</p>
    </div>

    <ul v-else class="queue-panel__list">
      <li
        v-for="(row, index) in rows"
        :key="`${row.id}-${index}`"
        class="queue-item"
        :class="{
          'queue-item--dragging': dragFrom === index,
          'queue-item--drop-target': dragOver === index && dragFrom !== index,
        }"
        :draggable="PLATFORM_CAPS.dragDrop"
        @dragstart="onDragStart($event, index)"
        @dragover="onDragOver($event, index)"
        @drop="onDrop($event, index)"
        @dragend="onDragEnd"
      >
        <button
          type="button"
          class="queue-row"
          :class="{ 'queue-row--current': row.id === snapshot.trackId, 'queue-row--missing': row.missing }"
          :title="t('queue.playTitle', { title: row.title })"
          @dblclick="playAt(row.id)"
        >
          <span class="queue-row__index">
            <Icon v-if="row.id === snapshot.trackId && snapshot.status === 'playing'" name="loader" :size="13" spin />
            <template v-else>{{ index + 1 }}</template>
          </span>
          <span class="queue-row__text">
            <span class="queue-row__title">{{ row.title }}</span>
            <span class="queue-row__artist">{{ row.artist }}</span>
          </span>
          <span
            v-if="index === currentIndex"
            class="queue-row__badge"
            :aria-label="t('queue.nowPlaying')"
          ></span>
          <span
            v-if="offer && offer.canonicalId === row.id"
            class="queue-row__resume"
            :title="t('lab.syncResume.queueBadge')"
            :aria-label="t('lab.syncResume.iconLabel')"
          >
            <Icon name="sync-resume" :size="13" state="resuming" />
          </span>
        </button>
        <button
          v-if="!PLATFORM_CAPS.dragDrop"
          type="button"
          class="queue-row__move queue-row__move--up"
          :aria-label="t('queue.moveUp')"
          :disabled="index === 0"
          @click.stop="moveBy(index, -1)"
        >
          <Icon name="arrow-up" :size="12" />
        </button>
        <button
          v-if="!PLATFORM_CAPS.dragDrop"
          type="button"
          class="queue-row__move queue-row__move--down"
          :aria-label="t('queue.moveDown')"
          :disabled="index === rows.length - 1"
          @click.stop="moveBy(index, 1)"
        >
          <Icon name="arrow-down" :size="12" />
        </button>
        <button
          type="button"
          class="queue-row__remove"
          :aria-label="t('queue.remove')"
          :title="t('queue.removeTitle', { title: row.title })"
          @click.stop="removeFromQueue(index)"
        >
          <Icon name="x" :size="12" />
        </button>
      </li>
    </ul>
  </div>
</template>

<style scoped>
.queue-panel {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
}

.queue-panel__head {
  flex: 0 0 auto;
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  padding: var(--space-2) var(--space-3) var(--space-3);
}

.queue-panel__name {
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
}

.queue-panel__count {
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-tertiary);
}

.queue-panel__list {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  margin: 0;
  padding: 0 var(--space-2) var(--space-3);
  list-style: none;
  scrollbar-width: thin;
}

.queue-row {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  width: 100%;
  padding: var(--space-1) var(--space-2);
  text-align: left;
  background: transparent;
  border: none;
  border-left: 3px solid transparent;
  border-radius: var(--radius-xs);
  cursor: pointer;
}

.queue-row:hover {
  background-color: var(--color-bg-hover);
}

.queue-row--current {
  border-left-color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.queue-row__index {
  flex: 0 0 var(--size-control-h);
  width: var(--size-control-h);
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.queue-row--current .queue-row__index {
  color: var(--color-brand);
}

.queue-row__text {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
}

.queue-row__title {
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.queue-row--current .queue-row__title {
  color: var(--color-brand);
}

.queue-row__artist {
  overflow: hidden;
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-tertiary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.queue-row--missing .queue-row__title,
.queue-row--missing .queue-row__artist {
  color: var(--color-text-disabled);
}

.queue-row__badge {
  flex: 0 0 auto;
  width: 6px;
  height: 6px;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}

.queue-row__resume {
  flex: 0 0 auto;
  display: inline-flex;
  align-items: center;
}

.queue-row__remove {
  position: absolute;
  top: 50%;
  right: var(--space-2);
  z-index: 1;
  display: none;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  padding: 0;
  color: var(--color-text-tertiary);
  background: transparent;
  border: none;
  border-radius: var(--radius-xs);
  transform: translateY(-50%);
  cursor: pointer;
}

.queue-item {
  position: relative;
}
.queue-item--dragging {
  opacity: 0.45;
}
.queue-item--drop-target::before {
  content: '';
  position: absolute;
  left: 0;
  right: 0;
  top: -1px;
  height: 2px;
  background: var(--color-accent, var(--color-primary, #5b8def));
  pointer-events: none;
  z-index: 1;
}

.queue-item:hover .queue-row__remove,
.queue-row__remove:focus-visible {
  display: flex;
}

/* 触屏：上移/下移常显，替代不可用的 HTML5 拖放 */
.queue-row__move {
  position: absolute;
  top: 50%;
  right: var(--space-2);
  transform: translateY(-50%);
  z-index: 1;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  padding: 0;
  color: var(--color-text-tertiary);
  background: transparent;
  border: none;
  cursor: pointer;
}
.queue-row__move:disabled {
  opacity: 0.3;
}
.queue-row__move--up {
  right: calc(var(--space-2) + 22px);
}
.queue-row__move--down {
  right: var(--space-2);
}

.queue-row__remove:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.queue-panel__empty {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
  padding: var(--space-6) var(--space-3);
  color: var(--color-text-tertiary);
  font-size: var(--font-size-xs);
  text-align: center;
}

.queue-panel__empty-hint {
  margin: 0;
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-disabled);
}
</style>
