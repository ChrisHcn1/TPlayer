<script setup lang="ts">
/**
 * 歌单详情（/playlists/:id）：歌单元信息 + 歌单曲目表。
 * 用户歌单支持重命名 / 删除 / 从歌单移除曲目；系统歌单只读。
 */
import { computed, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { usePlaylistStore } from '../stores/playlist'
import { useLibraryStore } from '../stores/library'
import { usePlayerStore } from '../stores/player'
import { useDialogStore } from '../stores/dialog'
import { useToastStore } from '../stores/toast'
import { useTrackActions } from '../composables/useTrackActions'
import { useTrackSelection } from '../composables/useTrackSelection'
import type { PlayContext, Track } from '../types'
import DetailHero from '../components/library/DetailHero.vue'
import TrackList from '../components/library/TrackList.vue'
import SelectionBar from '../components/library/SelectionBar.vue'
import BaseButton from '../components/common/BaseButton.vue'
import Icon from '../components/common/Icon.vue'
import EmptyState from '../components/common/EmptyState.vue'
import SmartPlaylistDialog from '../components/library/SmartPlaylistDialog.vue'
import type { SmartPlaylistRule } from '../types'
import { t } from '../i18n'

const route = useRoute()
const router = useRouter()
const playlistStore = usePlaylistStore()
const libraryStore = useLibraryStore()
const playerStore = usePlayerStore()
const dialogStore = useDialogStore()
const toastStore = useToastStore()
const { playTracks } = useTrackActions()

const playlistId = String(route.params.id ?? '')
const playlist = computed(() => playlistStore.byId(playlistId))

const tracks = computed<Track[]>(() =>
  playlist.value
    ? playlist.value.trackIds
        .map((id) => libraryStore.getTrack(id))
        .filter((track): track is Track => Boolean(track))
    : [],
)

const buildContext = (): PlayContext => ({
  source: 'playlist',
  sourceId: playlistId,
  trackIds: tracks.value.map((track) => track.id),
})

const { selectedIds, count, allFavorited, clear, play, favorite, addToPlaylist } = useTrackSelection(
  tracks,
  buildContext,
)

function playAll(): void {
  if (tracks.value.length === 0) {
    toastStore.warning(t('common.playlistEmpty'))
    return
  }
  playTracks(tracks.value, { playContext: buildContext() })
}

async function shuffleAll(): Promise<void> {
  if (tracks.value.length === 0) return
  await playerStore.setMode('shuffle')
  playAll()
}

/** 多选浮条的“移除”：从歌单移除（不影响曲库） */
async function removeFromPlaylist(): Promise<void> {
  if (!playlist.value || selectedIds.value.length === 0) return
  const confirmed = await dialogStore.confirm({
    title: t('playlistDetail.removeFromPlaylist'),
    message: t('playlistDetail.removeMessage', {
      name: playlist.value.name,
      count: selectedIds.value.length,
    }),
    confirmText: t('common.remove'),
    danger: true,
  })
  if (!confirmed) return
  for (const id of selectedIds.value) {
    await playlistStore.removeTrack(playlistId, id)
  }
  clear()
  toastStore.success(t('playlistDetail.removed'))
}

async function renamePlaylist(): Promise<void> {
  if (!playlist.value) return
  const name = await dialogStore.prompt({
    title: t('playlists.rename'),
    initialValue: playlist.value.name,
    placeholder: t('playlists.namePlaceholder'),
    validate: (value) => (value.trim().length === 0 ? t('playlists.nameRequired') : null),
  })
  if (!name || name === playlist.value.name) return
  await playlistStore.rename(playlistId, name)
  toastStore.success(t('playlists.renamed'))
}

/** 导出歌单为 M3U 文件（可在其它播放器打开） */
async function exportM3u(): Promise<void> {
  const count = await playlistStore.exportPlaylist(playlistId, 'm3u')
  if (count === null) return
  toastStore.success(t('playlists.exported', { count }))
}

const ruleDialogOpen = ref(false)
const currentRule = computed<SmartPlaylistRule | null>(() => {
  try {
    return playlist.value?.ruleJson ? JSON.parse(playlist.value.ruleJson) : null
  } catch {
    return null
  }
})

/** 重新求值智能歌单 */
async function refreshSmart(): Promise<void> {
  const count = await playlistStore.evaluateSmart(playlistId)
  toastStore.success(t('playlists.smartRefreshed', { count }))
}

/** 保存编辑后的规则 */
async function onSaveRule(payload: { name: string; rule: SmartPlaylistRule }): Promise<void> {
  await playlistStore.setRule(playlistId, payload.rule)
  ruleDialogOpen.value = false
  toastStore.success(t('playlists.smartRuleSaved'))
}

async function deletePlaylist(): Promise<void> {
  if (!playlist.value) return
  const confirmed = await dialogStore.confirm({
    title: t('playlists.delete'),
    message: t('playlists.deleteMessage', { name: playlist.value.name }),
    confirmText: t('common.delete'),
    danger: true,
  })
  if (!confirmed) return
  await playlistStore.remove(playlistId)
  toastStore.success(t('playlists.deleted'))
  router.push('/playlists')
}
</script>

<template>
  <section class="view">
    <template v-if="playlist">
      <DetailHero
        icon="list-music"
        :title="playlist.name"
        :subtitle="playlist.description || (playlist.isSystem ? t('playlistDetail.systemReadonly') : '')"
        :meta="t('common.trackCount', { count: tracks.length })"
        :badge="playlist.isSystem ? t('playlists.systemBadge') : playlist.isSmart ? t('playlists.smartBadge') : ''"
      >
        <template #actions>
          <BaseButton size="md" variant="primary" @click="playAll">
            <Icon name="play" :size="15" />
            {{ t('common.play') }}
          </BaseButton>
          <BaseButton size="md" variant="subtle" :title="t('common.shuffle')" @click="shuffleAll">
            <Icon name="shuffle" :size="15" />
          </BaseButton>
          <template v-if="!playlist.isSystem">
            <template v-if="playlist.isSmart">
              <BaseButton size="md" variant="ghost" :title="t('playlists.smartRefresh')" @click="refreshSmart">
                <Icon name="refresh" :size="16" />
              </BaseButton>
              <BaseButton size="md" variant="ghost" :title="t('playlists.smartEditRule')" @click="ruleDialogOpen = true">
                <Icon name="filter" :size="16" />
              </BaseButton>
            </template>
            <BaseButton size="md" variant="ghost" :title="t('playlists.exportM3u')" @click="exportM3u">
              <Icon name="external-link" :size="16" />
            </BaseButton>
            <BaseButton size="md" variant="ghost" :title="t('playlistDetail.rename')" @click="renamePlaylist">
              <Icon name="edit" :size="16" />
            </BaseButton>
            <BaseButton size="md" variant="ghost" :title="t('playlists.delete')" @click="deletePlaylist">
              <Icon name="trash-2" :size="16" />
            </BaseButton>
          </template>
        </template>
      </DetailHero>

      <TrackList
        :tracks="tracks"
        source="playlist"
        :source-id="playlistId"
        :show-artist="true"
        v-model:selected-ids="selectedIds"
        :empty-title="t('common.playlistEmpty')"
        :empty-description="t('playlistDetail.emptyDescription')"
      />
      <SelectionBar
        v-if="!playlist.isSystem"
        :count="count"
        :all-favorited="allFavorited"
        :remove-title="t('playlistDetail.removeFromPlaylist')"
        @play="play"
        @add-playlist="addToPlaylist"
        @favorite="favorite"
        @remove="removeFromPlaylist"
        @clear="clear"
      />
    </template>

    <EmptyState
      v-else
      icon="list-music"
      :title="t('playlistDetail.notFound')"
      :description="t('playlistDetail.notFoundDescription')"
    >
      <BaseButton size="sm" variant="subtle" @click="router.push('/playlists')">
        <Icon name="back" :size="14" />
        {{ t('playlistDetail.backToPlaylists') }}
      </BaseButton>
    </EmptyState>
    <SmartPlaylistDialog
      :open="ruleDialogOpen"
      :initial-name="playlist?.name ?? ''"
      :initial-rule="currentRule"
      @close="ruleDialogOpen = false"
      @submit="onSaveRule"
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

/* —— 移动端 / 窄屏（TouchShell 复用本视图）：仅样式层适配，桌面布局零改动 —— */
@media (max-width: 768px) {
  /* DetailHero 封面尺寸取自 --size-cover-lg：窄屏在本视图子树内降档 */
  .view {
    --size-cover-lg: calc(var(--space-16) * 2);
  }

  /* 封面 / 图标 + 元信息由横排改为竖排居中 */
  .view :deep(.detail-hero) {
    flex-direction: column;
    align-items: center;
    gap: var(--space-4);
    padding: var(--space-3) 0 var(--space-4);
    text-align: center;
  }

  .view :deep(.detail-hero__info) {
    align-items: center;
    padding-bottom: 0;
  }

  .view :deep(.detail-hero__title) {
    font-size: var(--font-size-xl);
  }

  /* 歌单操作按钮组（播放 / 洗牌 / 重命名 / 删除等）窄屏换行居中，避免横向溢出 */
  .view :deep(.detail-hero__actions) {
    flex-wrap: wrap;
    justify-content: center;
    row-gap: var(--space-2);
  }
}

@media (max-width: 640px) {
  /* 触屏热区：头部操作按钮抬到 --size-control-h-lg（≥40px） */
  .view :deep(.detail-hero__actions .btn) {
    min-height: var(--size-control-h-lg);
  }

  /* 多选浮条按钮桌面端偏小，触屏放大 */
  .view :deep(.selection-bar__btn) {
    min-height: var(--size-control-h-lg);
  }
}
</style>
