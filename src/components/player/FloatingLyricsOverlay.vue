<script setup lang="ts">
/**
 * 实验室·悬浮歌词（应用内浮层）
 *
 * 用于没有独立窗口能力的运行时：Android Tauri 与浏览器预览。
 * 桌面 Tauri 改用独立窗口（src/floating-lyrics/App.vue），本组件不挂载。
 * 显隐由 useFloatingLyrics().overlayVisible 控制，内容复用播放/歌词 store。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'

import { usePlayerStore } from '../../stores/player'
import { useLyricsStore } from '../../stores/lyrics'
import { useFloatingLyrics } from '../../lab/features/floating-lyrics'
import { t } from '../../i18n'

const playerStore = usePlayerStore()
const lyricsStore = useLyricsStore()
const fl = useFloatingLyrics()

const snapshot = computed(() => playerStore.snapshot)
const currentLine = computed(() => {
  const l = lyricsStore.lyrics
  if (!l) return ''
  if (!l.synced) return l.lines[0]?.text ?? ''
  const idx = lyricsStore.activeLineIndexAt(snapshot.value.positionMs)
  return idx >= 0 ? l.lines[idx]?.text ?? '' : ''
})
watch(
  () => snapshot.value.trackId,
  (id) => {
    if (id) void lyricsStore.load(id)
    else lyricsStore.clear()
  },
  { immediate: true },
)

/* 重新显示时窗口可能已经变窄（分屏 / 旋转），先收回可视区 */
watch(fl.overlayVisible, async (visible) => {
  if (!visible) return
  await nextTick()
  clampPosition()
})

const rootRef = ref<HTMLElement | null>(null)
const pos = ref({ x: 16, y: 96 })
const dragging = ref(false)
const dragOffset = ref({ x: 0, y: 0 })

/** 分屏 / 旋转 / 折叠屏切换后窗口变窄，把浮层收回可视区域 */
function clampPosition(): void {
  const el = rootRef.value
  if (!el || typeof window === 'undefined') return
  const maxX = Math.max(0, window.innerWidth - el.offsetWidth - 8)
  const maxY = Math.max(0, window.innerHeight - el.offsetHeight - 8)
  pos.value = {
    x: Math.min(maxX, Math.max(8, pos.value.x)),
    y: Math.min(maxY, Math.max(8, pos.value.y)),
  }
}

function onPointerDown(e: PointerEvent): void {
  clampPosition()
  dragging.value = true
  dragOffset.value = { x: e.clientX - pos.value.x, y: e.clientY - pos.value.y }
  ;(e.target as HTMLElement)?.setPointerCapture?.(e.pointerId)
}
function onPointerMove(e: PointerEvent): void {
  if (!dragging.value) return
  const el = rootRef.value
  const maxX = Math.max(0, window.innerWidth - (el?.offsetWidth ?? 0) - 8)
  const maxY = Math.max(0, window.innerHeight - (el?.offsetHeight ?? 0) - 8)
  pos.value = {
    x: Math.min(maxX, Math.max(8, e.clientX - dragOffset.value.x)),
    y: Math.min(maxY, Math.max(8, e.clientY - dragOffset.value.y)),
  }
}
function onPointerUp(): void {
  dragging.value = false
}

onMounted(() => {
  window.addEventListener('pointermove', onPointerMove)
  window.addEventListener('pointerup', onPointerUp)
  window.addEventListener('resize', clampPosition)
  clampPosition()
})
onBeforeUnmount(() => {
  window.removeEventListener('pointermove', onPointerMove)
  window.removeEventListener('pointerup', onPointerUp)
  window.removeEventListener('resize', clampPosition)
})
</script>

<template>
  <div
    v-if="fl.overlayVisible.value"
    ref="rootRef"
    class="floating-lyrics"
    :style="{ left: pos.x + 'px', top: pos.y + 'px' }"
    :class="{ 'floating-lyrics--dragging': dragging }"
    @pointerdown="onPointerDown"
  >
    <span class="floating-lyrics__text">{{ currentLine || t('lab.floating.noLyrics') }}</span>
    <button
      type="button"
      class="floating-lyrics__toggle"
      :aria-label="t('lab.floating.hide')"
      :title="t('lab.floating.hide')"
      @click.stop="fl.close()"
    >
      ×
    </button>
  </div>
</template>

<style scoped>
.floating-lyrics {
  position: fixed;
  /* 高于全屏播放页与功能抽屉（--z-dropdown），低于模态框与 Toast */
  z-index: calc(var(--z-dropdown, 100) + 20);
  display: flex;
  align-items: center;
  gap: 8px;
  max-width: min(420px, calc(100vw - 32px));
  padding: 8px 12px;
  border-radius: 999px;
  color: var(--color-text-primary);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  box-shadow: var(--shadow-elevation-2);
  cursor: grab;
  user-select: none;
  backdrop-filter: blur(6px);
}
.floating-lyrics--dragging {
  cursor: grabbing;
}
.floating-lyrics__text {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--font-size-sm);
}
.floating-lyrics__toggle {
  flex: 0 0 auto;
  width: 28px;
  height: 28px;
  border: none;
  border-radius: 50%;
  background: transparent;
  color: var(--color-text-secondary);
  cursor: pointer;
}
.floating-lyrics__toggle:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}
</style>
