<script setup lang="ts">
/**
 * 分轨专辑（/cue）：CUE 整盘与 SACD ISO 的虚拟多轨专辑统一网格。
 *
 * SACD 分轨已并入本模块（不再单独占一个标签页）：两类专辑在此合并展示，
 * 通过角标（CUE / SACD）与卡片变体区分，点击均进入统一的 /cue/:id 详情。
 */
import { computed, ref } from 'vue'
import { useRouter } from 'vue-router'

import { useLibraryStore } from '../stores/library'
import { useTrackActions } from '../composables/useTrackActions'
import { useGridPaging } from '../composables/useGridPaging'
import type { Album } from '../types'
import ListToolbar from '../components/library/ListToolbar.vue'
import MediaCard from '../components/library/MediaCard.vue'
import EmptyState from '../components/common/EmptyState.vue'
import { t } from '../i18n'

const router = useRouter()
const libraryStore = useLibraryStore()
const { openTrackMenu, playTracks } = useTrackActions()

const keyword = ref('')

/** CUE 与 SACD 虚拟专辑合并为单一列表（按名称排序，统一入口） */
const albums = computed<Album[]>(() => {
  const list = [...libraryStore.cueAlbums, ...libraryStore.sacdAlbums]
  const key = keyword.value.trim().toLowerCase()
  const filtered = key
    ? list.filter((album) => `${album.name} ${album.artists.join(' ')}`.toLowerCase().includes(key))
    : list
  return [...filtered].sort((a, b) => a.name.localeCompare(b.name))
})
const { visibleItems: pagedAlbums, sentinel } = useGridPaging(albums)
// 模板用字符串 ref 在运行时绑定；显式引用避免 vue-tsc 误报「未使用」
void sentinel

function badgeFor(album: Album): string {
  return album.isSacd ? 'SACD' : 'CUE'
}

function variantFor(album: Album): 'cue' | 'sacd' {
  return album.isSacd ? 'sacd' : 'cue'
}

function open(album: Album): void {
  router.push(`/cue/${album.id}`)
}

function play(album: Album): void {
  const tracks = libraryStore.tracksOfAlbum(album.id)
  playTracks(tracks, {
    playContext: { source: 'album', sourceId: album.id, trackIds: tracks.map((t) => t.id) },
  })
}

function onContextMenu(album: Album, event: MouseEvent): void {
  const tracks = libraryStore.tracksOfAlbum(album.id)
  openTrackMenu(event, tracks, {
    playContext: { source: 'album', sourceId: album.id, trackIds: tracks.map((t) => t.id) },
  })
}
</script>

<template>
  <section class="view">
    <ListToolbar
      :title="t('nav.cue')"
      :subtitle="t('common.albumCount', { count: albums.length })"
      v-model:keyword="keyword"
    />

    <EmptyState
      v-if="albums.length === 0"
      icon="layers"
      :title="t('cueAlbums.emptyTitle')"
      :description="t('cueAlbums.emptyDescription')"
    />
    <div v-else class="media-grid" role="list">
      <MediaCard
        v-for="album in pagedAlbums"
        :key="album.id"
        :variant="variantFor(album)"
        :title="album.name"
        :subtitle="album.artists.join(' / ')"
        :cover-key="album.id"
        :badge="badgeFor(album)"
        role="listitem"
        @open="open(album)"
        @play="play(album)"
        @context-menu="onContextMenu(album, $event)"
      />
    </div>
    <div v-if="pagedAlbums.length > 0" ref="sentinel" class="grid-sentinel" aria-hidden="true" />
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
