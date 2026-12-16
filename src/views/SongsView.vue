<script setup lang="ts">
/**
 * 全部歌曲（/songs）
 *
 * 形态（DESIGN §2.4 图 2-4-1）：工具条（播放全部 / 筛选）+ 全量曲目表
 * （sticky 表头、多选、排序、双击播放、右键动作），多选时底部浮 SelectionBar。
 */
import { computed, onActivated, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { useLibraryStore } from '../stores/library'
import { useSettingsStore } from '../stores/settings'
import { PLATFORM_CAPS } from '../utils/platform'
import { useAmberUi } from '../composables/useAmberUi'
import { matchFormatChip, type FormatChipKey } from '../composables/useFormatChip'
import LibrarySetupGuide from '../components/library/LibrarySetupGuide.vue'
import { useTrackActions } from '../composables/useTrackActions'
import { useTrackSelection } from '../composables/useTrackSelection'
import ListToolbar from '../components/library/ListToolbar.vue'
import TrackList from '../components/library/TrackList.vue'
import SelectionBar from '../components/library/SelectionBar.vue'
import TagEditorDialog from '../components/library/TagEditorDialog.vue'
import BatchRenameDialog from '../components/library/BatchRenameDialog.vue'
import BaseButton from '../components/common/BaseButton.vue'
import Icon from '../components/common/Icon.vue'
import EmptyState from '../components/common/EmptyState.vue'
import { t } from '../i18n'

const libraryStore = useLibraryStore()
const settingsStore = useSettingsStore()
const { playTracks } = useTrackActions()
const caps = PLATFORM_CAPS

const hasLibraryDirs = computed(() => settingsStore.libraryDirs.length > 0)

// —— 琥珀金界面（amber-ui）：格式筛选芯片行 ——
// 开关关闭时芯片行不渲染、formatFilter 恒为 'all'，筛选行为与原界面一致。
const amberOn = useAmberUi()
const route = useRoute()
const router = useRouter()
const FORMAT_CHIPS: readonly FormatChipKey[] = ['dsd', 'flac', 'mp3', 'fav']
const isChipKey = (value: unknown): value is FormatChipKey =>
  FORMAT_CHIPS.includes(value as FormatChipKey)
const formatFilter = ref<'all' | FormatChipKey>('all')

/**
 * URL（?format=）→ 状态：/dsd 等入口直达与 keepAlive 复用时重新对齐。
 *
 * A-01（DSD 筛选粘住）：format 参数**一次性消费**——应用到状态后立即从 URL
 * 抹掉，历史项永远干净；此后任何一次回到曲库（无参数）都复位为全库，
 * 深链/精选入口的筛选只在当次的页面内存活，回退不再带出残留筛选。
 */
function syncFormatFromQuery(): void {
  const value = route.query.format
  if (value === undefined) return
  formatFilter.value = typeof value === 'string' && isChipKey(value) ? value : 'all'
  const query = { ...route.query }
  delete query.format
  void router.replace({ path: route.path, query })
}
watch(() => route.query.format, syncFormatFromQuery, { immediate: true })

let firstActivation = true
onActivated(() => {
  // 首次激活发生在 keepAlive 挂载时，挂载期 immediate 已消费过，跳过复位
  // （否则会把刚应用的深链筛选又清掉）。
  if (firstActivation) {
    firstActivation = false
    return
  }
  // 再次回到曲库：无 format 参数 → 复位全库；有则（异常残留）再消费一次。
  if (route.query.format === undefined) formatFilter.value = 'all'
  else syncFormatFromQuery()
})

function setFormatFilter(value: 'all' | FormatChipKey): void {
  formatFilter.value = value
  void router.replace({
    query: { ...route.query, format: value === 'all' ? undefined : value },
  })
}

/** 芯片计数：按全库统计（不受关键词影响，数字稳定可预期） */
const chipCounts = computed(() => {
  let dsd = 0
  let flac = 0
  let mp3 = 0
  let fav = 0
  for (const track of libraryStore.tracks) {
    if (matchFormatChip(track, 'dsd', false)) dsd += 1
    if (track.format === 'flac') flac += 1
    if (track.format === 'mp3') mp3 += 1
    if (libraryStore.isFavorite(track.id)) fav += 1
  }
  return { all: libraryStore.tracks.length, dsd, flac, mp3, fav }
})

const formatChips = computed(() => {
  const counts = chipCounts.value
  return [
    { key: 'all' as const, label: t('songs.chip.all'), count: counts.all },
    { key: 'dsd' as const, label: t('songs.chip.dsd'), count: counts.dsd },
    { key: 'flac' as const, label: t('songs.chip.flac'), count: counts.flac },
    { key: 'mp3' as const, label: t('songs.chip.mp3'), count: counts.mp3 },
    { key: 'fav' as const, label: t('songs.chip.fav'), count: counts.fav },
  ]
})

const keyword = ref('')
/** 流派筛选：'all' = 不限；可选值从曲库现有标签动态提取 */
const genreFilter = ref('all')
/** 最低星级筛选：0 = 不限，1~5 = 至少 n 星 */
const minRating = ref(0)

const genreOptions = computed(() => {
  const set = new Set<string>()
  for (const track of libraryStore.tracks) {
    if (track.genre) set.add(track.genre)
  }
  return [...set].sort((a, b) => a.localeCompare(b))
})

const displayedTracks = computed(() => {
  const matched = libraryStore.filterTracks(libraryStore.tracks, keyword.value)
  const chip = formatFilter.value
  return matched.filter((track) => {
    if (genreFilter.value !== 'all' && track.genre !== genreFilter.value) return false
    if (minRating.value > 0 && (track.rating ?? 0) < minRating.value) return false
    // 琥珀金界面：格式 / 收藏芯片筛选（关闭开关时 chip 恒为 'all'，此谓词不生效）
    if (chip !== 'all' && !matchFormatChip(track, chip, libraryStore.isFavorite(track.id))) {
      return false
    }
    return true
  })
})

const context = () => ({
  source: 'library' as const,
  sourceId: null,
  trackIds: displayedTracks.value.map((track) => track.id),
})

const {
  selectedIds,
  count,
  allFavorited,
  clear,
  play,
  favorite,
  remove,
  addToPlaylist,
} = useTrackSelection(displayedTracks, context)

const tagEditorOpen = ref(false)
const renameOpen = ref(false)
const selectedTracks = computed(() =>
  libraryStore.tracks.filter((track) => selectedIds.value.includes(track.id)),
)
const editableSelectedCount = computed(
  () => selectedTracks.value.filter((track) => !track.isCue && !track.isSacd).length,
)

function playAll(): void {
  playTracks(displayedTracks.value, { playContext: context() })
}
</script>

<template>
  <section class="view">
    <!-- Android：仅在加载 / 扫描时显示状态条；返回主页入口统一由顶栏提供 -->
    <div
      v-if="!caps.desktopLayout && (libraryStore.loading || libraryStore.isScanning)"
      class="songs-mobile-bar"
    >
      <span class="songs-mobile-bar__status" role="status" aria-live="polite">
        <Icon name="loader" :size="16" spin />
        {{ t('android.ui.loadingTracks') }}
      </span>
    </div>

    <ListToolbar
      :title="t('nav.songs')"
      :hide-title="!caps.desktopLayout"
      :subtitle="t('common.trackCount', { count: displayedTracks.length })"
      v-model:keyword="keyword"
      :filter-placeholder="t('songs.filterPlaceholder')"
    >
      <template #actions>
        <BaseButton size="sm" variant="primary" :disabled="displayedTracks.length === 0" @click="playAll">
          <Icon name="play" :size="14" />
          {{ t('common.playAll') }}
        </BaseButton>
      </template>

      <!-- 流派 / 评分筛选放在搜索框旁，与筛选操作聚在一起 -->
      <template #tools>
        <select
          v-model="genreFilter"
          class="songs-filter"
          :aria-label="t('songs.genreFilter')"
          :title="genreOptions.length === 0 ? t('songs.genreEmptyHint') : t('songs.genreFilter')"
        >
          <option value="all">{{ t('songs.allGenres') }}</option>
          <option v-for="genre in genreOptions" :key="genre" :value="genre">{{ genre }}</option>
          <option v-if="genreOptions.length === 0" value="" disabled>{{ t('songs.genreEmptyHint') }}</option>
        </select>
        <select v-model.number="minRating" class="songs-filter" :aria-label="t('songs.ratingFilter')" :title="t('songs.ratingFilterHint')">
          <option :value="0">{{ t('songs.allRatings') }}</option>
          <option v-for="n in 5" :key="n" :value="n">{{ t('songs.ratingAtLeast', { stars: n }) }}</option>
        </select>
      </template>
    </ListToolbar>

    <!-- 琥珀金界面（amber-ui）：格式筛选芯片行（关闭开关时不渲染，布局零变化） -->
    <div
      v-if="amberOn && hasLibraryDirs && !libraryStore.isEmpty"
      class="songs-chipbar"
      role="group"
      :aria-label="t('songs.formatFilter')"
    >
      <button
        v-for="chip in formatChips"
        :key="chip.key"
        type="button"
        class="songs-chip"
        :class="{
          'songs-chip--active': formatFilter === chip.key,
          'songs-chip--dsd': chip.key === 'dsd' && formatFilter === 'dsd',
        }"
        :aria-pressed="formatFilter === chip.key"
        @click="setFormatFilter(chip.key)"
      >
        {{ chip.label }}
        <span class="songs-chip__count">{{ chip.count }}</span>
      </button>
    </div>

    <LibrarySetupGuide v-if="!hasLibraryDirs" />
    <!-- 加载失败优先于空态：否则 refresh 抛错后曲库为空会被误报成「曲库里还没有歌」 -->
    <EmptyState
      v-else-if="libraryStore.error"
      variant="error"
      :title="t('emptyState.error')"
      :description="libraryStore.error"
    >
      <BaseButton size="sm" variant="primary" @click="libraryStore.refresh()">
        <Icon name="refresh" :size="14" />
        {{ t('emptyState.retry') }}
      </BaseButton>
    </EmptyState>
    <EmptyState
      v-else-if="libraryStore.isEmpty"
      icon="music-off"
      :title="t('songs.emptyTitle')"
      :description="t('songs.emptyDescription')"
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
        :all-favorited="allFavorited"
        @play="play"
        @add-playlist="addToPlaylist"
        @favorite="favorite"
        @remove="remove"
        @clear="clear"
      >
        <template #actions>
          <button
            v-if="editableSelectedCount > 0"
            type="button"
            class="songs-selection-action"
            :title="t('tagEditor.batchEdit')"
            @click="tagEditorOpen = true"
          >
            <Icon name="edit" :size="15" />
            <span>{{ t('tagEditor.edit') }}</span>
          </button>
          <button
            v-if="editableSelectedCount > 0 && PLATFORM_CAPS.desktopPaths"
            type="button"
            class="songs-selection-action"
            :title="t('batchRename.title')"
            @click="renameOpen = true"
          >
            <Icon name="edit" :size="15" />
            <span>{{ t('batchRename.title') }}</span>
          </button>
        </template>
      </SelectionBar>
    </template>

    <TagEditorDialog
      :open="tagEditorOpen"
      :tracks="selectedTracks"
      @close="tagEditorOpen = false"
      @saved="clear"
    />
    <BatchRenameDialog
      :open="renameOpen"
      :tracks="selectedTracks"
      @close="renameOpen = false"
      @done="clear"
    />
  </section>
