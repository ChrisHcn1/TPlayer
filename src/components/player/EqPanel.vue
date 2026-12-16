<script setup lang="ts">
/**
 * 均衡器面板（正式版特性）
 *
 * 由 PlayerBar 的均衡器按钮唤起。内容在打开时挂载并加载后端已保存曲线。
 * 组成：
 *  - 总开关 + 输出增益（防削波 / 整体提亮）；
 *  - 实时合成幅频响应曲线（前端按 biquad 公式绘制，与听感一致）；
 *  - 预设场景卡片（覆盖不同使用需求，一键切换 + 平滑过渡）；
 *  - 10 段竖向滑块（拖动即时调音色，松手防抖下发）。
 */
import { computed, nextTick, onMounted, ref, watch } from 'vue'

import {
  allEqPresets,
  applyPreset,
  computeResponseCurve,
  deleteCustomPreset,
  EQ_FILTER_TYPES,
  resetEqualizer,
  saveCustomPreset,
  setBandFilter,
  setBandGain,
  setBandQ,
  setAutoEq,
  setAutoEqEnabled,
  setEqBypass,
  setEqEnabled,
  setOutputGain,
  setCrossfeed,
  useEqualizer,
  useEqualizerState,
  type EqFilterType,
} from '../../features/equalizer'
import {
  config as limiterConfigState,
  reductionDb as limiterReduction,
  clipping as limiterClipping,
  setLimiter,
} from '../../features/limiter'
import {
  abState,
  allDspPresets,
  applyDspPreset,
  captureAbSlot,
  currentDspPresetId,
  deleteDspPreset,
  saveDspPreset,
  switchAb,
} from '../../features/dsp'
import Modal from '../common/Modal.vue'
import Icon from '../common/Icon.vue'
import { t } from '../../i18n'

const { config, preset, error, OUTPUT_GAIN_MIN, OUTPUT_GAIN_MAX } = useEqualizerState()

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ (e: 'close'): void }>()

const canvasRef = ref<HTMLCanvasElement | null>(null)

/** 预设列表（内置 + 自定义，对象转数组） */
const presetList = computed(() =>
  Object.entries(allEqPresets()).map(([id, p]) => ({
    id,
    label: p.customName ? p.customName : t(p.nameKey),
    custom: Boolean(p.customName),
  })),
)

/** DSP 整套预设（EQ + 限制器） */
const dspList = computed(() =>
  allDspPresets().map((p) => ({
    id: p.id,
    label: p.customName ? p.customName : t(p.nameKey),
    custom: Boolean(p.customName),
  })),
)
const activeDspId = computed(() => currentDspPresetId())
const ab = abState()

/** 自动 EQ（LMS）配置：后端缺省字段在本地回落为默认参数 */
const autoEq = computed(() => config.value.autoEq ?? {
  enabled: false,
  stepSize: 0.02,
  filterOrder: 4,
  leak: 0.0005,
  strength: 0.6,
  maxGainDb: 6,
  minGainDb: -6,
  adaptIntervalMs: 100,
  targetCurveDb: [],
})

const AUTO_TARGETS = {
  flat: [] as number[],
  warmth: [4, 3, 2, 1, 0, 0, -1, -2, -2, -2],
  clarity: [-2, -1, 0, 1, 2, 3, 4, 4, 3, 2],
}

const autoTargetId = computed(() => {
  const curve = autoEq.value.targetCurveDb
  for (const [id, preset] of Object.entries(AUTO_TARGETS)) {
    if (preset.length === curve.length && preset.every((v, i) => Math.abs(v - curve[i]) < 0.01)) {
      return id
    }
  }
  return 'custom'
})

function onAutoToggle(event: Event): void {
  void setAutoEqEnabled((event.target as HTMLInputElement).checked)
}

function onAutoNumber(key: 'stepSize' | 'filterOrder' | 'strength' | 'adaptIntervalMs', event: Event): void {
  void setAutoEq({ [key]: Number((event.target as HTMLInputElement).value) })
}

