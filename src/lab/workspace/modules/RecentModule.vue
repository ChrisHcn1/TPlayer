<script setup lang="ts">
/** 最近播放卡片：紧凑列表，双击起播（复用 library store.recentTracks） */
import { computed } from 'vue'
import { useLibraryStore } from '../../../stores/library'
import { usePlayerStore } from '../../../stores/player'
import { t } from '../../../i18n'
import Icon from '../../../components/common/Icon.vue'

const library = useLibraryStore()
const player = usePlayerStore()
const tracks = computed(() => library.recentTracks.slice(0, 30))

function playAt(id: string): void {
  const ids = tracks.value.map((t) => t.id)
  void player.playFromContext(id, { source: 'library', sourceId: null, trackIds: ids })
}
</script>

<template>
  <div class="rc">
    <div v-if="tracks.length === 0" class="rc__empty">
      <Icon name="clock" :size="20" />
      <span>{{ t('lab.workspace.recentEmpty') }}</span>
    </div>
    <div v-else class="rc__list">
      <div
        v-for="(track, idx) in tracks"
        :key="track.id"
        class="rc__row"
        :title="track.title"
        @dblclick="playAt(track.id)"
      >
        <span class="rc__num">{{ idx + 1 }}</span>
        <div class="rc__meta">
          <div class="rc__title">{{ track.title }}</div>
          <div class="rc__artist">{{ track.artists?.join(' / ') || '—' }}</div>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.rc {
  height: 100%;
  min-height: 0;
}
.rc__empty {
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  font-size: 12px;
  color: var(--color-text-secondary, #9aa4b2);
}
.rc__list {
  height: 100%;
  overflow-y: auto;
  scrollbar-width: thin;
}
.rc__row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 4px;
  border-radius: 6px;
  font-size: 12px;
}
.rc__row:hover {
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.04));
  cursor: pointer;
}
.rc__num {
  width: 18px;
  text-align: right;
  color: var(--color-text-tertiary, #6b7280);
  font-variant-numeric: tabular-nums;
  flex-shrink: 0;
}
.rc__meta {
  flex: 1;
  min-width: 0;
}
.rc__title,
.rc__artist {
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.rc__artist {
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
  margin-top: 2px;
}
</style>