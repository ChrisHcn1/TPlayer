<script setup lang="ts">
/** 频谱卡片：轻量 canvas + useAudioVisualizer().startLoop（复用现有分析器事件） */
import { ref, onMounted, onBeforeUnmount, watch } from 'vue'
import { useAudioVisualizer, drawWith } from '../../features/audio-visualizer'
import { isFeatureEnabled } from '../../mount'
import { isTauriRuntime } from '../../../services/ipc'
import { t } from '../../../i18n'

const canvasRef = ref<HTMLCanvasElement | null>(null)
const enabled = isFeatureEnabled('audio-visualizer')
const { startLoop } = useAudioVisualizer()
let stopLoop: (() => void) | null = null
let resizeObserver: ResizeObserver | null = null

function syncCanvas(): void {
  const c = canvasRef.value
  if (!c) return
  const dpr = Math.min(2, window.devicePixelRatio || 1)
  const w = Math.max(1, Math.round(c.clientWidth * dpr))
  const h = Math.max(1, Math.round(c.clientHeight * dpr))
  if (c.width !== w || c.height !== h) {
    c.width = w
    c.height = h
  }
}

onMounted(() => {
  syncCanvas()
  resizeObserver = new ResizeObserver(syncCanvas)
  if (canvasRef.value) resizeObserver.observe(canvasRef.value)
  if (enabled && isTauriRuntime()) stopLoop = startLoop(canvasRef.value)
  else drawWith(canvasRef.value, {
    style: 'bars', density: 'medium', gradient: 'aurora',
    lineWidth: 'normal', speed: 'normal', curve: 'smooth',
  })
})

onBeforeUnmount(() => {
  stopLoop?.()
  resizeObserver?.disconnect()
})

watch(() => enabled, () => {
  stopLoop?.()
  stopLoop = null
  if (enabled && isTauriRuntime()) stopLoop = startLoop(canvasRef.value)
})
</script>

<template>
  <div class="viz">
    <canvas ref="canvasRef" class="viz__canvas" aria-hidden="true" />
    <div v-if="!enabled || !isTauriRuntime()" class="viz__hint">
      {{ t('lab.workspace.visualizerHint') }}
    </div>
  </div>
</template>

<style scoped>
.viz {
  position: relative;
  height: 100%;
  min-height: 0;
}
.viz__canvas {
  display: block;
  width: 100%;
  height: 100%;
  border-radius: 6px;
  background: var(--color-bg-base, #1a1d24);
}
.viz__hint {
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 12px;
  text-align: center;
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
  background: var(--color-bg-base, rgba(26, 29, 36, 0.6));
  pointer-events: none;
}
</style>