function onAutoTarget(event: Event): void {
  const id = (event.target as HTMLSelectElement).value as keyof typeof AUTO_TARGETS
  if (AUTO_TARGETS[id]) void setAutoEq({ targetCurveDb: [...AUTO_TARGETS[id]] })
}

/** 自定义预设保存输入 */
const customName = ref('')
/** DSP 预设保存输入 */
const dspName = ref('')
/** 当前展开细调的频段索引（null = 无） */
const editBand = ref<number | null>(null)

/** 频段标签：≥1kHz 显示 1k / 16k，更紧凑 */
function bandLabel(freq: number): string {
  return freq >= 1000 ? `${freq / 1000}k` : `${freq}`
}

/** 响应曲线（对数频率 → dB），含输出增益；用于绘制与预览 */
const curve = computed(() => computeResponseCurve(config.value.bands))

function drawCurve(): void {
  const canvas = canvasRef.value
  if (!canvas) return
  const ctx = canvas.getContext('2d')
  if (!ctx) return
  const dpr = window.devicePixelRatio || 1
  const w = canvas.clientWidth
  const h = canvas.clientHeight
  canvas.width = Math.max(1, Math.floor(w * dpr))
  canvas.height = Math.max(1, Math.floor(h * dpr))
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
  ctx.clearRect(0, 0, w, h)

  const dbMin = -15
  const dbMax = 15
  const padX = 6
  const padY = 10
  const plotW = w - padX * 2
  const plotH = h - padY * 2
  const xOf = (hz: number): number =>
    padX + ((Math.log10(hz) - Math.log10(20)) / (Math.log10(20000) - Math.log10(20))) * plotW
  const yOf = (db: number): number => {
    const clamped = Math.max(dbMin, Math.min(dbMax, db))
    return padY + (1 - (clamped - dbMin) / (dbMax - dbMin)) * plotH
  }

  // 网格与刻度（0dB 主中线 + ±6/±12 辅助线）
  ctx.lineWidth = 1
  ctx.font = '10px var(--font-family, system-ui)'
  ctx.textBaseline = 'middle'
  for (const db of [12, 6, 0, -6, -12]) {
    const y = yOf(db)
    ctx.strokeStyle =
      db === 0 ? 'rgba(127,127,127,0.35)' : 'rgba(127,127,127,0.15)'
    ctx.beginPath()
    ctx.moveTo(padX, y)
    ctx.lineTo(w - padX, y)
    ctx.stroke()
  }

  const { freqs, db } = curve.value
  if (freqs.length > 1) {
    // 曲线下填充（品牌色渐变）
    const grad = ctx.createLinearGradient(0, padY, 0, padY + plotH)
    grad.addColorStop(0, 'rgba(0,0,0,0)')
    grad.addColorStop(1, 'rgba(99,102,241,0.18)')
    ctx.beginPath()
    ctx.moveTo(xOf(freqs[0]), yOf(db[0]))
    for (let i = 1; i < freqs.length; i++) ctx.lineTo(xOf(freqs[i]), yOf(db[i]))
    ctx.lineTo(xOf(freqs[freqs.length - 1]), yOf(0))
    ctx.lineTo(xOf(freqs[0]), yOf(0))
    ctx.closePath()
    ctx.fillStyle = grad
    ctx.fill()

    // 曲线描边
    ctx.beginPath()
    ctx.moveTo(xOf(freqs[0]), yOf(db[0]))
    for (let i = 1; i < freqs.length; i++) ctx.lineTo(xOf(freqs[i]), yOf(db[i]))
    ctx.strokeStyle = '#6366f1'
    ctx.lineWidth = 2
    ctx.stroke()
  }
}

onMounted(async () => {
  useEqualizer()
  await nextTick()
  drawCurve()
})

