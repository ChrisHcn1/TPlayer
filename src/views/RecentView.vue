<script setup lang="ts">
/**
 * 最近播放（/recent）：按最近播放时间倒序，上限 200（library store 已去重失效 id）。
 */
import { computed, ref } from 'vue'

import { useLibraryStore } from '../stores/library'
import { useSettingsStore } from '../stores/settings'
import { useTrackActions } from '../composables/useTrackActions'
import LibrarySetupGuide from '../components/library/LibrarySetupGuide.vue'
import { useTrackSelection } from '../composables/useTrackSelection'
import type { PlayContext } from '../types'
import ListToolbar from '../components/library/ListToolbar.vue'
import TrackList from '../components/library/TrackList.vue'
import SelectionBar from '../components/library/SelectionBar.vue'
import BaseButton from '../components/common/BaseButton.vue'
import Icon from '../components/common/Icon.vue'
import EmptyState from '../components/common/EmptyState.vue'
import { t } from '../i18n'

const libraryStore = useLibraryStore()
const settingsStore = useSettingsStore()
const { playTracks } = useTrackActions()

const hasLibraryDirs = computed(() => settingsStore.libraryDirs.length > 0)

const keyword = ref('')
const displayedTracks = computed(() =>
  libraryStore.filterTracks(libraryStore.recentTracks, keyword.value),
)

const buildContext = (): PlayContext => ({
  source: 'library',
  sourceId: null,
  trackIds: displayedTracks.value.map((track) => track.id),
})

const { selectedIds, count, clear, play, favorite, addToPlaylist } = useTrackSelection(
  displayedTracks,
  buildContext,
)

function playAll(): void {
  playTracks(displayedTracks.value, { playContext: buildContext() })
}
</script>

<template>
  <section class="view">
    <ListToolbar
      :title="t('nav.recent')"
      :subtitle="t('common.trackCount', { count: displayedTracks.length })"
      v-model:keyword="keyword"
      :filter-placeholder="t('recent.filterPlaceholder')"
    >
      <template #actions>
        <BaseButton size="sm" variant="primary" :disabled="displayedTracks.length === 0" @click="playAll">
          <Icon name="play" :size="14" />
          {{ t('common.playAll') }}
        </BaseButton>
      </template>
    </ListToolbar>

    <LibrarySetupGuide v-if="!hasLibraryDirs" />
    <EmptyState
      v-else-if="displayedTracks.length === 0"
      icon="clock"
      :title="t('recent.emptyTitle')"
      :description="t('recent.emptyDescription')"
    />
    <template v-else>
      <TrackList
        :tracks="displayedTracks"
        source="library"
        v-model:selected-ids="selectedIds"
        :empty-title="t('common.noMatch')"
      />
      <SelectionBar
        :count="count"
        :show-remove="false"
        @play="play"
        @add-playlist="addToPlaylist"
        @favorite="favorite"
        @clear="clear"
      />
    </template>
  </section>
</template>

<style scoped>
.view {
  display: flex;
  flex-direction: column;
  min-height: 100%;
  color: var(--color-text-primary);
}

/* —— 移动端 / 窄屏（TouchShell 复用本视图）：仅样式层适配，桌面布局零改动 —— */
@media (max-width: 640px) {
  /* 触屏外壳页头已显示同名标题：隐藏工具条大标题，避免重复占位 */
  .view :deep(.list-toolbar__title) {
    display: none;
  }

  /* 副标题（曲目数）允许折行 */
  .view :deep(.list-toolbar__subtitle) {
    white-space: normal;
  }

  /* 触屏热区：播放全部按钮抬到 --size-control-h-lg（≥40px） */
  .view :deep(.list-toolbar__actions .btn) {
    min-height: var(--size-control-h-lg);
  }

  /* 筛选框加高到触摸尺寸 */
  .view :deep(.list-toolbar__right .search-box) {
    height: var(--size-control-h-lg);
  }

  /* 多选浮条按钮桌面端偏小，触屏放大 */
  .view :deep(.selection-bar__btn) {
    min-height: var(--size-control-h-lg);
  }
}
</style>
