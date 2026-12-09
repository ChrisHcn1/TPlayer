<script setup lang="ts">
/**
 * 甲板横向滑条（琥珀金外壳专用）
 *
 * 通用 pointer 拖拽滑条：拖动期间持续 emit('drag', ratio) 供父级本地预览，
 * 松手（pointerup）才 emit('commit', ratio) 提交最终值——与 ProgressBar 的
 * 「拖拽预览 + 松手提交」语义一致（进度 seek 用它，避免拖动中频繁寻址）。
 * 键盘：←/→ 按 keyStep 步进，Home/End 跳首尾，均走 commit。
 * 金色填充取 --color-brand（琥珀金界面开启时即琥珀金）。
 */
import { computed, ref } from 'vue'

interface Props {
  /** 当前比例 0..1；父级拖拽预览值优先时由父级计算后传入 */
  ratio: number
  disabled?: boolean
  /** 无障碍名（复用既有 i18n 键，如 player.progress） */
  ariaLabel: string
  /** 键盘 ←/→ 单步比例（0..1） */
  keyStep?: number
}

const props = withDefaults(defineProps<Props>(), {
  disabled: false,
  keyStep: 0.02,
})

const emit = defineEmits<{
  (e: 'drag', ratio: number): void
  (e: 'commit', ratio: number): void
  (e: 'cancel'): void
}>()

const trackRef = ref<HTMLElement | null>(null)
const dragging = ref(false)

const clamped = computed(() => Math.min(1, Math.max(0, props.ratio)))

function ratioFromEvent(event: PointerEvent): number {
  const el = trackRef.value
  if (!el) return 0
  const rect = el.getBoundingClientRect()
  if (rect.width === 0) return 0
  return Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width))
}

function onPointerDown(event: PointerEvent): void {
  if (props.disabled) return
  dragging.value = true
  ;(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId)
  emit('drag', ratioFromEvent(event))
}

function onPointerMove(event: PointerEvent): void {
  if (!dragging.value) return
  emit('drag', ratioFromEvent(event))
}

function onPointerUp(event: PointerEvent): void {
  if (!dragging.value) return
  dragging.value = false
  emit('commit', ratioFromEvent(event))
}

/** 系统手势 / 指针捕获中断：放弃本次拖拽，不提交旧位置 */
function onPointerCancel(): void {
  if (!dragging.value) return
  dragging.value = false
  emit('cancel')
}

/** 键盘步进：以当前显示比例为基础，直接走 commit（父级负责寻址） */
function nudge(delta: number): void {
  if (props.disabled) return
  emit('commit', Math.min(1, Math.max(0, clamped.value + delta)))
}

function onKeydown(event: KeyboardEvent): void {
  if (props.disabled) return
  if (event.key === 'ArrowRight') {
    event.preventDefault()
    nudge(props.keyStep)
  } else if (event.key === 'ArrowLeft') {
    event.preventDefault()
    nudge(-props.keyStep)
  } else if (event.key === 'Home') {
    event.preventDefault()
    emit('commit', 0)
  } else if (event.key === 'End') {
    event.preventDefault()
    emit('commit', 1)
  }
}
</script>

<template>
  <div
    ref="trackRef"
    class="amber-slider"
    :class="{ 'amber-slider--disabled': props.disabled }"
    role="slider"
    :aria-label="props.ariaLabel"
    :aria-valuemin="0"
    :aria-valuemax="100"
    :aria-valuenow="Math.round(clamped * 100)"
    :tabindex="props.disabled ? -1 : 0"
    @pointerdown="onPointerDown"
    @pointermove="onPointerMove"
    @pointerup="onPointerUp"
    @pointercancel="onPointerCancel"
    @lostpointercapture="onPointerCancel"
    @keydown="onKeydown"
  >
    <div class="amber-slider__rail" aria-hidden="true" />
    <div class="amber-slider__fill" :style="{ width: `${clamped * 100}%` }" aria-hidden="true" />
    <div
      class="amber-slider__thumb"
      :class="{ 'amber-slider__thumb--drag': dragging }"
      :style="{ left: `${clamped * 100}%` }"
      aria-hidden="true"
    />
  </div>
</template>

<style scoped>
.amber-slider {
  position: relative;
  display: flex;
  align-items: center;
  height: var(--size-control-h);
  width: 100%;
  cursor: pointer;
  touch-action: none;
}

.amber-slider--disabled {
  cursor: default;
}

.amber-slider__rail {
  width: 100%;
  height: 5px;
  background-color: var(--color-bg-hover);
  border-radius: var(--radius-full);
}

.amber-slider__fill {
  position: absolute;
  left: 0;
  top: 50%;
  height: 5px;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
  transform: translateY(-50%);
  pointer-events: none;
}

.amber-slider__thumb {
  position: absolute;
  top: 50%;
  width: 12px;
  height: 12px;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
  opacity: 0;
  transform: translate(-50%, -50%) scale(0.8);
  transition: opacity var(--transition-colors), transform var(--transition-colors);
  pointer-events: none;
}

.amber-slider:hover .amber-slider__thumb,
.amber-slider__thumb--drag {
  opacity: 1;
  transform: translate(-50%, -50%) scale(1);
}

.amber-slider:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
  border-radius: var(--radius-full);
}
</style>
