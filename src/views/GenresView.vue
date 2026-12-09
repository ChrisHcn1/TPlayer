<script setup lang="ts">
/**
 * 流派视图：在线分类（MusicBrainz）+ 本地曲库流派计数。
 *
 * - 分类清单来自后端 `genre_catalog`（与歌词在线模块共用 reqwest 与限流）；
 *   请求失败时静默回落本地流派，不阻塞浏览。
 * - 计数与曲目列表完全来自本地曲库，不上传任何曲目信息。
 */
import { computed, onMounted, ref } from 'vue'

import TrackList from '../components/library/TrackList.vue'
import Icon from '../components/common/Icon.vue'
import { t } from '../i18n'
import { useLibraryStore } from '../stores/library'
import { onlineMetadataService } from '../services/onlineMetadata'

const libraryStore = useLibraryStore()

const onlineGenres = ref<string[]>([])
const loadingOnline = ref(false)
const selectedGenre = ref('all')
const selectedIds = ref<string[]>([])

/** 本地流派计数（大小写不敏感归并，展示用首次出现的写法） */
const localGenres = computed(() => {
  const counts = new Map<string, { name: string; count: number }>()
  for (const track of libraryStore.tracks) {
    const raw = track.genre?.trim()
    if (!raw) continue
    const key = raw.toLowerCase()
    const entry = counts.get(key)
    if (entry) entry.count += 1
    else counts.set(key, { name: raw, count: 1 })
  }
  return [...counts.values()].sort((a, b) => b.count - a.count || a.name.localeCompare(b.name))
})

const localCountMap = computed(() => {
  const map = new Map<string, number>()
  for (const item of localGenres.value) map.set(item.name.toLowerCase(), item.count)
  return map
})

/** 在线分类 + 本地流派合并：本地有曲目的排前面，其余按名称排序 */
const genreCards = computed(() => {
  const seen = new Map<string, { name: string; count: number; online: boolean }>()
  for (const item of localGenres.value) {
    seen.set(item.name.toLowerCase(), { name: item.name, count: item.count, online: false })
  }
  for (const name of onlineGenres.value) {
    const key = name.trim().toLowerCase()
    if (!key) continue
    const existing = seen.get(key)
    if (existing) {
      existing.online = true
    } else {
      seen.set(key, { name, count: localCountMap.value.get(key) ?? 0, online: true })
    }
  }
  return [...seen.values()].sort((a, b) => b.count - a.count || a.name.localeCompare(b.name))
})

const genreTracks = computed(() => {
  if (selectedGenre.value === 'all') return libraryStore.tracks
  const key = selectedGenre.value.toLowerCase()
  return libraryStore.tracks.filter((track) => track.genre?.trim().toLowerCase() === key)
})

const selectedCount = computed(() =>
  selectedGenre.value === 'all'
    ? libraryStore.tracks.length
    : (localCountMap.value.get(selectedGenre.value.toLowerCase()) ?? 0),
)

async function loadCatalog(): Promise<void> {
  loadingOnline.value = true
  try {
    onlineGenres.value = await onlineMetadataService.genreCatalog()
  } finally {
    loadingOnline.value = false
  }
}

onMounted(() => {
  void loadCatalog()
})
</script>

