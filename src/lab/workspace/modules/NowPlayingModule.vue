<script setup lang="ts">
/** 正在播放卡片：封面 + 标题 + 艺术家 + 收藏状态（真实数据，非设置面板） */
import { computed } from 'vue'
import { storeToRefs } from 'pinia'
import { usePlayerStore } from '../../../stores/player'
import { useLibraryStore } from '../../../stores/library'
import { useTrackCover } from '../../../composables/useTrackCover'
import { usePlayer } from '../../../composables/usePlayer'
import { formatMs } from '../../../utils/format'
import { t } from '../../../i18n'
import Icon from '../../../components/common/Icon.vue'
import defaultCover from '../../../assets/default-cover.svg'

const playerStore = usePlayerStore()
const library = useLibraryStore()
const { snapshot } = storeToRefs(playerStore)
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)
const { isPlaying } = usePlayer()

const track = computed(() => library.getTrack(snapshot.value.trackId))
const cover = computed(() => coverUrl.value || defaultCover)
const isFavorite = computed(() => (track.value ? library.isFavorite(track.value.id) : false))
const artists = computed(() => track.value?.artists?.join(' / ') || '')
</script>

<template>
  <div class="np">
    <div class="np__cover-wrap">
      <img :src="cover" class="np__cover" alt="" />
      <span v-if="isPlaying" class="np__playing" :aria-label="t('lab.workspace.playing')">
        <Icon name="volume-high" :size="14" />
      </span>
    </div>
    <div class="np__info">
      <div class="np__title" :title="track?.title || ''">
        {{ track?.title || t('lab.workspace.noTrack') }}
      </div>
      <div class="np__artists" :title="artists">{{ artists || '—' }}</div>
      <div class="np__album" :title="track?.album || ''">{{ track?.album || '' }}</div>
      <div class="np__progress">
        {{ formatMs(snapshot.positionMs) }} / {{ formatMs(snapshot.durationMs) }}
      </div>
    </div>
    <button
      v-if="track"
      class="np__fav"
      :class="{ 'np__fav--on': isFavorite }"
      :aria-label="isFavorite ? t('lab.workspace.unfavorite') : t('lab.workspace.favorite')"
      @click="library.toggleFavorite(track.id)"
    >
      <Icon :name="isFavorite ? 'heart-filled' : 'heart'" :size="18" />
    </button>
  </div>
</template>

<style scoped>
.np {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 12px;
  height: 100%;
}
.np__cover-wrap {
  position: relative;
  width: min(100%, 150px);
  aspect-ratio: 1;
  border-radius: var(--radius-md, 10px);
  overflow: hidden;
  background: var(--color-bg-base, #1a1d24);
  flex-shrink: 0;
}
.np__cover {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.np__playing {
  position: absolute;
  right: 6px;
  bottom: 6px;
  display: inline-flex;
  padding: 4px;
  border-radius: 50%;
  background: var(--color-brand-solid, #7a95ff);
  color: #fff;
}
.np__info {
  width: 100%;
  text-align: center;
  min-width: 0;
}
.np__title {
  font-size: 14px;
  font-weight: 600;
  color: var(--color-text-primary, #fff);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.np__artists,
.np__album,
.np__progress {
  margin-top: 4px;
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.np__progress {
  font-variant-numeric: tabular-nums;
  margin-top: 8px;
}
.np__fav {
  position: absolute;
  top: 44px;
  right: 14px;
  display: inline-flex;
  padding: 4px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--color-text-secondary, #9aa4b2);
  cursor: pointer;
}
.np__fav--on {
  color: var(--color-danger, #f87171);
}
</style>