watch(
  () => [config.value.bands, config.value.outputGainDb, props.open],
  async () => {
    await nextTick()
    drawCurve()
  },
  { deep: true },
)

function onToggleEnabled(event: Event): void {
  const el = event.target as HTMLInputElement
  void setEqEnabled(el.checked)
}

function onPreset(id: string): void {
  void applyPreset(id)
}

function onBandInput(index: number, event: Event): void {
  const el = event.target as HTMLInputElement
  setBandGain(index, Number(el.value))
}

function onOutputGain(event: Event): void {
  const el = event.target as HTMLInputElement
  setOutputGain(Number(el.value))
}

function onBandQ(index: number, event: Event): void {
  const el = event.target as HTMLInputElement
  setBandQ(index, Number(el.value))
}

function onBandFilter(index: number, event: Event): void {
  const el = event.target as HTMLSelectElement
  setBandFilter(index, el.value as EqFilterType)
}

function onSavePreset(): void {
  if (saveCustomPreset(customName.value)) customName.value = ''
}

function onDeletePreset(id: string, event: Event): void {
  event.stopPropagation()
  deleteCustomPreset(id)
}

function onBypass(event: Event): void {
  void setEqBypass((event.target as HTMLInputElement).checked)
}

function onDspPreset(id: string): void {
  void applyDspPreset(id)
}

function onSaveDspPreset(): void {
  if (saveDspPreset(dspName.value)) dspName.value = ''
}

function onDeleteDspPreset(id: string, event: Event): void {
  event.stopPropagation()
  deleteDspPreset(id)
}

function onLimiterEnabled(event: Event): void {
  void setLimiter({ enabled: (event.target as HTMLInputElement).checked })
}

function onLimiterThreshold(event: Event): void {
  void setLimiter({ thresholdDb: Number((event.target as HTMLInputElement).value) })
}

function onLimiterRelease(event: Event): void {
  void setLimiter({ releaseMs: Number((event.target as HTMLInputElement).value) })
}

function onCrossfeedEnabled(event: Event): void {
  setCrossfeed({ enabled: (event.target as HTMLInputElement).checked })
}

function onCrossfeedLevel(event: Event): void {
  setCrossfeed({ level: Number((event.target as HTMLInputElement).value) })
}

/** 滤波器类型的 i18n 键 */
function filterLabelKey(filter: EqFilterType): string {
  return `player.eqFilter.${filter}`
}

/** 该类型是否需要增益滑块（lowPass/highPass/notch 的 gain 不参与） */
function bandUsesGain(filter: EqFilterType): boolean {
  return filter === 'peaking' || filter === 'lowShelf' || filter === 'highShelf'
}
</script>

