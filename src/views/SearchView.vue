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

/** 匹配模式：localStorage 持久化，默认 fuzzy（FTS5 trigram） */
const STORAGE_KEY = 'tplayer:searchMatchMode'
type MatchMode = 'fuzzy' | 'exact'
const matchMode = ref<MatchMode>(
  (localStorage.getItem(STORAGE_KEY) as MatchMode | null) ?? 'fuzzy',
)
watch(matchMode, (v) => localStorage.setItem(STORAGE_KEY, v))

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

/** 后端搜索结果（异步）；失败时保留本地过滤兜底 */
const ftsResults = ref<Track[] | null>(null)
let searchSeq = 0

async function runFtsSearch(q: string): Promise<void> {
  const seq = ++searchSeq
  if (!q) {
    ftsResults.value = []
    return
  }
  try {
    const results = await libraryService.search(q, 500, matchMode.value)
    if (seq === searchSeq) ftsResults.value = results
  } catch {
    // 后端不可用（旧版客户端 / Web 降级）：回退本地过滤
    if (seq === searchSeq) ftsResults.value = null
  }
}

// 关键词或匹配模式变化都触发重新搜索
watch(keyword, (v) => void runFtsSearch(v.trim()), { immediate: true })
watch(matchMode, () => void runFtsSearch(keyword.value.trim()))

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

    <!-- 匹配模式切换：放在标题栏下方/侧栏内，不污染 ListToolbar 组件 -->
    <div class="match-mode" role="group" :aria-label="t('search.matchModeLabel')">
      <button
        class="match-mode__btn"
        :class="{ 'match-mode__btn--active': matchMode === 'fuzzy' }"
        @click="matchMode = 'fuzzy'"
      >
        {{ t('search.modeFuzzy') }}
      </button>
      <button
        class="match-mode__btn"
        :class="{ 'match-mode__btn--active': matchMode === 'exact' }"
        @click="matchMode = 'exact'"
      >
        {{ t('search.modeExact') }}
      </button>
    </div>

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

/* 匹配模式切换控件：与工具条保持视觉连续性，但作为独立层避免耦合 ListToolbar */
.match-mode {
  display: flex;
  gap: 2px;
  padding: 0 var(--space-4);
  margin: 0 0 var(--space-2);
  align-items: center;
}

.match-mode__btn {
  font-size: var(--font-size-xs);
  padding: 2px 10px;
  border-radius: var(--radius-md);
  border: 1px solid var(--color-border-subtle);
  background: transparent;
  color: var(--color-text-tertiary);
  cursor: pointer;
  transition: var(--transition-colors);
}

.match-mode__btn:hover {
  color: var(--color-text-secondary);
  border-color: var(--color-border);
}

.match-mode__btn--active {
  color: var(--color-text-primary);
  background: var(--color-bg-input);
  border-color: var(--color-border);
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

  /* 窄屏时匹配模式切换右对齐、字体放大以便触摸 */
  .match-mode {
    justify-content: flex-end;
    padding: 0 var(--space-3);
  }
  .match-mode__btn {
    font-size: var(--font-size-sm);
    padding: 4px 14px;
    min-height: var(--size-control-h);
  }
}
</style>
