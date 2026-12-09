<script setup lang="ts">
/** 均衡器卡片：10 段精简滑块 + 响应曲线（复用 features/equalizer，非 Modal 全功能面板） */
import { computed, onMounted, watch, ref } from 'vue'
import {
  useEqualizer,
  useEqualizerState,
  computeResponseCurve,
  setBandGain,
  setEqEnabled,
  applyPreset,
} from '../../../features/equalizer'
import { t } from '../../../i18n'

const { config, loaded, preset, EQ_PRESETS } = useEqualizerState()
const canvasRef = ref<HTMLCanvasElement | null>(null)

useEqualizer()

const bands = computed(() => config.value?.bands ?? [])
const presetNames = computed(() => Object.entries(EQ_PRESETS).slice(0, 8))
const presetName = computed(() => {
  if (!preset.value) return t('lab.workspace.eqCustom')
  const def = EQ_PRESETS[preset.value]
  return def ? (t(def.nameKey) || def.nameKey) : t('lab.workspace.eqCustom')
})

watch(bands, () => drawCurve(), { deep: true })
watch(() => config.value?.outputGainDb, drawCurve)

function drawCurve(): void {
  const c = canvasRef.value
  if (!c || bands.value.length === 0) return
  const dpr = Math.min(2, window.devicePixelRatio || 1)
  c.width = Math.max(1, Math.round(c.clientWidth * dpr))
  c.height = Math.max(1, Math.round(c.clientHeight * dpr))
  const ctx = c.getContext('2d')
  if (!ctx) return
  const { db } = computeResponseCurve(bands.value)
  const w = c.width
  const h = c.height
  ctx.clearRect(0, 0, w, h)

  // 中线（0 dB）
  ctx.strokeStyle = 'rgba(148,163,184,0.25)'
  ctx.lineWidth = 1
  ctx.beginPath()
  ctx.moveTo(0, h / 2)
  ctx.lineTo(w, h / 2)
  ctx.stroke()

  const maxDb = 18
  ctx.strokeStyle = '#7a95ff'
  ctx.lineWidth = 2 * dpr
  ctx.lineJoin = 'round'
  ctx.beginPath()
  db.forEach((value, i) => {
    const x = (i / (db.length - 1)) * w
    const y = h / 2 - (Math.max(-maxDb, Math.min(maxDb, value)) / maxDb) * (h / 2)
    if (i === 0) ctx.moveTo(x, y)
    else ctx.lineTo(x, y)
  })
  ctx.stroke()
}

onMounted(() => {
  requestAnimationFrame(drawCurve)
})
</script>

<template>
  <div class="eqm">
    <div class="eqm__head">
      <label class="eqm__toggle">
        <input
          type="checkbox"
          :checked="config?.enabled || false"
          :disabled="!loaded"
          @change="setEqEnabled(($event.target as HTMLInputElement).checked)"
        />
        <span>{{ t('lab.workspace.eqEnabled') }}</span>
      </label>
      <span class="eqm__preset">{{ presetName }}</span>
    </div>

    <canvas ref="canvasRef" class="eqm__curve" aria-hidden="true" />

    <div class="eqm__bands">
      <div v-for="(band, idx) in bands" :key="idx" class="eqm__band">
        <input
          class="eqm__slider"
          type="range"
          min="-15"
          max="15"
          step="0.5"
          :value="band.gainDb"
          :aria-label="t('lab.workspace.eqBand', { freq: band.freq })"
          @input="setBandGain(idx, Number(($event.target as HTMLInputElement).value))"
        />
        <span class="eqm__freq">{{ band.freq >= 1000 ? `${band.freq / 1000}k` : band.freq }}</span>
      </div>
    </div>

    <div class="eqm__presets">
      <button
        v-for="[id, def] in presetNames"
        :key="id"
        class="eqm__preset-btn"
        :title="t(def.nameKey) || def.nameKey"
        @click="applyPreset(id)"
      >
        {{ t(def.nameKey) || def.nameKey }}
      </button>
    </div>
  </div>
</template>

<style scoped>
.eqm {
  height: 100%;
  display: flex;
  flex-direction: column;
  gap: 10px;
  min-height: 0;
}
.eqm__head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
  flex-shrink: 0;
}
.eqm__toggle {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  cursor: pointer;
}
.eqm__toggle input {
  accent-color: var(--color-brand, #7a95ff);
}
.eqm__curve {
  width: 100%;
  height: 56px;
  border-radius: 6px;
  background: var(--color-bg-base, rgba(255, 255, 255, 0.02));
  flex-shrink: 0;
}
.eqm__bands {
  display: flex;
  gap: 4px;
  flex: 1;
  min-height: 60px;
  overflow-x: auto;
}
.eqm__band {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 4px;
  flex: 1 1 0;
  min-width: 18px;
}
.eqm__slider {
  writing-mode: vertical-lr;
  direction: rtl;
  width: 18px;
  flex: 1;
  min-height: 50px;
  accent-color: var(--color-brand, #7a95ff);
  cursor: pointer;
}
.eqm__freq {
  font-size: 9px;
  color: var(--color-text-tertiary, #6b7280);
  white-space: nowrap;
}
.eqm__presets {
  display: flex;
  gap: 4px;
  flex-wrap: wrap;
  flex-shrink: 0;
}
.eqm__preset-btn {
  font-size: 10px;
  padding: 4px 8px;
  border-radius: 999px;
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.1));
  background: transparent;
  color: var(--color-text-secondary, #9aa4b2);
  cursor: pointer;
}
.eqm__preset-btn:hover {
  border-color: var(--color-brand, #7a95ff);
  color: var(--color-brand, #7a95ff);
}
</style>