<template>
  <Modal :open="open" :title="t('player.eq')" size="lg" @close="emit('close')">
    <div class="eq">
      <!-- 顶部：总开关 + 输出增益 -->
      <div class="eq__top">
        <label class="eq__switch">
          <input type="checkbox" :checked="config.enabled" @change="onToggleEnabled" />
          <span class="eq__switch-track"><span class="eq__switch-thumb" /></span>
          <span class="eq__switch-label">{{ t('player.eqEnable') }}</span>
        </label>

        <label class="eq__switch">
          <input
            type="checkbox"
            :checked="config.bypass"
            :aria-label="t('player.eqBypass')"
            @change="onBypass"
          />
          <span class="eq__switch-track"><span class="eq__switch-thumb" /></span>
          <span class="eq__switch-label">{{ t('player.eqBypass') }}</span>
        </label>

        <div class="eq__output">
          <span class="eq__output-label">{{ t('player.eqOutputGain') }}</span>
          <input
            class="eq__output-slider"
            type="range"
            :min="OUTPUT_GAIN_MIN"
            :max="OUTPUT_GAIN_MAX"
            step="0.5"
            :value="config.outputGainDb"
            :aria-label="t('player.eqOutputGainAria', { db: config.outputGainDb })"
            @input="onOutputGain"
          />
          <span class="eq__output-value">{{ config.outputGainDb.toFixed(1) }} dB</span>
        </div>
      </div>

      <!-- 自动 EQ：LMS 自适应跟踪，参数运行中热更新 -->
      <div class="eq__auto">
        <div class="eq__section-title">{{ t('player.eqAutoTitle') }}</div>
        <label class="eq__switch">
          <input type="checkbox" :checked="autoEq.enabled" @change="onAutoToggle" />
          <span class="eq__switch-track"><span class="eq__switch-thumb" /></span>
          <span class="eq__switch-label">{{ t('player.eqAutoEnable') }}</span>
        </label>
        <div v-if="autoEq.enabled" class="eq__auto-grid">
          <label class="eq__auto-row">
            <span>{{ t('player.eqAutoTarget') }}</span>
            <select :value="autoTargetId" @change="onAutoTarget">
              <option value="flat">{{ t('player.eqAutoTargetFlat') }}</option>
              <option value="warmth">{{ t('player.eqAutoTargetWarmth') }}</option>
              <option value="clarity">{{ t('player.eqAutoTargetClarity') }}</option>
              <option v-if="autoTargetId === 'custom'" value="custom">
                {{ t('player.eqAutoTargetCustom') }}
              </option>
            </select>
          </label>
          <label class="eq__auto-row">
            <span>{{ t('player.eqAutoStrength') }}</span>
            <input
              type="range"
              min="0"
              max="1"
              step="0.05"
              :value="autoEq.strength"
              @input="onAutoNumber('strength', $event)"
            />
            <span class="eq__auto-value">{{ autoEq.strength.toFixed(2) }}</span>
          </label>
          <label class="eq__auto-row">
            <span>{{ t('player.eqAutoStep') }}</span>
            <input
              type="number"
              min="0.0005"
              max="0.25"
              step="0.005"
              :value="autoEq.stepSize"
              @change="onAutoNumber('stepSize', $event)"
            />
          </label>
          <label class="eq__auto-row">
            <span>{{ t('player.eqAutoOrder') }}</span>
            <input
              type="number"
              min="1"
              max="16"
              step="1"
              :value="autoEq.filterOrder"
              @change="onAutoNumber('filterOrder', $event)"
            />
          </label>
          <label class="eq__auto-row">
            <span>{{ t('player.eqAutoInterval') }}</span>
            <input
              type="number"
              min="20"
              max="1000"
              step="10"
              :value="autoEq.adaptIntervalMs"
              @change="onAutoNumber('adaptIntervalMs', $event)"
            />
          </label>
        </div>
        <p class="eq__auto-hint">{{ t('player.eqAutoHint') }}</p>
      </div>

      <!-- 响应曲线 -->
      <div class="eq__curve">
        <canvas ref="canvasRef" class="eq__canvas" />
      </div>

      <!-- 预设场景 -->
      <div class="eq__section-title">{{ t('player.eqPresets') }}</div>
      <div class="eq__presets">
        <div v-for="p in presetList" :key="p.id" class="eq__preset-wrap">
          <button
            type="button"
            class="eq__preset"
            :class="{ 'eq__preset--active': preset === p.id }"
            @click="onPreset(p.id)"
          >
            {{ p.label }}
          </button>
          <button
            v-if="p.custom"
            type="button"
            class="eq__preset-del"
            :aria-label="t('player.eqPresetDelete')"
            :title="t('player.eqPresetDelete')"
            @click="onDeletePreset(p.id, $event)"
          >
            ×
          </button>
        </div>
      </div>
      <div class="eq__preset-save">
        <input
          v-model="customName"
          class="eq__preset-input"
          type="text"
          maxlength="32"
          :placeholder="t('player.eqPresetNameHint')"
          :aria-label="t('player.eqPresetNameHint')"
          @keydown.enter="onSavePreset"
        />
        <button type="button" class="eq__preset-save-btn" @click="onSavePreset">
          {{ t('player.eqPresetSave') }}
        </button>
      </div>

      <!-- DSP 整套预设：EQ + 限制器一键切换，A/B 槽无缝对比 -->
      <div class="eq__section-title">{{ t('dsp.presets') }}</div>
      <div class="eq__presets">
        <div v-for="p in dspList" :key="p.id" class="eq__preset-wrap">
          <button
            type="button"
            class="eq__preset"
            :class="{ 'eq__preset--active': activeDspId === p.id }"
            @click="onDspPreset(p.id)"
          >
            {{ p.label }}
          </button>
          <button
            v-if="p.custom"
            type="button"
            class="eq__preset-del"
            :aria-label="t('dsp.delete')"
            :title="t('dsp.delete')"
            @click="onDeleteDspPreset(p.id, $event)"
          >
            ×
          </button>
        </div>
      </div>
      <div class="eq__preset-save">
        <input
          v-model="dspName"
          class="eq__preset-input"
          type="text"
          maxlength="32"
          :placeholder="t('dsp.nameHint')"
          :aria-label="t('dsp.nameHint')"
          @keydown.enter="onSaveDspPreset"
        />
        <button type="button" class="eq__preset-save-btn" @click="onSaveDspPreset">
          {{ t('dsp.save') }}
        </button>
      </div>
      <div class="eq__ab">
        <span class="eq__ab-label">{{ t('dsp.abCompare') }}</span>
        <button type="button" class="eq__ab-btn" @click="captureAbSlot('A')">
          {{ t('dsp.setA') }}
        </button>
        <button type="button" class="eq__ab-btn" @click="captureAbSlot('B')">
          {{ t('dsp.setB') }}
        </button>
        <button type="button" class="eq__ab-btn eq__ab-btn--switch" @click="switchAb()">
          {{ t('dsp.switchTo', { slot: ab.current.value === 'A' ? t('dsp.slotB') : t('dsp.slotA') }) }}
        </button>
        <span class="eq__ab-slot">{{ ab.current.value }}</span>
      </div>

      <!-- 真峰值限制器 -->
      <div class="eq__section-title">{{ t('dsp.limiterTitle') }}</div>
      <div class="eq__limiter">
        <label class="eq__switch">
          <input
            type="checkbox"
            :checked="limiterConfigState.enabled"
            :aria-label="t('dsp.limiterEnable')"
            @change="onLimiterEnabled"
          />
          <span class="eq__switch-track"><span class="eq__switch-thumb" /></span>
          <span class="eq__switch-label">{{ t('dsp.limiterEnable') }}</span>
        </label>
        <label class="eq__limiter-row">
          <span>{{ t('dsp.limiterThreshold') }}</span>
          <input
            type="range"
            min="-12"
            max="0"
            step="0.5"
            :value="limiterConfigState.thresholdDb"
            :disabled="!limiterConfigState.enabled"
            :aria-label="t('dsp.limiterThreshold')"
            @input="onLimiterThreshold"
          />
          <span class="eq__limiter-value">{{ limiterConfigState.thresholdDb.toFixed(1) }} dB</span>
        </label>
        <label class="eq__limiter-row">
          <span>{{ t('dsp.limiterRelease') }}</span>
          <input
            type="range"
            min="20"
            max="500"
            step="10"
            :value="limiterConfigState.releaseMs"
            :disabled="!limiterConfigState.enabled"
            :aria-label="t('dsp.limiterRelease')"
            @input="onLimiterRelease"
          />
          <span class="eq__limiter-value">{{ Math.round(limiterConfigState.releaseMs) }} ms</span>
        </label>
        <div class="eq__limiter-status">
          <span>{{ t('dsp.reduction', { db: limiterReduction.toFixed(1) }) }}</span>
          <span v-if="limiterClipping" class="eq__clip">{{ t('dsp.clipping') }}</span>
          <span v-else class="eq__clip eq__clip--ok">{{ t('dsp.noClipping') }}</span>
        </div>
      </div>

      <!-- 交叉馈送：耳机空间化，低性能档自动旁通 -->
      <div class="eq__section-title">{{ t('dsp.crossfeedTitle') }}</div>
      <div class="eq__limiter">
        <label class="eq__limiter-row">
          <input
            type="checkbox"
            :checked="config.crossfeed?.enabled ?? false"
            :aria-label="t('dsp.crossfeedEnable')"
            @change="onCrossfeedEnabled"
          />
          <span class="eq__switch-label">{{ t('dsp.crossfeedEnable') }}</span>
        </label>
        <label class="eq__limiter-row">
          <span>{{ t('dsp.crossfeedLevel') }}</span>
          <input
            type="range"
            min="0"
            max="100"
            step="5"
            :value="config.crossfeed?.level ?? 30"
            :disabled="!config.crossfeed?.enabled"
            :aria-label="t('dsp.crossfeedLevel')"
            @input="onCrossfeedLevel"
          />
          <span class="eq__limiter-value">{{ config.crossfeed?.level ?? 30 }}%</span>
        </label>
        <p class="eq__limiter-status">{{ t('dsp.crossfeedHint') }}</p>
      </div>

      <!-- 10 段滑块：点击频段标签展开细调（滤波器类型 + Q） -->
      <div class="eq__section-title">{{ t('player.eqBands') }}</div>
      <div class="eq__bands">
        <div v-for="(b, i) in config.bands" :key="b.freq" class="eq__band">
          <input
            class="eq__slider"
            type="range"
            min="-15"
            max="15"
            step="0.5"
            :value="b.gainDb"
            :disabled="!bandUsesGain(b.filter)"
            :aria-label="t('player.eqBandGainAria', { freq: b.freq })"
            @input="onBandInput(i, $event)"
          />
          <button
            type="button"
            class="eq__band-freq eq__band-freq--btn"
            :class="{ 'eq__band-freq--on': editBand === i }"
            :title="t('player.eqBandDetailHint')"
            @click="editBand = editBand === i ? null : i"
          >
            {{ bandLabel(b.freq) }}
          </button>
          <div class="eq__band-gain">{{ b.gainDb.toFixed(1) }}</div>
        </div>
      </div>

      <!-- 频段细调：滤波器类型 + Q -->
      <div v-if="editBand !== null && config.bands[editBand]" class="eq__band-detail">
        <div class="eq__detail-head">
          {{ bandLabel(config.bands[editBand].freq) }} · {{ t('player.eqBandDetail') }}
        </div>
        <label class="eq__detail-row">
          <span>{{ t('player.eqFilterType') }}</span>
          <select
            :value="config.bands[editBand].filter"
            :aria-label="t('player.eqFilterType')"
            @change="onBandFilter(editBand!, $event)"
          >
            <option v-for="f in EQ_FILTER_TYPES" :key="f" :value="f">
              {{ t(filterLabelKey(f)) }}
            </option>
          </select>
        </label>
        <label class="eq__detail-row">
          <span>{{ t('player.eqBandQ') }}</span>
          <input
            type="range"
            min="0.1"
            max="10"
            step="0.1"
            :value="config.bands[editBand].q"
            :aria-label="t('player.eqBandQAria', { freq: config.bands[editBand].freq })"
            @input="onBandQ(editBand!, $event)"
          />
          <span class="eq__detail-q-value">{{ config.bands[editBand].q.toFixed(1) }}</span>
        </label>
      </div>

      <p v-if="error" class="eq__error">{{ error }}</p>

      <div class="eq__footer">
        <button type="button" class="eq__reset" @click="resetEqualizer()">
          <Icon name="refresh" :size="14" />
          {{ t('player.eqReset') }}
        </button>
        <span class="eq__hint">{{ t('player.eqHint') }}</span>
      </div>
    </div>
  </Modal>
