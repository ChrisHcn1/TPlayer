<script setup lang="ts">
/** 曲库统计卡片：曲目/专辑/艺术家/总时长（复用 library store 聚合数据 + stats store） */
import { computed } from 'vue'
import { useLibraryStore } from '../../../stores/library'
import { useStatsStore } from '../../../stores/stats'
import { formatMs } from '../../../utils/format'
import { t } from '../../../i18n'

const library = useLibraryStore()
const stats = useStatsStore()

const rows = computed(() => [
  { label: t('lab.workspace.statTracks'), value: String(library.stats?.trackCount ?? library.tracks.length) },
  { label: t('lab.workspace.statAlbums'), value: String(library.stats?.albumCount ?? library.albums.length) },
  { label: t('lab.workspace.statArtists'), value: String(library.stats?.artistCount ?? library.artists.length) },
  { label: t('lab.workspace.statDuration'), value: formatMs((library.stats?.totalDuration ?? 0) * 1000) },
])
const playCount = computed(() => stats.totalPlayCount)
const playedTracks = computed(() => stats.playedTrackCount)
</script>

<template>
  <div class="lst">
    <div class="lst__grid">
      <div v-for="row in rows" :key="row.label" class="lst__cell">
        <div class="lst__value">{{ row.value }}</div>
        <div class="lst__label">{{ row.label }}</div>
      </div>
    </div>
    <div class="lst__foot">
      <span>{{ t('lab.workspace.statPlayCount') }}: <b>{{ playCount }}</b></span>
      <span>{{ t('lab.workspace.statPlayedTracks') }}: <b>{{ playedTracks }}</b></span>
    </div>
  </div>
</template>

<style scoped>
.lst {
  height: 100%;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.lst__grid {
  display: grid;
  grid-template-columns: repeat(2, 1fr);
  gap: 8px;
  flex: 1;
}
.lst__cell {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 4px;
  padding: 8px;
  border-radius: 8px;
  background: var(--color-bg-base, rgba(255, 255, 255, 0.02));
  min-height: 0;
}
.lst__value {
  font-size: 18px;
  font-weight: 700;
  color: var(--color-text-primary, #fff);
  font-variant-numeric: tabular-nums;
  line-height: 1.1;
}
.lst__label {
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
  text-align: center;
}
.lst__foot {
  display: flex;
  justify-content: space-between;
  gap: 8px;
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
  flex-shrink: 0;
}
.lst__foot b {
  color: var(--color-brand, #7a95ff);
  font-variant-numeric: tabular-nums;
}
</style>