<script setup lang="ts">
/**
 * 分轨专辑详情（/cue/:id）：CUE 整盘与 SACD ISO 共用此详情。
 *
 * 两者均为"整盘镜像拆出的虚拟多轨专辑"，UI 同构；仅角标 / 图标与文案按
 * 专辑类型（isSacd）区分，播放链路由引擎按 is_cue / is_sacd 自动路由。
 */
import { computed, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { isSacdMultich, useLibraryStore } from '../stores/library'
import { usePlayerStore } from '../stores/player'
import { useTrackActions } from '../composables/useTrackActions'
import { useTrackSelection } from '../composables/useTrackSelection'
import { useGroupCover } from '../composables/useTrackCover'
import type { PlayContext, Track } from '../types'
import DetailHero from '../components/library/DetailHero.vue'
import TrackList from '../components/library/TrackList.vue'
import SelectionBar from '../components/library/SelectionBar.vue'
import BaseButton from '../components/common/BaseButton.vue'
import Icon from '../components/common/Icon.vue'
import EmptyState from '../components/common/EmptyState.vue'
import { t } from '../i18n'
import { pickDirectory } from '../services/dialog'
import { useToastStore } from '../stores/toast'
import { PLATFORM_CAPS } from '../utils/platform'

const route = useRoute()
const router = useRouter()
const libraryStore = useLibraryStore()
const playerStore = usePlayerStore()
const toast = useToastStore()
const { playTracks } = useTrackActions()
const exporting = ref(false)

const cueId = String(route.params.id ?? '')
// CUE 与 SACD 虚拟专辑统一走 /cue/:id，这里在两集合里查找
const album = computed(
  () =>
    libraryStore.cueAlbums.find((item) => item.id === cueId) ??
    libraryStore.sacdAlbums.find((item) => item.id === cueId),
)
/** 专辑全部虚拟分轨（SACD 含立体声 + 5.1 两套，同曲目一一对应） */
const tracks = computed(() => libraryStore.tracksOfAlbum(cueId))
const { coverUrl } = useGroupCover(() => cueId)

const isSacd = computed(() => album.value?.isSacd === true)
const badge = computed(() => (isSacd.value ? 'SACD' : 'CUE'))
const heroIcon = computed(() => (isSacd.value ? 'disc' : 'layers'))

/**
 * SACD 区域切换：ISO 同时含 2ch 立体声区与 5.1 环绕区，
 * 两套曲目标题只差 `[5.1]` 后缀，混在同一列表里按标题排序会交错成
 * "Argentina / Argentina [5.1] / Comfort Zone / …"，看起来像重复加载。
 * 这里默认只显示立体声区，按需切到 5.1，列表与「播放整盘」都只作用于当前区。
 */
const areaTab = ref<'stereo' | 'multich'>('stereo')
const isMultichTrack = (t: Track): boolean => isSacdMultich(t)
const hasMultich = computed(() => tracks.value.some(isMultichTrack))
const displayTracks = computed(() => {
  if (!isSacd.value || !hasMultich.value) return tracks.value
  return tracks.value.filter((t) => isMultichTrack(t) === (areaTab.value === 'multich'))
})
const multichCount = computed(
  () => tracks.value.filter(isMultichTrack).length,
)
const heroMeta = computed(() => {
  if (!isSacd.value || !hasMultich.value) return t('cueDetail.trackCount', { count: tracks.value.length })
  return t('cueDetail.trackCountArea', {
    count: displayTracks.value.length,
    area: areaTab.value === 'multich' ? t('cueDetail.multichannel') : t('cueDetail.stereo'),
  })
})

const buildContext = (): PlayContext => ({
  source: 'album',
  sourceId: cueId,
  trackIds: displayTracks.value.map((track) => track.id),
})

const { selectedIds, count, allFavorited, clear, play, favorite, remove, addToPlaylist } =
  useTrackSelection(displayTracks, buildContext)

function playAll(): void {
  playTracks(displayTracks.value, { playContext: buildContext() })
}

async function shuffleAll(): Promise<void> {
  await playerStore.setMode('shuffle')
  playAll()
}

/** 导出 SACD 虚拟轨：未选中时导出当前区域全部曲目 */
async function exportSacd(onlySelected: boolean): Promise<void> {
  if (!isSacd.value || exporting.value) return
  const ids = onlySelected
    ? [...selectedIds.value]
    : displayTracks.value.map((track) => track.id)
  if (ids.length === 0) {
    toast.warning(t('sacdExport.noTracks'))
    return
  }
  const dir = await pickDirectory()
  if (!dir) return
  exporting.value = true
  try {
    const result = await libraryStore.exportSacdTracks(ids, dir)
    if (result.failed > 0) {
      toast.warning(t('sacdExport.partial', { ok: result.exported, failed: result.failed }))
    } else {
      toast.success(t('sacdExport.done', { count: result.exported }))
    }
  } catch (cause) {
    toast.error(t('sacdExport.failed'))
    console.error('SACD 导出失败', cause)
  } finally {
    exporting.value = false
  }
}
</script>

<template>
  <section class="view">
    <template v-if="album">
      <DetailHero
        :icon="heroIcon"
        :badge="badge"
        :cover-url="coverUrl"
        :title="album.name"
        :subtitle="album.artists.join(' / ')"
        :meta="heroMeta"
      >
        <template #actions>
          <BaseButton size="md" variant="primary" @click="playAll">
            <Icon name="play" :size="15" />
            {{ t('cueDetail.playAll') }}
          </BaseButton>
          <BaseButton size="md" variant="subtle" :title="t('common.shuffle')" @click="shuffleAll">
            <Icon name="shuffle" :size="15" />
          </BaseButton>
          <BaseButton
            v-if="isSacd && PLATFORM_CAPS.desktopPaths"
            size="md"
            variant="subtle"
            :title="t('sacdExport.exportArea')"
            :disabled="exporting"
            @click="exportSacd(false)"
          >
            <Icon name="download" :size="15" />
            {{ t('sacdExport.exportArea') }}
          </BaseButton>
          <div v-if="hasMultich" class="area-switch" role="tablist" :aria-label="t('cueDetail.areaLabel')">
            <button
              type="button"
              role="tab"
              :aria-selected="areaTab === 'stereo'"
              :class="{ active: areaTab === 'stereo' }"
              @click="areaTab = 'stereo'"
            >
              {{ t('cueDetail.stereo') }}
            </button>
            <button
              type="button"
              role="tab"
              :aria-selected="areaTab === 'multich'"
              :class="{ active: areaTab === 'multich' }"
              @click="areaTab = 'multich'"
            >
              {{ t('cueDetail.multichannel') }}
              <span class="area-switch__count">{{ multichCount }}</span>
            </button>
          </div>
        </template>
      </DetailHero>

      <TrackList
        :tracks="displayTracks"
        source="album"
        :source-id="cueId"
        v-model:selected-ids="selectedIds"
        :empty-title="t('cueDetail.emptyTracks')"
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
        <template v-if="isSacd && PLATFORM_CAPS.desktopPaths" #actions>
          <button
            type="button"
            class="cue-export-action"
            :title="t('sacdExport.exportSelected')"
            :disabled="exporting"
            @click="exportSacd(true)"
          >
            <Icon name="download" :size="15" />
            <span>{{ t('sacdExport.exportSelected') }}</span>
          </button>
        </template>
      </SelectionBar>
    </template>

    <EmptyState
      v-else
      :icon="heroIcon"
      :title="t('cueDetail.notFound')"
      :description="t('cueDetail.notFoundDescription')"
    >
      <BaseButton size="sm" variant="subtle" @click="router.push('/cue')">
        <Icon name="back" :size="14" />
        {{ t('cueDetail.backToCue') }}
      </BaseButton>
    </EmptyState>
  </section>
</template>

<style scoped>
.view {
  display: flex;
  flex-direction: column;
  min-height: 100%;
  color: var(--color-text-primary);
}

.cue-export-action {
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
.cue-export-action:hover:not(:disabled) {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}
.cue-export-action:disabled {
  opacity: 0.5;
  cursor: default;
}

/* SACD 区域切换（立体声 / 5.1 环绕） */
.area-switch {
  display: inline-flex;
  align-items: center;
  padding: 3px;
  gap: 2px;
  border-radius: 999px;
  background: var(--color-bg-elevated, rgba(255, 255, 255, 0.06));
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.08));
}