</template>

<style scoped>
.eq {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
}

.eq__top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-4);
  flex-wrap: wrap;
}

/* 开关 */
.eq__switch {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  cursor: pointer;
  user-select: none;
}
.eq__switch input {
  position: absolute;
  opacity: 0;
  width: 0;
  height: 0;
}
.eq__switch-track {
  position: relative;
  width: 38px;
  height: 22px;
  border-radius: 999px;
  background-color: var(--color-bg-hover);
  transition: background-color 0.15s ease;
}
.eq__switch-thumb {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 18px;
  height: 18px;
  border-radius: 50%;
  background-color: #fff;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.3);
  transition: transform 0.15s ease;
}
.eq__switch input:checked + .eq__switch-track {
  background-color: var(--color-brand);
}
.eq__switch input:checked + .eq__switch-track .eq__switch-thumb {
  transform: translateX(16px);
}
.eq__switch-label {
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}

/* 输出增益 */
.eq__output {
  display: flex;
  align-items: center;
  gap: var(--space-2);
}
.eq__output-label {
  font-size: var(--font-size-sm);
  color: var(--color-text-tertiary);
}
.eq__output-slider {
  width: 120px;
  accent-color: var(--color-brand);
}
.eq__output-value {
  width: 52px;
  font-size: var(--font-size-sm);
  font-variant-numeric: tabular-nums;
  color: var(--color-text-secondary);
}