<template>
  <section class="genres">
    <header class="genres__head">
      <div>
        <h1 class="genres__title">{{ t('genres.title') }}</h1>
        <p class="genres__desc">{{ t('genres.desc') }}</p>
      </div>
      <button
        type="button"
        class="genres__refresh"
        :disabled="loadingOnline"
        :title="t('genres.refresh')"
        @click="loadCatalog"
      >
        <Icon name="refresh" :size="15" :spin="loadingOnline" />
        {{ t('genres.refresh') }}
      </button>
    </header>

    <div class="genres__cards">
      <button
        type="button"
        class="genre-card"
        :class="{ 'genre-card--active': selectedGenre === 'all' }"
        @click="selectedGenre = 'all'"
      >
        <span class="genre-card__name">{{ t('genres.all') }}</span>
        <span class="genre-card__count u-tabular">{{ libraryStore.tracks.length }}</span>
      </button>
      <button
        v-for="card in genreCards"
        :key="card.name"
        type="button"
        class="genre-card"
        :class="{ 'genre-card--active': selectedGenre.toLowerCase() === card.name.toLowerCase() }"
        @click="selectedGenre = card.name"
      >
        <span class="genre-card__name">{{ card.name }}</span>
        <span class="genre-card__count u-tabular">{{ card.count }}</span>
        <span v-if="card.online" class="genre-card__badge">{{ t('genres.onlineBadge') }}</span>
      </button>
      <p v-if="genreCards.length === 0" class="genres__empty">
        {{ loadingOnline ? t('genres.loading') : t('genres.empty') }}
      </p>
    </div>

    <p class="genres__meta">
      {{ t('genres.trackCount', { count: selectedCount }) }}
      <span class="genres__source">{{ t('genres.sourceNote') }}</span>
    </p>

    <TrackList
      :tracks="genreTracks"
      source="library"
      v-model:selected-ids="selectedIds"
      :empty-title="t('genres.emptyTracks')"
    />
  </section>
</template>

<style scoped>
.genres {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
  padding: 20px 24px 0;
  gap: 12px;
}

.genres__head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 16px;
}

.genres__title {
  margin: 0 0 4px;
  font-size: 20px;
  font-weight: 650;
}

.genres__desc {
  margin: 0;
  font-size: 12.5px;
  color: var(--text-muted);
}

.genres__refresh {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 6px 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: transparent;
  color: var(--text);
  font-size: 12.5px;
  cursor: pointer;
}

.genres__refresh:disabled {
  opacity: 0.6;
  cursor: default;
}

.genres__cards {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.genre-card {
  position: relative;
  display: inline-flex;
  align-items: center;
  gap: 10px;
  padding: 8px 12px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: transparent;
  color: var(--text);
  font-size: 13px;
  cursor: pointer;
}

.genre-card:not(:has(.genre-card__badge)):hover {
  border-color: var(--accent, #6366f1);
}

.genre-card--active {
  border-color: var(--accent, #6366f1);
  background: color-mix(in srgb, var(--accent, #6366f1) 12%, transparent);
}

.genre-card__name {
  font-weight: 500;
}

.genre-card__count {
  font-size: 12px;
  color: var(--text-muted);
}

.genre-card__badge {
  padding: 1px 6px;
  border-radius: 999px;
  font-size: 10px;
  color: var(--accent, #6366f1);
  background: color-mix(in srgb, var(--accent, #6366f1) 14%, transparent);
}

.genres__empty {
  margin: 4px 0;
  font-size: 12.5px;
  color: var(--text-muted);
}

.genres__meta {
  margin: 0;
  font-size: 12px;
  color: var(--text-muted);
}

.genres__source {
  margin-left: 8px;
  opacity: 0.8;
}

.genres :deep(.track-list) {
  flex: 1;
  min-height: 0;
}

/* —— 移动端 / 窄屏（TouchShell 复用本视图）：仅样式层适配，桌面布局零改动 —— */
@media (max-width: 768px) {
  /* 收紧外边距，改用间距 token，避免窄屏两侧留白过宽 */
  .genres {
    padding: var(--space-4) var(--space-4) 0;
    gap: var(--space-3);
  }

  /* 标题区与刷新按钮允许换行，防止长标题挤压按钮 */
  .genres__head {
    flex-wrap: wrap;
    row-gap: var(--space-2);
  }

  /* 触屏热区：刷新与流派芯片可点高度抬到 --size-control-h-lg（≥40px） */
  .genres__refresh {
    min-height: var(--size-control-h-lg);
  }

  .genre-card {
    min-height: var(--size-control-h-lg);
  }
}

@media (max-width: 640px) {
  .genres {
    padding: var(--space-3) var(--space-3) 0;
    gap: var(--space-2);
  }

  /* 页头标题降一档字号，芯片行与统计行更紧凑 */
  .genres__title {
    font-size: var(--font-size-lg);
  }

  .genres__cards {
    gap: var(--space-2);
  }
}
</style>
