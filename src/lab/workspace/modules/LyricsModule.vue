<script setup lang="ts">
/** 歌词卡片：跟随当前曲目逐行高亮（复用 lyrics store，轻量渲染，非全屏页签） */
import { computed, watch, ref, nextTick } from 'vue'
import { storeToRefs } from 'pinia'
import { usePlayerStore } from '../../../stores/player'
import { useLyricsStore } from '../../../stores/lyrics'
import { t } from '../../../i18n'
import { useWidgetLyricsPrefs } from '../useWidgetLyricsPrefs'

const player = usePlayerStore()
const lyricsStore = useLyricsStore()
const { prefs } = useWidgetLyricsPrefs()
const { snapshot } = storeToRefs(player)
const { lyrics, status } = storeToRefs(lyricsStore)

const listRef = ref<HTMLElement | null>(null)
const activeIndex = computed(() =>
  lyricsStore.currentLineIndexAt(snapshot.value.positionMs, snapshot.value.durationMs),
)

watch(
  () => snapshot.value.trackId,
  (id) => {
    if (id) void lyricsStore.load(id)
    else lyricsStore.clear()
  },
  { immediate: true },
)

watch(activeIndex, async (idx) => {
  if (idx < 0) return
  await nextTick()
  const el = listRef.value?.querySelector(`[data-line="${idx}"]`)
  el?.scrollIntoView({ block: 'center', behavior: 'smooth' })
})
</script>

<template>
  <div class="lyr" :class="[`lyr--${prefs.fontSize}`, `lyr--${prefs.align}`]">
    <div v-if="status === 'loading'" class="lyr__state">{{ t('lab.workspace.lyricsLoading') }}</div>
    <div v-else-if="status === 'empty' || status === 'idle'" class="lyr__state">
      {{ t('lab.workspace.lyricsEmpty') }}
    </div>
    <div v-else-if="status === 'error'" class="lyr__state">{{ t('lab.workspace.lyricsError') }}</div>
    <div v-else ref="listRef" class="lyr__list">
      <div
        v-for="(line, idx) in lyrics?.lines || []"
        :key="idx"
        :data-line="idx"
        class="lyr__line"
        :class="{ 'lyr__line--active': idx === activeIndex }"
        @click="player.seek(line.timeMs + (lyrics?.offsetMs || 0))"
      >
        {{ line.text }}
        <span v-if="prefs.showTranslation && line.translation" class="lyr__translation">{{
          line.translation
        }}</span>
      </div>
    </div>
  </div>
</template>

<style scoped>
.lyr {
  height: 100%;
  display: flex;
  flex-direction: column;
  min-height: 0;
}
.lyr__state {
  margin: auto;
  font-size: 12px;
  color: var(--color-text-secondary, #9aa4b2);
  text-align: center;
}
.lyr__list {
  flex: 1;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 8px 4px;
  scrollbar-width: thin;
}
.lyr__line {
  font-size: 13px;
  line-height: 1.45;
  color: var(--color-text-tertiary, #6b7280);
  cursor: pointer;
  padding: 3px 6px;
  border-radius: 6px;
  transition: color 0.15s, background 0.15s;
}
.lyr__line:hover {
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.04));
}
.lyr__line--active {
  color: var(--color-brand, #7a95ff);
  font-size: 15px;
  font-weight: 600;
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.1));
}
.lyr__translation {
  display: block;
  font-size: 11px;
  opacity: 0.75;
  margin-top: 2px;
}
/* 组件内设置：字号 / 对齐 / 翻译开关 */
.lyr--sm .lyr__line {
  font-size: 11px;
}
.lyr--md .lyr__line {
  font-size: 13px;
}
.lyr--lg .lyr__line {
  font-size: 16px;
}
.lyr--left .lyr__line {
  text-align: left;
}
.lyr--center .lyr__line {
  text-align: center;
}
</style>