/* 曲线 */
.eq__curve {
  height: 140px;
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
  background-color: var(--color-bg);
  overflow: hidden;
}
.eq__canvas {
  width: 100%;
  height: 100%;
  display: block;
}

.eq__section-title {
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-semibold);
  letter-spacing: 0.04em;
  color: var(--color-text-tertiary);
  text-transform: uppercase;
}

/* 预设 */
.eq__presets {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2);
}
.eq__preset {
  padding: 6px 12px;
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  background-color: var(--color-bg);
  border: 1px solid var(--color-border-subtle);
  border-radius: 999px;
  cursor: pointer;
  transition:
    background-color 0.12s ease,
    border-color 0.12s ease,
    color 0.12s ease;
}
.eq__preset:hover {
  border-color: var(--color-border-strong);
  color: var(--color-text-primary);
}
.eq__preset--active {
  background-color: var(--color-brand);
  border-color: var(--color-brand);
  color: #fff;
}
.eq__preset-wrap {
  position: relative;
  display: inline-flex;
}
.eq__preset-del {
  position: absolute;
  top: -6px;
  right: -6px;
  width: 16px;
  height: 16px;
  padding: 0;
  font-size: 12px;
  line-height: 14px;
  color: var(--color-text-tertiary);
  background-color: var(--color-bg-elevated, var(--color-bg-hover));
  border: 1px solid var(--color-border-subtle);
  border-radius: 50%;
  cursor: pointer;
}
.eq__preset-del:hover {
  color: var(--color-danger);
}
.eq__preset-save {
  display: flex;
  gap: var(--space-2);
  margin-top: var(--space-2);
}
.eq__preset-input {
  flex: 1 1 auto;
  min-width: 0;
  padding: 6px 10px;
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
  background-color: var(--color-bg);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
}
.eq__preset-save-btn {
  flex: 0 0 auto;
  padding: 6px 12px;
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  background-color: var(--color-bg);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  cursor: pointer;
}
.eq__preset-save-btn:hover {
  color: var(--color-brand);
  border-color: var(--color-brand);
}

