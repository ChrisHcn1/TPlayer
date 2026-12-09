/**
 * DSP 预设框架：把 EQ + 真峰值限制器作为一整套配置保存 / 切换，
 * 并提供 A/B 对比槽（可把任意时刻的整套参数存到 A 或 B，再一键无缝来回切换）。
 *
 * 预设仅存在本机 localStorage；实际音频参数由 Rust 侧持久化 config.json 并生效。
 * 切换走 equalizer.applyEqConfig（增益帧内插值）+ limiter.setLimiter（即时），
 * 因此听感连续，不会因整套切换产生爆音。
 */
import { computed, ref } from 'vue'

import { DSP_AB_STORAGE_KEY, DSP_PRESETS_STORAGE_KEY } from '../constants'
import {
  applyEqConfig,
  defaultBandsForPreset,
  getEqConfig,
  type EqConfig,
  type EqPreset,
  EQ_PRESETS,
} from './equalizer'
import { config as limiterConfig, setLimiter } from './limiter'
import { useSettingsStore } from '../stores/settings'
import type { CrossfadeCurve, LimiterConfig } from '../types'

/** ReplayGain / 交叉淡化也纳入整套预设；旧 localStorage 快照缺字段时按缺省处理 */
export interface DspExtras {
  replaygain: { enabled: boolean; targetLufs: number; mode: 'track' | 'album' }
  crossfade: { enabled: boolean; duration_ms: number; curve: CrossfadeCurve }
}

export interface DspSnapshot {
  eq: EqConfig
  limiter: LimiterConfig
  extras?: DspExtras
}

export interface DspPreset {
  id: string
  /** 内置预设的 i18n 键；自定义预设使用 customName */
  nameKey: string
  customName?: string
  snapshot: DspSnapshot
}

type AbSlot = 'A' | 'B'

interface StoredDsp {
  presets: Record<string, { name: string; snapshot: DspSnapshot }>
  activeId: string
  slots: Partial<Record<AbSlot, DspSnapshot>>
  currentSlot: AbSlot
}

const presetsVersion = ref(0)
const activeId = ref('transparent')
const currentSlot = ref<AbSlot>('A')
const slots = ref<Partial<Record<AbSlot, DspSnapshot>>>({})
const loaded = ref(false)

function flatEq(): EqConfig {
  return { enabled: false, bypass: false, outputGainDb: 0, bands: defaultBandsForPreset() }
}

function eqFromPreset(p: EqPreset): EqConfig {
  return {
    enabled: true,
    bypass: false,
    outputGainDb: 0,
    bands: defaultBandsForPreset().map((b, i) => ({
      ...b,
      gainDb: p.gains[i] ?? 0,
      q: Array.isArray(p.q) ? (p.q[i] ?? b.q) : (p.q ?? b.q),
      filter: Array.isArray(p.filters)
        ? (p.filters[i] ?? b.filter)
        : (p.filters ?? b.filter),
    })),
  }
}

/** 各内置预设的响度 / 淡化策略（与 EQ 场景配套） */
function extrasForPreset(id: string): DspExtras {
  switch (id) {
    case 'reference':
      // 参考模式：关掉一切响度与淡化处理，最接近源码
      return {
        replaygain: { enabled: false, targetLufs: -14, mode: 'track' },
        crossfade: { enabled: false, duration_ms: 0, curve: 'equalPower' },
      }
    case 'live':
      return {
        replaygain: { enabled: true, targetLufs: -16, mode: 'album' },
        crossfade: { enabled: true, duration_ms: 600, curve: 'equalGain' },
      }
    default:
      return {
        replaygain: { enabled: true, targetLufs: -14, mode: 'track' },
        crossfade: { enabled: true, duration_ms: 1000, curve: 'equalPower' },
      }
  }
}

function snapshot(eqPreset: string, limiter: LimiterConfig, extrasId?: string): DspSnapshot {
  return {
    eq: eqFromPreset(EQ_PRESETS[eqPreset] ?? EQ_PRESETS.flat),
    limiter: { ...limiter },
    extras: extrasForPreset(extrasId ?? eqPreset),
  }
}

/** 应用预设的响度 / 淡化策略 */
async function applyExtras(extras: DspExtras | undefined): Promise<void> {
  if (!extras) return
  await useSettingsStore().applyDspExtras(extras)
}

/** 从设置 store 读取当前响度/淡化策略 */
function captureExtras(): DspExtras {
  const s = useSettingsStore()
  return {
    replaygain: { ...s.replaygain },
    crossfade: { ...s.crossfade },
  }
}

/** 内置 DSP 预设：每种场景都带自己的限制器策略 */
const BUILTIN: Record<string, DspPreset> = {
  transparent: {
    id: 'transparent',
    nameKey: 'dsp.preset.transparent',
    snapshot: snapshot('flat', { enabled: true, thresholdDb: -1, releaseMs: 80 }, 'transparent'),
  },
  warm: {
    id: 'warm',
    nameKey: 'dsp.preset.warm',
    snapshot: snapshot('jazz', { enabled: true, thresholdDb: -2, releaseMs: 100 }, 'warm'),
  },
  live: {
    id: 'live',
    nameKey: 'dsp.preset.live',
    snapshot: snapshot('vocal', { enabled: true, thresholdDb: -2, releaseMs: 60 }, 'live'),
  },
  bass: {
    id: 'bass',
    nameKey: 'dsp.preset.bass',
    snapshot: snapshot('bass', { enabled: true, thresholdDb: -3, releaseMs: 120 }, 'bass'),
  },
  reference: {
    id: 'reference',
    nameKey: 'dsp.preset.reference',
    // 参考模式：EQ 全关 + 限制器关闭，逐字节最接近源码（A/B 旁通的基准）
    snapshot: {
      eq: flatEq(),
      limiter: { enabled: false, thresholdDb: -1, releaseMs: 80 },
      extras: extrasForPreset('reference'),
    },
  },
}

