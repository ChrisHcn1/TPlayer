<script setup lang="ts">
/**
 * 实验室·悬浮歌词（应用内浮层）
 *
 * 用于没有独立窗口能力的运行时：Android Tauri 与浏览器预览。
 * 桌面 Tauri 改用独立窗口（src/floating-lyrics/App.vue），本组件不挂载。
 * 显隐由 useFloatingLyrics().overlayVisible 控制，内容复用播放/歌词 store。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'

import { usePlayerStore } from '../../stores/player'
import { useLyricsStore } from '../../stores/lyrics'
import { useFloatingLyricsSettings } from '../../stores/floatingLyricsSettings'
import { useFloatingLyrics } from '../../lab/features/floating-lyrics'
import { toSingleLineLyric } from '../../utils/lyrics'
import { t } from '../../i18n'

const playerStore = usePlayerStore()
const lyricsStore = useLyricsStore()
const fl = useFloatingLyrics()
const flSettings = useFloatingLyricsSettings()
const router = useRouter()

const snapshot = computed(() => playerStore.snapshot)

const currentLine = computed(() => {
  const l = lyricsStore.lyrics
  if (!l) return { text: '', translation: '' }
  const idx = lyricsStore.currentLineIndexAt(snapshot.value.positionMs, snapshot.value.durationMs)
  const line = idx >= 0 ? l.lines[idx] : undefined
  return {
    text: toSingleLineLyric(line?.text),
    translation: toSingleLineLyric(line?.translation),
  }
})
watch(
  () => snapshot.value.trackId,
  (id) => {
    if (id) void lyricsStore.load(id)
    else lyricsStore.clear()
  },
  { immediate: true },
)

/* 重新显示时窗口可能已经变窄（分屏 / 旋转），先居中再收回可视区 */
watch(fl.overlayVisible, async (visible) => {
  if (!visible) return
  await nextTick()
  centerHorizontally()
  clampPosition()
})

const rootRef = ref<HTMLElement | null>(null)
const pos = ref({ x: 16, y: 96 })
const dragging = ref(false)
const dragOffset = ref({ x: 0, y: 0 })
let dragStartX = 0
let dragStartY = 0
let lastDragAt = 0
/** 用户手动拖动过就不再自动居中，尊重其摆放位置 */
let userPositioned = false

/** 首次显示 / 重新显示时把浮层水平居中，而不是贴着屏幕左边 */
function centerHorizontally(): void {
  const el = rootRef.value
  if (!el || typeof window === 'undefined' || userPositioned) return
  const width = el.offsetWidth || 180
  pos.value = { ...pos.value, x: Math.max(8, Math.round((window.innerWidth - width) / 2)) }
}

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
  dragStartX = e.clientX
  dragStartY = e.clientY
  dragOffset.value = { x: e.clientX - pos.value.x, y: e.clientY - pos.value.y }
  ;(e.target as HTMLElement)?.setPointerCapture?.(e.pointerId)
}
function onPointerMove(e: PointerEvent): void {
  if (!dragging.value) return
  if (Math.hypot(e.clientX - dragStartX, e.clientY - dragStartY) > 6) {
    lastDragAt = Date.now()
    userPositioned = true
  }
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
function onDoubleClick(): void {
  if (Date.now() - lastDragAt < 350) return
  void router.push('/songs')
}

onMounted(() => {
  window.addEventListener('pointermove', onPointerMove)
  window.addEventListener('pointerup', onPointerUp)
  window.addEventListener('resize', clampPosition)
  centerHorizontally()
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
    :style="{
      left: pos.x + 'px',
      top: pos.y + 'px',
      fontSize: flSettings.fontSize + 'px',
      color: flSettings.textColor,
    }"
    :class="{ 'floating-lyrics--dragging': dragging }"
    @pointerdown="onPointerDown"
    @dblclick.stop="onDoubleClick"
  >
    <span class="floating-lyrics__body">
      <span class="floating-lyrics__text">{{ currentLine.text || t('lab.floating.noLyrics') }}</span>
      <span v-if="currentLine.translation" class="floating-lyrics__translation">{{ currentLine.translation }}</span>
    </span>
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
  justify-content: center;
  /* 关闭按钮绝对定位到右侧，不再占据 flex 空间挤压文字；左右内边距对称，文字真正居中 */
  min-width: 180px;
  max-width: calc(100vw - 32px);
  padding: 4px 32px;
  background: transparent;
  color: inherit;
  text-shadow: 0 1px 2px rgba(0, 0, 0, 0.65);
  cursor: grab;
  user-select: none;
}
.floating-lyrics--dragging {
  cursor: grabbing;
}
.floating-lyrics__body {
  flex: 1 1 auto;
  width: 100%;
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.floating-lyrics__text {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  text-align: center;
  font-weight: 600;
  line-height: 1.3;
}
.floating-lyrics__translation {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  text-align: center;
  font-size: 0.8em;
  font-weight: 400;
  line-height: 1.25;
  opacity: 0.85;
}
.floating-lyrics__toggle {
  position: absolute;
  right: 4px;
  top: 50%;
  transform: translateY(-50%);
  flex: 0 0 auto;
  width: 24px;
  height: 24px;
  border: none;
  border-radius: 50%;
  background: transparent;
  color: inherit;
  cursor: pointer;
}
.floating-lyrics__toggle:hover {
  background: rgba(255, 255, 255, 0.14);
}
</style>