/* 频段滑块：竖向 */
.eq__bands {
  display: flex;
  justify-content: space-between;
  gap: var(--space-1);
}
.eq__band {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 4px;
  flex: 1 1 0;
}
.eq__slider {
  /* 竖向滑块仅用标准的 writing-mode，避免已废弃的 appearance: slider-vertical 告警 */
  writing-mode: vertical-lr;
  direction: rtl;
  width: 6px;
  height: 130px;
  accent-color: var(--color-brand);
  cursor: pointer;
}
.eq__band-freq {
  font-size: 10px;
  color: var(--color-text-tertiary);
}
.eq__band-freq--btn {
  padding: 2px 4px;
  border: 1px solid transparent;
  border-radius: var(--radius-xs, 4px);
  cursor: pointer;
}
.eq__band-freq--btn:hover {
  color: var(--color-text-primary);
  border-color: var(--color-border-subtle);
}
.eq__band-freq--on {
  color: var(--color-brand);
  border-color: var(--color-brand);
}
.eq__band-gain {
  font-size: 10px;
  font-variant-numeric: tabular-nums;
  color: var(--color-text-secondary);
}

/* 频段细调：滤波器类型 + Q */
.eq__band-detail {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  padding: var(--space-3);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
  background-color: var(--color-bg);
}
.eq__detail-head {
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-primary);
}
.eq__detail-row {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}
.eq__detail-row > span:first-child {
  flex: 0 0 80px;
}
.eq__detail-row select {
  flex: 1 1 auto;
  padding: 4px 8px;
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
}
.eq__detail-row input[type='range'] {
  flex: 1 1 auto;
  accent-color: var(--color-brand);
}
.eq__detail-q-value {
  flex: 0 0 32px;
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.eq__error {
  margin: 0;
  font-size: var(--font-size-sm);
  color: var(--color-danger);
}

.eq__footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
  flex-wrap: wrap;
}
.eq__reset {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 6px 12px;
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  background-color: var(--color-bg);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  cursor: pointer;
}
.eq__reset:hover {
  border-color: var(--color-border-strong);
  color: var(--color-text-primary);
}
.eq__hint {
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

/* A/B 对比槽 */
.eq__ab {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--space-2);
}
.eq__ab-label {
  font-size: var(--font-size-sm);
  color: var(--color-text-tertiary);
}
.eq__ab-btn {
  padding: 5px 10px;
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  background-color: var(--color-bg);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  cursor: pointer;
}
.eq__ab-btn:hover {
  border-color: var(--color-brand);
  color: var(--color-brand);
}
.eq__ab-btn--switch {
  color: var(--color-brand);
  border-color: var(--color-brand);
}
.eq__ab-slot {
  min-width: 18px;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-semibold);
  color: var(--color-brand);
  text-align: center;
}

