<script setup lang="ts">
/**
 * 专辑（/albums）：普通专辑网格（CUE 分轨专辑在独立页签视图）。
 */
import { computed, ref } from 'vue'
import { useRouter } from 'vue-router'

import { useLibraryStore } from '../stores/library'
import { useSettingsStore } from '../stores/settings'
import { useTrackActions } from '../composables/useTrackActions'
import { useGridPaging } from '../composables/useGridPaging'
import LibrarySetupGuide from '../components/library/LibrarySetupGuide.vue'
import type { Album } from '../types'
import ListToolbar from '../components/library/ListToolbar.vue'
import MediaCard from '../components/library/MediaCard.vue'
import EmptyState from '../components/common/EmptyState.vue'
import { t } from '../i18n'

const router = useRouter()
const libraryStore = useLibraryStore()
const settingsStore = useSettingsStore()
const { openTrackMenu, playTracks } = useTrackActions()

const hasLibraryDirs = computed(() => settingsStore.libraryDirs.length > 0)

const keyword = ref('')

const albums = computed(() => {
  const key = keyword.value.trim().toLowerCase()
  if (!key) return libraryStore.albums
  return libraryStore.albums.filter((album) =>
    `${album.name} ${album.artists.join(' ')}`.toLowerCase().includes(key),
  )
})
// 大曲库网格分批挂载：滚动到底部哨兵时追加下一批，避免一次性创建数千张卡。
const { visibleItems: pagedAlbums, sentinel } = useGridPaging(albums)
// 模板用字符串 ref 在运行时绑定；显式引用避免 vue-tsc 误报「未使用」
void sentinel

function open(album: Album): void {
  router.push(`/albums/${album.id}`)
}

function play(album: Album): void {
  const tracks = libraryStore.tracksOfAlbum(album.id)
  playTracks(tracks, {
    playContext: { source: 'album', sourceId: album.id, trackIds: tracks.map((t) => t.id) },
  })
}

function onContextMenu(album: Album, event: MouseEvent): void {
  openTrackMenu(event, libraryStore.tracksOfAlbum(album.id), {
    playContext: {
      source: 'album',
      sourceId: album.id,
      trackIds: libraryStore.tracksOfAlbum(album.id).map((t) => t.id),
    },
  })
}
</script>

<template>
  <section class="view">
    <ListToolbar
      :title="t('nav.albums')"
      :subtitle="t('common.albumCount', { count: albums.length })"
      v-model:keyword="keyword"
    />

    <LibrarySetupGuide v-if="!hasLibraryDirs" />
    <EmptyState
      v-else-if="albums.length === 0"
      icon="disc"
      :title="t('albums.emptyTitle')"
      :description="t('albums.emptyDescription')"
    />
    <div v-else class="media-grid" role="list">
      <MediaCard
        v-for="album in pagedAlbums"
        :key="album.id"
        variant="album"
        :title="album.name"
        :subtitle="album.artists.join(' / ')"
        :cover-key="album.id"
        role="listitem"
        @open="open(album)"
        @play="play(album)"
        @context-menu="onContextMenu(album, $event)"
      />
    </div>
    <div v-if="hasLibraryDirs && pagedAlbums.length > 0" ref="sentinel" class="grid-sentinel" aria-hidden="true" />
  </section>
</template>

<style scoped>
.view {
  display: flex;
  flex-direction: column;
  min-height: 100%;
  color: var(--color-text-primary);
}

.media-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(var(--size-card-min, 168px), 1fr));
  gap: var(--space-3);
  padding: var(--space-2) 0 var(--space-2);
}

/* 分页哨兵：极矮的一行，进入视口即加载下一批；本身不可见 */
.grid-sentinel {
  height: 1px;
  width: 100%;
}

/* 小屏手机：收窄卡片最小宽度并收紧间距，保证至少两列网格 */
@media (max-width: 480px) {
  .media-grid {
    grid-template-columns: repeat(auto-fill, minmax(132px, 1fr));
    gap: var(--space-2);
  }
}
</style>