function readStored(): StoredDsp | null {
  try {
    const raw = localStorage.getItem(DSP_PRESETS_STORAGE_KEY)
    const ab = localStorage.getItem(DSP_AB_STORAGE_KEY)
    if (!raw && !ab) return null
    const presets = raw ? (JSON.parse(raw) as StoredDsp['presets']) : {}
    const abData = ab ? (JSON.parse(ab) as Partial<StoredDsp>) : {}
    return {
      presets: presets && typeof presets === 'object' ? presets : {},
      activeId: abData.activeId ?? 'transparent',
      slots: abData.slots ?? {},
      currentSlot: abData.currentSlot === 'B' ? 'B' : 'A',
    }
  } catch {
    return null
  }
}

function persist(): void {
  try {
    const all = readStored()?.presets ?? {}
    localStorage.setItem(DSP_PRESETS_STORAGE_KEY, JSON.stringify(all))
    localStorage.setItem(
      DSP_AB_STORAGE_KEY,
      JSON.stringify({ activeId: activeId.value, slots: slots.value, currentSlot: currentSlot.value }),
    )
  } catch {
    /* 存储不可用：预设仅本次会话有效 */
  }
}

/** 初始化（只读取列表与 A/B 槽，不覆盖后端当前参数） */
export function useDsp(): void {
  if (loaded.value) return
  const stored = readStored()
  if (stored) {
    activeId.value = stored.activeId
    currentSlot.value = stored.currentSlot
    slots.value = stored.slots
  }
  loaded.value = true
}

/** 内置 + 自定义预设列表（响应式版本号，UI 借此重算） */
export function allDspPresets(): DspPreset[] {
  void presetsVersion.value
  useDsp()
  const custom = readStored()?.presets ?? {}
  return [
    ...Object.values(BUILTIN),
    ...Object.entries(custom).map(([id, item]) => ({
      id,
      nameKey: '',
      customName: item.name,
      snapshot: item.snapshot,
    })),
  ]
}

/** 当前激活预设 id（与滑块不一致时为 null，由 EQ 模块维护） */
export function currentDspPresetId(): string | null {
  useDsp()
  return activeId.value
}

/** 保存当前 EQ + 限制器为自定义 DSP 预设 */
export function saveDspPreset(name: string): boolean {
  const trimmed = name.trim()
  if (!trimmed) return false
  const all = readStored()?.presets ?? {}
  const id = `dsp-custom:${Date.now().toString(36)}`
  all[id] = {
    name: trimmed.slice(0, 32),
    snapshot: { eq: getEqConfig(), limiter: { ...limiterConfig.value }, extras: captureExtras() },
  }
  try {
    localStorage.setItem(DSP_PRESETS_STORAGE_KEY, JSON.stringify(all))
  } catch {
    /* 忽略 */
  }
  activeId.value = id
  persist()
  presetsVersion.value += 1
  return true
}

export function deleteDspPreset(id: string): void {
  if (!id.startsWith('dsp-custom:')) return
  const all = readStored()?.presets ?? {}
  delete all[id]
  try {
    localStorage.setItem(DSP_PRESETS_STORAGE_KEY, JSON.stringify(all))
  } catch {
    /* 忽略 */
  }
  if (activeId.value === id) activeId.value = 'transparent'
  presetsVersion.value += 1
}

/** 一键应用整套 DSP 预设（EQ 增益平滑过渡，限制器即时跟随） */
export async function applyDspPreset(id: string): Promise<void> {
  const preset = allDspPresets().find((p) => p.id === id)
  if (!preset) return
  await applyEqConfig(preset.snapshot.eq)
  await setLimiter(preset.snapshot.limiter)
  await applyExtras(preset.snapshot.extras)
  activeId.value = id
  persist()
}

/** 当前整套参数（A/B 槽保存用） */
export function captureCurrent(): DspSnapshot {
  return { eq: getEqConfig(), limiter: { ...limiterConfig.value }, extras: captureExtras() }
}

/** 把当前整套参数存入 A 或 B 槽 */
export function captureAbSlot(slot: AbSlot): void {
  slots.value = { ...slots.value, [slot]: captureCurrent() }
  persist()
}

/** 当前 A/B 槽（UI 回显是否可切换） */
export function abState() {
  useDsp()
  return {
    current: computed(() => currentSlot.value),
    hasA: computed(() => Boolean(slots.value.A)),
    hasB: computed(() => Boolean(slots.value.B)),
  }
}

/** 在 A/B 槽间切换；未设置的槽回落到「参考模式」（EQ 关 + 限制器关） */
export async function switchAb(): Promise<void> {
  useDsp()
  const target: AbSlot = currentSlot.value === 'A' ? 'B' : 'A'
  const snapshotToApply = slots.value[target] ?? BUILTIN.reference.snapshot
  await applyEqConfig(snapshotToApply.eq)
  await setLimiter(snapshotToApply.limiter)
  await applyExtras(snapshotToApply.extras)
  currentSlot.value = target
  persist()
}
