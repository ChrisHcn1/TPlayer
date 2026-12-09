<script setup lang="ts">
/**
 * 搜索结果（/search?q=）：标题栏提交或 Ctrl+K 无命中回车后进入。
 * 展示命中曲目；专辑 / 艺术家 / 歌单的直达在命令浮层内完成。
 */
import { computed, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { useLibraryStore } from '../stores/library'
import { useTrackSelection } from '../composables/useTrackSelection'
import type { PlayContext, Track } from '../types'
import { libraryService } from '../services/library'
import ListToolbar from '../components/library/ListToolbar.vue'
import TrackList from '../components/library/TrackList.vue'
import SelectionBar from '../components/library/SelectionBar.vue'
import EmptyState from '../components/common/EmptyState.vue'
import { t } from '../i18n'

const route = useRoute()
const router = useRouter()
const libraryStore = useLibraryStore()

const keyword = ref(String(route.query.q ?? ''))

watch(
  () => route.query.q,
  (q) => {
    keyword.value = String(q ?? '')
  },
)

/** 路由只在显式提交（回车）时回写：输入防抖期间不再额外触发一次导航 + 全库过滤 */
function onKeywordSubmit(value: string): void {
  const trimmed = value.trim()
  router.replace({ name: 'search', query: trimmed ? { q: trimmed } : {} })
}

/** 后端 FTS5 搜索结果（异步）；失败时保留本地过滤兜底 */
const ftsResults = ref<Track[] | null>(null)
let searchSeq = 0

async function runFtsSearch(q: string): Promise<void> {
  const seq = ++searchSeq
  if (!q) {
    ftsResults.value = []
    return
  }
  try {
    const results = await libraryService.search(q, 500)
    if (seq === searchSeq) ftsResults.value = results
  } catch {
    // 后端不可用（旧版客户端 / Web 降级）：回退本地过滤
    if (seq === searchSeq) ftsResults.value = null
  }
}

watch(keyword, (v) => void runFtsSearch(v.trim()), { immediate: true })

const displayedTracks = computed<Track[]>(() => {
  const q = keyword.value.trim()
  if (!q) return []
  if (ftsResults.value !== null) return ftsResults.value
  return libraryStore.filterTracks(libraryStore.tracks, q)
})

const buildContext = (): PlayContext => ({
  source: 'search',
  sourceId: null,
  trackIds: displayedTracks.value.map((track) => track.id),
})

const { selectedIds, count, allFavorited, clear, play, favorite, remove, addToPlaylist } =
  useTrackSelection(displayedTracks, buildContext)
</script>

<template>
  <section class="view">
    <ListToolbar
      :title="t('search.title')"
      :subtitle="
        keyword.trim()
          ? t('search.resultSubtitle', { keyword: keyword.trim(), count: displayedTracks.length })
          : t('search.promptSubtitle')
      "
      v-model:keyword="keyword"
      @submit-keyword="onKeywordSubmit"
      :filter-placeholder="t('search.filterPlaceholder')"
    />

    <EmptyState
      v-if="!keyword.trim()"
      icon="search"
      :title="t('search.emptyTitle')"
      :description="t('search.emptyDescription')"
    />
    <EmptyState
      v-else-if="displayedTracks.length === 0"
      icon="search"
      :title="t('common.noMatch')"
      :description="t('search.noMatchDescription')"
    />
    <template v-else>
      <TrackList
        :tracks="displayedTracks"
        source="search"
        v-model:selected-ids="selectedIds"
      />
      <SelectionBar
        :count="count"
        :all-favorited="allFavorited"
        @play="play"
        @add-playlist="addToPlaylist"
        @favorite="favorite"
        @remove="remove"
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
  /* 触屏外壳页头已显示同名标题：隐藏工具条大标题，把行宽让给关键词副标题 */
  .view :deep(.list-toolbar__title) {
    display: none;
  }

  /* 「关键词 · N 首」副标题较长，窄屏允许折行 */
  .view :deep(.list-toolbar__subtitle) {
    white-space: normal;
  }

  /* 筛选框加高到触摸尺寸（--size-control-h-lg ≥ 40px） */
  .view :deep(.list-toolbar__right .search-box) {
    height: var(--size-control-h-lg);
  }

  /* 多选浮条按钮桌面端偏小，触屏放大 */
  .view :deep(.selection-bar__btn) {
    min-height: var(--size-control-h-lg);
  }
}
</style>
