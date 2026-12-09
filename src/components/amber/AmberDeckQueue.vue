<script setup lang="ts">
/**
 * 甲板 · 队列页签（琥珀金外壳·AmberShell）
 *
 * 与右面板队列页签（QueuePanel）同一套 store 接线：
 *  - 逐个 libraryStore.getTrack(id) 渲染 playerStore.queueTrackIds；
 *  - 行点击 playFromContext（以当前上下文从该曲切歌）；当前行金色高亮；
 *  - hover 出移除键 → playerStore.removeFromQueue(index)（移除当前曲不打断播放）。
 * 甲板内不提供拖拽排序（保持甲板轻量，排序仍在右面板 / 列表场景完成）。
 */
import { computed } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'

const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const { snapshot, currentContext, queueTrackIds } = storeToRefs(playerStore)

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

/** 行点击：以当前上下文从该曲目开始播放（与 QueuePanel 同一调用） */
function playAt(rowId: string): void {
  if (!currentContext.value) return
  void playerStore.playFromContext(rowId, { ...currentContext.value })
}

/** hover 移除键：从队列移除该下标曲目 */
function removeAt(index: number): void {
  void playerStore.removeFromQueue(index)
}
</script>

<template>
  <div class="amber-queue">
    <div class="amber-queue__head">
      <span class="amber-queue__name">{{ t('queue.title', { context: contextName }) }}</span>
      <span class="amber-queue__count">{{ t('queue.trackCount', { count: rows.length }) }}</span>
    </div>

    <div v-if="rows.length === 0" class="amber-queue__empty">
      <Icon name="queue" :size="26" />
      <p>{{ t('queue.empty') }}</p>
      <p class="amber-queue__empty-hint">{{ t('queue.emptyHint') }}</p>
    </div>

    <ul v-else class="amber-queue__list u-scroll">
      <li v-for="(row, index) in rows" :key="`${row.id}-${index}`" class="amber-queue__item">
        <button
          type="button"
          class="amber-queue__row"
          :class="{
            'amber-queue__row--current': row.id === snapshot.trackId,
            'amber-queue__row--missing': row.missing,
          }"
          :title="t('queue.playTitle', { title: row.title })"
          @click="playAt(row.id)"
        >
          <span class="amber-queue__index u-tabular">
            <Icon
              v-if="row.id === snapshot.trackId && snapshot.status === 'playing'"
              name="loader"
              :size="13"
              spin
            />
            <template v-else>{{ index + 1 }}</template>
          </span>
          <span class="amber-queue__text">
            <span class="amber-queue__title">{{ row.title }}</span>
            <span class="amber-queue__artist">{{ row.artist }}</span>
          </span>
        </button>
        <button
          type="button"
          class="amber-queue__remove"
          :aria-label="t('queue.remove')"
          :title="t('queue.removeTitle', { title: row.title })"
          @click.stop="removeAt(index)"
        >
          <Icon name="x" :size="12" />
        </button>
      </li>
    </ul>
  </div>
</template>

<style scoped>
.amber-queue {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
}

.amber-queue__head {
  flex: 0 0 auto;
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  padding: 0 var(--space-2) var(--space-2);
}

.amber-queue__name {
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.amber-queue__count {
  flex: 0 0 auto;
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-tertiary);
}

.amber-queue__list {
  flex: 1 1 auto;
  min-height: 0;
  margin: 0;
  padding: 0 var(--space-1) var(--space-2);
  list-style: none;
  scrollbar-width: thin;
}

.amber-queue__item {
  position: relative;
}

.amber-queue__row {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  width: 100%;
  padding: var(--space-1) var(--space-2);
  text-align: left;
  background: transparent;
  border: none;
  border-left: 2px solid transparent;
  border-radius: var(--radius-xs);
  cursor: pointer;
}

.amber-queue__row:hover {
  background-color: var(--color-bg-hover);
}

/* 当前行金色高亮 */
.amber-queue__row--current {
  border-left-color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.amber-queue__index {
  flex: 0 0 22px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-tertiary);
}

.amber-queue__row--current .amber-queue__index {
  color: var(--color-brand);
}

.amber-queue__text {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
}

.amber-queue__title {
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.amber-queue__row--current .amber-queue__title {
  color: var(--color-brand);
}

.amber-queue__artist {
  overflow: hidden;
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-tertiary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.amber-queue__row--missing .amber-queue__title,
.amber-queue__row--missing .amber-queue__artist {
  color: var(--color-text-disabled);
}

/* hover 移除键 */
.amber-queue__remove {
  position: absolute;
  top: 50%;
  right: var(--space-1);
  z-index: 1;
  display: none;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  padding: 0;
  color: var(--color-text-tertiary);
  background: transparent;
  border: none;
  border-radius: var(--radius-xs);
  transform: translateY(-50%);
  cursor: pointer;
}

.amber-queue__item:hover .amber-queue__remove,
.amber-queue__remove:focus-visible {
  display: flex;
}

.amber-queue__remove:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.amber-queue__empty {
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

.amber-queue__empty-hint {
  margin: 0;
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-disabled);
}
</style>
