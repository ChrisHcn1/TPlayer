<script setup lang="ts">
/**
 * Penpot 外壳·波形进度条
 *
 * 用曲目 id 做确定性 hash（FNV-1a 种子 + mulberry32 伪随机）生成 48 根伪随机竖条，
 * 同一曲目的波形每次渲染完全一致；已播放部分 accent 色（--color-brand），
 * 未播放部分 border 色（--color-border）。
 * 拖拽期间只更新本地预览比例，松手（pointerup）才提交 seek —— 与 ProgressBar 同款交互。
 */
import { computed, ref } from 'vue'

import { formatMs, progressRatio } from '../../utils/format'
import { t } from '../../i18n'

interface Props {
  /** 曲目 id：波形形状的随机种子（同一曲目恒定） */
  trackId: string | null
  positionMs: number
  durationMs: number
  /** 无曲目时禁用拖拽 */
  disabled?: boolean
}

const props = withDefaults(defineProps<Props>(), { disabled: false })

const emit = defineEmits<{ (e: 'seek', positionMs: number): void }>()

/** 竖条数量与高度范围（px），来自交付包波形样式 */
const BAR_COUNT = 48
const BAR_MIN_H = 4
const BAR_MAX_H = 14

/** 键盘快退 / 快进步长（毫秒），与 ProgressBar 保持一致 */
const SEEK_SMALL_MS = 5_000
const SEEK_LARGE_MS = 30_000

/** FNV-1a 32 位字符串 hash → uint32 种子（确定性：同 id 同种子） */
function hashSeed(input: string): number {
  let hash = 0x811c9dc5
  for (let i = 0; i < input.length; i++) {
    hash ^= input.charCodeAt(i)
    hash = Math.imul(hash, 0x01000193)
  }
  return hash >>> 0
}

/** mulberry32 伪随机数生成器：同种子同序列，保证同曲波形稳定 */
function mulberry32(seed: number): () => number {
  let a = seed >>> 0
  return () => {
    a = (a + 0x6d2b79f5) | 0
    let x = Math.imul(a ^ (a >>> 15), 1 | a)
    x = (x + Math.imul(x ^ (x >>> 7), 61 | x)) ^ x
    return ((x ^ (x >>> 14)) >>> 0) / 4294967296
  }
}

/** 波形高度序列：仅在 trackId 变化时重算 */
const barHeights = computed<number[]>(() => {
  const rand = mulberry32(hashSeed(props.trackId ?? ''))
  return Array.from(
    { length: BAR_COUNT },
    () => BAR_MIN_H + Math.round(rand() * (BAR_MAX_H - BAR_MIN_H)),
  )
})

const effectiveDuration = computed(() => Math.max(0, props.durationMs))
/** 播放比例：拖拽期间显示拖拽预览，其余时间跟随播放快照 */
const ratio = computed(() =>
  dragging.value ? dragRatio.value : progressRatio(props.positionMs, effectiveDuration.value),
)
const positionText = computed(() => formatMs(ratio.value * effectiveDuration.value))
const durationText = computed(() => formatMs(effectiveDuration.value))

const dragging = ref(false)
const dragRatio = ref(0)
const trackRef = ref<HTMLElement | null>(null)

function ratioFromEvent(event: PointerEvent): number {
  const el = trackRef.value
  if (!el) return 0
  const rect = el.getBoundingClientRect()
  if (rect.width === 0) return 0
  return Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width))
}

function onPointerDown(event: PointerEvent): void {
  if (props.disabled || effectiveDuration.value === 0) return
  dragging.value = true
  dragRatio.value = ratioFromEvent(event)
  ;(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId)
}

function onPointerMove(event: PointerEvent): void {
  if (!dragging.value) return
  dragRatio.value = ratioFromEvent(event)
}

function onPointerUp(): void {
  if (!dragging.value) return
  dragging.value = false
  emit('seek', Math.round(dragRatio.value * effectiveDuration.value))
}

/** 系统手势 / 指针捕获中断：放弃预览，不提交旧位置 */
function onPointerCancel(): void {
  dragging.value = false
}

function nudge(deltaMs: number): void {
  if (props.disabled || effectiveDuration.value === 0) return
  const target = Math.min(effectiveDuration.value, Math.max(0, props.positionMs + deltaMs))
  emit('seek', Math.round(target))
}

function onKeydown(event: KeyboardEvent): void {
  if (props.disabled || effectiveDuration.value === 0) return
  const step = event.shiftKey ? SEEK_LARGE_MS : SEEK_SMALL_MS
  if (event.key === 'ArrowRight') {
    event.preventDefault()
    nudge(step)
  } else if (event.key === 'ArrowLeft') {
    event.preventDefault()
    nudge(-step)
  } else if (event.key === 'Home') {
    event.preventDefault()
    emit('seek', 0)
  } else if (event.key === 'End') {
    event.preventDefault()
    emit('seek', Math.round(effectiveDuration.value))
  }
}
</script>

<template>
  <div class="wave" :class="{ 'wave--disabled': disabled }">
    <span class="wave__time u-tabular">{{ positionText }}</span>
    <div
      ref="trackRef"
      class="wave__bars"
      role="slider"
      :aria-label="t('player.progress')"
      :aria-valuemin="0"
      :aria-valuemax="Math.round(effectiveDuration / 1000)"
      :aria-valuenow="Math.round((ratio * effectiveDuration) / 1000)"
      :tabindex="disabled ? -1 : 0"
      @pointerdown="onPointerDown"
      @pointermove="onPointerMove"
      @pointerup="onPointerUp"
      @pointercancel="onPointerCancel"
      @lostpointercapture="onPointerCancel"
      @keydown="onKeydown"
    >
      <span
        v-for="(height, index) in barHeights"
        :key="index"
        class="wave__bar"
        :class="{ 'wave__bar--played': index / BAR_COUNT < ratio }"
        :style="{ height: `${height}px` }"
        aria-hidden="true"
      />
    </div>
    <span class="wave__time u-tabular">{{ durationText }}</span>
  </div>
</template>

<style scoped>
.wave {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  width: 100%;
  min-width: 0;
}

.wave__time {
  flex: 0 0 auto;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.wave__bars {
  display: flex;
  align-items: center;
  gap: 2px;
  flex: 1 1 auto;
  min-width: 0;
  height: 16px;
  cursor: pointer;
  touch-action: none;
}

.wave--disabled .wave__bars {
  cursor: default;
}

.wave__bars:focus-visible {
  outline: 2px solid var(--color-focus-ring);
  outline-offset: 2px;
  border-radius: var(--radius-xs);
}

.wave__bar {
  flex: 1 1 auto;
  min-width: 1px;
  background-color: var(--color-border);
  border-radius: var(--radius-full);
  transition: background-color var(--transition-colors);
}

/* 已播放部分 accent 色 */
.wave__bar--played {
  background-color: var(--color-brand);
}
</style>
