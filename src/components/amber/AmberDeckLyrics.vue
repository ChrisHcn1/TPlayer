<script setup lang="ts">
/**
 * 甲板 · 歌词页签（琥珀金外壳·AmberShell）
 *
 * 与右面板歌词页签（LyricsPanel）同一套 store 接线：
 *  - watch 当前 trackId 自动加载歌词；当前行由 lyricsStore.activeLineIndexAt 计算；
 *  - 当前行金色高亮并 smooth scroll 居中；点击某行 seek 到该行（含 offsetMs 校正）；
 *  - 无词 / 加载失败 / 未播放各有空态，失败可重试。
 */
import { computed, nextTick, ref, watch, type ComponentPublicInstance } from 'vue'
import { storeToRefs } from 'pinia'

import { useLyricsStore } from '../../stores/lyrics'
import { usePlayerStore } from '../../stores/player'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'

const lyricsStore = useLyricsStore()
const playerStore = usePlayerStore()
const { snapshot } = storeToRefs(playerStore)
const { lyrics, status } = storeToRefs(lyricsStore)

const activeIndex = computed(() =>
  lyricsStore.currentLineIndexAt(snapshot.value.positionMs, snapshot.value.durationMs),
)

const lineRefs = ref<HTMLElement[]>([])
const lastActiveIndex = ref(-1)

watch(
  () => snapshot.value.trackId,
  (trackId) => {
    lastActiveIndex.value = -1
    lineRefs.value = []
    if (trackId) void lyricsStore.load(trackId)
    else lyricsStore.clear()
  },
  { immediate: true },
)

watch(activeIndex, async (index) => {
  if (index === lastActiveIndex.value || index < 0) return
  lastActiveIndex.value = index
  await nextTick()
  lineRefs.value[index]?.scrollIntoView({ behavior: 'smooth', block: 'center' })
})

/** 稳定 ref 回调：避免每次渲染为每行创建新闭包导致 ref 反复解绑/重绑 */
function setLineRef(el: Element | ComponentPublicInstance | null): void {
  if (!(el instanceof HTMLElement)) return
  const index = Number(el.dataset.lineIndex)
  if (Number.isFinite(index)) lineRefs.value[index] = el
}

function seekToLine(timeMs: number): void {
  if (!lyrics.value?.synced) return
  void playerStore.seek(timeMs + lyrics.value.offsetMs)
}
</script>

<template>
  <div class="amber-lyrics">
    <!-- 加载中 -->
    <div v-if="status === 'loading'" class="amber-lyrics__state">
      <Icon name="loader" :size="22" spin />
      <p>{{ t('panel.lyricsLoading') }}</p>
    </div>

    <!-- 无歌词 -->
    <div v-else-if="status === 'empty'" class="amber-lyrics__state">
      <Icon name="lyrics" :size="26" />
      <p>{{ t('panel.noLyrics') }}</p>
      <p class="amber-lyrics__hint">{{ t('panel.noLyricsHint') }}</p>
    </div>

    <!-- 加载失败 -->
    <div v-else-if="status === 'error'" class="amber-lyrics__state">
      <Icon name="alert-triangle" :size="26" />
      <p>{{ t('panel.lyricsLoadFailed') }}</p>
      <button
        v-if="snapshot.trackId"
        type="button"
        class="amber-lyrics__retry"
        @click="lyricsStore.load(snapshot.trackId)"
      >
        <Icon name="refresh" :size="15" />
        {{ t('panel.retry') }}
      </button>
    </div>

    <!-- 歌词正文：逐行高亮当前行 -->
    <div v-else-if="lyrics" class="amber-lyrics__lines" :class="{ 'amber-lyrics__lines--plain': !lyrics.synced }">
      <button
        v-for="(line, index) in lyrics.lines"
        :key="index"
        :ref="setLineRef"
        :data-line-index="index"
        type="button"
        class="amber-lyrics__line"
        :class="{ 'amber-lyrics__line--active': lyrics.synced && index === activeIndex }"
        @click="seekToLine(line.timeMs)"
      >
        {{ line.text }}
        <!-- 双语歌词：后端解析双语 LRC 时已把译文合并到该行 translation -->
        <span v-if="line.translation" class="amber-lyrics__translation">{{ line.translation }}</span>
      </button>
    </div>

    <!-- 空闲（未播放） -->
    <div v-else class="amber-lyrics__state">
      <Icon name="music-off" :size="26" />
      <p>{{ t('panel.playTrackToShowLyrics') }}</p>
    </div>
  </div>
</template>

<style scoped>
.amber-lyrics {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
}

.amber-lyrics__state {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
  padding: var(--space-6) var(--space-3);
  color: var(--color-text-tertiary);
  font-size: var(--font-size-xs);
  text-align: center;
}

.amber-lyrics__hint {
  margin: 0;
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-disabled);
}

.amber-lyrics__retry {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  padding: var(--space-2) var(--space-3);
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  background-color: transparent;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-full);
  cursor: pointer;
}

.amber-lyrics__retry:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.amber-lyrics__lines {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  /* 只允许纵向滚动：长歌词换行显示，禁止底部出现横向滚动条
     （横向条会在甲板最底部形成一条灰白空带，观感上就是"空白"） */
  overflow-x: hidden;
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  padding: 30% var(--space-2);
  scrollbar-width: thin;
}

.amber-lyrics__lines--plain {
  gap: var(--space-3);
}

.amber-lyrics__line {
  padding: var(--space-1) var(--space-2);
  font-size: var(--font-size-sm);
  line-height: var(--line-height-sm);
  overflow-wrap: anywhere;
  text-align: left;
  color: var(--color-text-tertiary);
  text-align: left;
  background: transparent;
  border: none;
  border-radius: var(--radius-xs);
  cursor: pointer;
  transition: color var(--transition-colors);
}

.amber-lyrics__line:hover {
  color: var(--color-text-secondary);
}

/* 当前行金色高亮（琥珀金界面开启时 --color-brand 即琥珀金） */
.amber-lyrics__line--active {
  font-size: var(--font-size-md);
  font-weight: var(--font-weight-semibold);
  color: var(--color-brand);
}

.amber-lyrics__translation {
  display: block;
  margin-top: 2px;
  font-size: 0.85em;
  line-height: var(--line-height-sm);
  color: var(--color-text-tertiary);
  opacity: 0.82;
}
</style>