</template>

<style scoped>
.view {
  display: flex;
  flex-direction: column;
  min-height: 100%;
  color: var(--color-text-primary);
}

.songs-mobile-bar {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  flex: 0 0 auto;
  margin-bottom: var(--space-3);
  min-width: 0;
}

.songs-mobile-bar__status {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
}

.songs-filter {
  height: 28px;
  padding: 0 var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-primary);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs);
  cursor: pointer;
}

/* 琥珀金界面：格式筛选芯片行（DSD 芯片激活时用金色徽标变量） */
.songs-chipbar {
  display: flex;
  flex: 0 0 auto;
  flex-wrap: wrap;
  gap: var(--space-2);
  margin-bottom: var(--space-3);
}

.songs-chip {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  min-height: 30px;
  padding: 0 var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  background: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-full);
  cursor: pointer;
  transition:
    background-color var(--transition-colors),
    color var(--transition-colors),
    border-color var(--transition-colors);
}
.songs-chip:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}
.songs-chip--active {
  color: var(--color-on-brand);
  background-color: var(--color-brand-solid);
  border-color: var(--color-brand-solid);
}
.songs-chip--dsd {
  color: var(--q-dsd-fg, #ffffff);
  background: var(--q-dsd-bg, #722ed1);
  border-color: transparent;
}
.songs-chip__count {
  font-size: var(--font-size-xs);
  opacity: 0.75;
}

.songs-selection-action {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  min-height: 30px;
  padding: 0 var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  background: none;
  border: none;
  border-radius: var(--radius-full);
  cursor: pointer;
}
.songs-selection-action:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}
</style>