.area-switch button {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 5px 12px;
  border: 0;
  border-radius: 999px;
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 12.5px;
  line-height: 1.2;
  cursor: pointer;
  transition: background 0.15s ease, color 0.15s ease;
}

.area-switch button:hover {
  color: var(--color-text-primary);
}

.area-switch button.active {
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.12));
  color: var(--color-text-primary);
  font-weight: 600;
}

.area-switch__count {
  font-size: 11px;
  opacity: 0.6;
}

/* —— 移动端 / 窄屏（TouchShell 复用本视图）：仅样式层适配，桌面布局零改动 —— */
@media (max-width: 768px) {
  /* DetailHero 封面尺寸取自 --size-cover-lg：窄屏在本视图子树内降档 */
  .view {
    --size-cover-lg: calc(var(--space-16) * 2);
  }

  /* 封面 + 元信息由横排改为竖排居中 */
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

  /* 操作行含播放 / 导出 / 区域切换，窄屏整体换行居中 */
  .view :deep(.detail-hero__actions) {
    flex-wrap: wrap;
    justify-content: center;
    row-gap: var(--space-2);
  }
}

@media (max-width: 640px) {
  /* 触屏热区：头部操作按钮 / 区域切换 tab / 导出选中按钮抬到 --size-control-h-lg（≥40px） */
  .view :deep(.detail-hero__actions .btn) {
    min-height: var(--size-control-h-lg);
  }

  .area-switch {
    max-width: 100%;
    flex-wrap: wrap;
    justify-content: center;
  }

  .area-switch button {
    min-height: var(--size-control-h-lg);
  }

  .cue-export-action {
    min-height: var(--size-control-h-lg);
  }

  /* 多选浮条按钮桌面端偏小，触屏放大 */
  .view :deep(.selection-bar__btn) {
    min-height: var(--size-control-h-lg);
  }
}
</style>
