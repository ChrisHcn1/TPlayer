<script setup lang="ts">
/** 播放队列卡片：当前播放上下文的曲目列表（复用 player store + library） */
import { computed } from 'vue'
import { storeToRefs } from 'pinia'
import { usePlayerStore } from '../../../stores/player'
import { useLibraryStore } from '../../../stores/library'
import { formatMs } from '../../../utils/format'
import { t } from '../../../i18n'
import Icon from '../../../components/common/Icon.vue'

const player = usePlayerStore()
const library = useLibraryStore()
const { queueTrackIds, currentContext, snapshot } = storeToRefs(player)

const rows = computed(() =>
  queueTrackIds.value.map((id) => library.getTrack(id)).filter((track) => !!track),
)

const sourceName = computed(() => {
  const src = currentContext.value?.source
  if (!src) return t('lab.workspace.queueEmpty')
  const keys: Record<string, string> = {
    library: 'lab.workspace.queueLibrary',
    album: 'lab.workspace.queueAlbum',
    artist: 'lab.workspace.queueArtist',
    playlist: 'lab.workspace.queuePlaylist',
    search: 'lab.workspace.queueSearch',
  }
  return t(keys[src] || 'lab.workspace.queue')
})

function playAt(id: string): void {
  if (!currentContext.value) return
  void player.playFromContext(id, { ...currentContext.value })
}

function removeAt(index: number): void {
  void player.removeFromQueue(index)
}

function isCurrent(id: string): boolean {
  return snapshot.value.trackId === id
}
</script>

<template>
  <div class="que">
    <div class="que__head">
      <Icon name="queue" :size="14" />
      <span>{{ sourceName }} · {{ rows.length }}</span>
    </div>
    <div v-if="rows.length === 0" class="que__empty">{{ t('lab.workspace.queueEmpty') }}</div>
    <div v-else class="que__list">
      <div
        v-for="(track, idx) in rows"
        :key="track.id"
        class="que__row"
        :class="{ 'que__row--current': isCurrent(track.id) }"
        @dblclick="playAt(track.id)"
      >
        <span class="que__num">{{ idx + 1 }}</span>
        <div class="que__meta">
          <div class="que__title" :title="track.title">{{ track.title }}</div>
          <div class="que__artist" :title="track.artists?.join(' / ') || ''">
            {{ track.artists?.join(' / ') || '—' }}
          </div>
        </div>
        <span class="que__dur">{{ formatMs((track.duration || 0) * 1000) }}</span>
        <button
          class="que__remove"
          :aria-label="t('lab.workspace.removeFromQueue')"
          @click.stop="removeAt(idx)"
        >
          <Icon name="x" :size="12" />
        </button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.que {
  height: 100%;
  display: flex;
  flex-direction: column;
  min-height: 0;
}
.que__head {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
  padding-bottom: 8px;
  border-bottom: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.08));
  flex-shrink: 0;
}
.que__empty {
  margin: auto;
  font-size: 12px;
  color: var(--color-text-secondary, #9aa4b2);
}
.que__list {
  flex: 1;
  overflow-y: auto;
  min-height: 0;
  scrollbar-width: thin;
}
.que__row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 4px;
  border-radius: 6px;
  font-size: 12px;
  cursor: default;
}
.que__row:hover {
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.04));
}
.que__row--current .que__title {
  color: var(--color-brand, #7a95ff);
  font-weight: 600;
}
.que__num {
  width: 18px;
  text-align: right;
  color: var(--color-text-tertiary, #6b7280);
  font-variant-numeric: tabular-nums;
  flex-shrink: 0;
}
.que__meta {
  flex: 1;
  min-width: 0;
}
.que__title,
.que__artist {
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.que__artist {
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
  margin-top: 2px;
}
.que__dur {
  font-size: 11px;
  color: var(--color-text-tertiary, #6b7280);
  font-variant-numeric: tabular-nums;
  flex-shrink: 0;
}
.que__remove {
  display: inline-flex;
  padding: 2px;
  border: none;
  background: transparent;
  color: var(--color-text-tertiary, #6b7280);
  cursor: pointer;
  opacity: 0;
}
.que__row:hover .que__remove {
  opacity: 1;
}
.que__remove:hover {
  color: var(--color-danger, #f87171);
}
</style>