/* 真峰值限制器 */
.eq__limiter {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  padding: var(--space-3);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
  background-color: var(--color-bg);
}
.eq__limiter-row {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}
.eq__limiter-row input {
  flex: 1;
  accent-color: var(--color-brand);
}
.eq__limiter-value {
  min-width: 58px;
  font-variant-numeric: tabular-nums;
  text-align: right;
}
.eq__limiter-status {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}
.eq__clip {
  padding: 2px 8px;
  color: var(--color-danger, #ef4444);
  border: 1px solid currentColor;
  border-radius: 999px;
}
.eq__clip--ok {
  color: var(--color-success, #22c55e);
}

/* 自动 EQ（LMS）：紧凑参数网格，控件沿用现有表单变量 */
.eq__auto {
  padding: var(--space-3) 0;
  border-bottom: 1px solid var(--color-border-subtle);
}
.eq__auto-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
  gap: var(--space-2);
  margin-top: var(--space-2);
}
.eq__auto-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
}
.eq__auto-row input[type='number'],
.eq__auto-row select {
  width: 92px;
  padding: 4px 6px;
  color: var(--color-text-primary);
  background-color: var(--color-bg);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
}
.eq__auto-row input[type='range'] {
  flex: 1;
  min-width: 60px;
}
.eq__auto-value {
  min-width: 32px;
  text-align: right;
  font-variant-numeric: tabular-nums;
}
.eq__auto-hint {
  margin: var(--space-2) 0 0;
  font-size: var(--font-size-xs);
  line-height: 1.5;
  color: var(--color-text-tertiary);
}
</style>
