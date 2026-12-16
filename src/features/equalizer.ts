/**
 * 均衡器（Equalizer）—— 正式版特性
 *
 * 已从「实验室」毕业：代码迁至主项目（src/features），不再受 lab 开关门控，
 * 由播放器主界面（PlayerBar → EqPanel 抽屉）直接暴露。
 *
 * 后端是一组手写双二阶峰值滤波器（`src-tauri/src/player/engine.rs` 的
 * `EqProcessor`），10 段、每段 ±15 dB。这里只负责：
 *  - 维护前端滑块状态（gainDb / q / 输出增益）与预设场景；
 *  - 经 `player_get_eq` / `player_set_eq` 与后端同步；
 *  - 实时计算合成幅频响应曲线，供 UI 绘制（纯前端，无需后端额外数据）。
 *
 * 两段式提交：拖动滑块只改本地状态并**防抖**下发（拖动过程中连续下发会让后端
 * 反复重新调谐，虽已做系数插值但仍没必要），松手 / 停止 120ms 后才真正下发。
 *
 * 与 Rust 侧 `EqBand` / `EqConfig` 字段对应（后端 serialize 用 camelCase）：
 * `{ freq, gainDb, q }` 与 `{ enabled, bands, outputGainDb }`。
 */
import { ref } from 'vue'

import { callCommand, isTauriRuntime } from '../services/ipc'
import { EQ_CUSTOM_PRESETS_STORAGE_KEY } from '../constants'

/** 滤波器类型（与 Rust `EqFilterType` 对齐，camelCase） */
export type EqFilterType = 'peaking' | 'lowShelf' | 'highShelf' | 'lowPass' | 'highPass' | 'notch'

/** 滤波器类型列表（UI 下拉顺序） */
export const EQ_FILTER_TYPES: EqFilterType[] = [
  'peaking', 'lowShelf', 'highShelf', 'lowPass', 'highPass', 'notch',
]

/** 单个频段（与 Rust `EqBand` 对齐） */
export interface EqBand {
  /** 中心频率（Hz） */
  freq: number
  /** 增益（dB，-15 ~ +15） */
  gainDb: number
  /** Q 值（带宽，0.1 ~ 10） */
  q: number
  /** 滤波器类型；旧数据缺省按 peaking */
  filter: EqFilterType
}

/** 均衡器配置（与 Rust `EqConfig` 对齐） */
export interface EqConfig {
  enabled: boolean
  bands: EqBand[]
  /** 输出增益（dB，-12 ~ +12）：提升多段时为防削波可由用户压低，默认 0 */
  outputGainDb: number
  /** A/B 旁通：保留全部参数，仅临时旁路 EQ（后端干湿渐变，切换无爆音） */
  bypass: boolean
  /** 交叉馈送（Bauer 式）：缓解耳机头中效应；低性能档自动旁通 */
  crossfeed?: { enabled: boolean; level: number }
  /** 自动 EQ（LMS 自适应跟踪），与 Rust `AutoEqConfig` 对齐 */
  autoEq?: AutoEqConfig
}

/** 自动 EQ 配置与收敛参数（与 Rust `AutoEqConfig` 字段一一对应） */
export interface AutoEqConfig {
  enabled: boolean
  /** LMS 步长 μ（0.0005~0.25） */
  stepSize: number
  /** 滤波器抽头数（1~16） */
  filterOrder: number
  /** 泄漏系数（0~0.05） */
  leak: number
  /** 目标曲线强度（0~1） */
  strength: number
  /** 单段最大增益偏移（dB） */
  maxGainDb: number
  /** 单段最小增益偏移（dB） */
  minGainDb: number
  /** 自适应周期（ms，20~1000） */
  adaptIntervalMs: number
  /** 每段目标曲线（dB），空数组 = 平直 */
  targetCurveDb: number[]
}

function defaultAutoEq(): AutoEqConfig {
  return {
    enabled: false,
    stepSize: 0.02,
    filterOrder: 4,
    leak: 0.0005,
    strength: 0.6,
    maxGainDb: 6,
    minGainDb: -6,
    adaptIntervalMs: 100,
    targetCurveDb: [],
  }
}

function clampNum(value: unknown, min: number, max: number, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value)
    ? Math.max(min, Math.min(max, value))
    : fallback
}

function normalizeAutoEq(src?: Partial<AutoEqConfig> | null): AutoEqConfig {
  const base = defaultAutoEq()
  if (!src) return base
  return {
    enabled: Boolean(src.enabled),
    stepSize: clampNum(src.stepSize, 0.0005, 0.25, base.stepSize),
    filterOrder: Math.round(clampNum(src.filterOrder, 1, 16, base.filterOrder)),
    leak: clampNum(src.leak, 0, 0.05, base.leak),
    strength: clampNum(src.strength, 0, 1, base.strength),
    maxGainDb: clampNum(src.maxGainDb, 0, 15, base.maxGainDb),
    minGainDb: clampNum(src.minGainDb, -15, 0, base.minGainDb),
    adaptIntervalMs: Math.round(clampNum(src.adaptIntervalMs, 20, 1000, base.adaptIntervalMs)),
    targetCurveDb: Array.isArray(src.targetCurveDb)
      ? src.targetCurveDb.map((db) => clampNum(db, -15, 15, 0))
      : [],
  }
}

/** 预设场景 */
export interface EqPreset {
  /** 显示名对应的 i18n 键（如 player.eqPreset.flat） */
  nameKey: string
  /** 与 EQ_FREQUENCIES 一一对应的增益（dB） */
  gains: number[]
  /** Q 值：单值作用于全部频段，或按频段数组；缺省 1.0 */
  q?: number | number[]
  /** 滤波器类型：单值或按频段数组；缺省 peaking */
  filters?: EqFilterType | EqFilterType[]
  /** 自定义预设标记（有值则 nameKey 为用户给定名称，非 i18n 键） */
  customName?: string
}

/** 10 段默认中心频率（与后端 `EqConfig::default()` 一致，勿轻易改动） */
export const EQ_FREQUENCIES = [60, 170, 310, 600, 1000, 3000, 6000, 12000, 14000, 16000]

/**
 * 预设场景曲线。索引与 `EQ_FREQUENCIES` 一一对应。
 *
 * 覆盖不同使用需求：原声 / 摇滚 / 流行 / 爵士 / 古典 / 人声 / 重低音 / 电子 /
 * 金属 / 钢琴 / 原声乐器 / 高音增强 / 语音播客 / 游戏 / 影院 / 轻音乐 / 车载。
 * 数值控制在 ±8 dB 内（个别重低音 8dB），避免过度提升导致削波；
 * 部分场景用差异化的 Q 增强音色特征（默认 1.0）。
 */
export const EQ_PRESETS: Record<string, EqPreset> = {
  flat: { nameKey: 'player.eqPreset.flat', gains: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0] },
  rock: { nameKey: 'player.eqPreset.rock', gains: [5, 3, -1, -2, -1, 1, 3, 4, 4, 3] },
  pop: { nameKey: 'player.eqPreset.pop', gains: [-1, 1, 3, 4, 3, 0, -1, -1, -1, -1] },
  jazz: { nameKey: 'player.eqPreset.jazz', gains: [3, 2, 1, 2, -1, -1, 0, 1, 2, 3] },
  classical: { nameKey: 'player.eqPreset.classical', gains: [2, 1, 0, 0, 0, 0, -1, -2, -2, -3] },
  vocal: { nameKey: 'player.eqPreset.vocal', gains: [-2, -1, 0, 2, 4, 4, 3, 1, 0, -1] },
  bass: { nameKey: 'player.eqPreset.bass', gains: [8, 6, 4, 2, 0, 0, 0, 0, 0, 0], q: 1.2 },
  electronic: { nameKey: 'player.eqPreset.electronic', gains: [4, 2, 0, -2, 1, 2, 2, 3, 4, 4] },
  metal: { nameKey: 'player.eqPreset.metal', gains: [6, 4, 2, 1, -1, 0, 2, 3, 3, 3], q: 0.9 },
  piano: { nameKey: 'player.eqPreset.piano', gains: [-1, 0, 1, 2, 2, -1, -2, -3, -3, -3] },
  acoustic: {
    nameKey: 'player.eqPreset.acoustic',
    gains: [-2, 0, 1, 2, 1, 0, -1, -2, -2, -1],
    q: 1.1,
  },
  treble: { nameKey: 'player.eqPreset.treble', gains: [-3, -2, -1, 0, 1, 3, 5, 6, 6, 6] },
  speech: { nameKey: 'player.eqPreset.speech', gains: [-4, -2, 0, 3, 5, 5, 4, 2, 0, -2], q: 1.3 },
  game: { nameKey: 'player.eqPreset.game', gains: [3, 2, 0, 0, 0, 1, 2, 3, 3, 2] },
  movie: { nameKey: 'player.eqPreset.movie', gains: [4, 3, 1, 0, 0, 0, 1, 2, 4, 5], q: 1.1 },
  relax: { nameKey: 'player.eqPreset.relax', gains: [2, 1, 0, 0, -1, -1, -2, -2, -1, 0] },
  car: { nameKey: 'player.eqPreset.car', gains: [6, 4, 2, 0, 0, 0, 1, 2, 3, 3], q: 1.2 },
}

/** 默认 Q 值：峰值滤波器带宽，1.0 为适中 */
const DEFAULT_Q = 1.0
/** 输出增益范围 */
const OUTPUT_GAIN_MIN = -12
const OUTPUT_GAIN_MAX = 12
/** 防抖时长：拖动停止后再下发，避免后端被密集重调 */
const COMMIT_DEBOUNCE_MS = 120
/** 预设切换动画时长（ms） */
const PRESET_ANIM_MS = 220

/** 默认频段（DSP 预设构造整配置时复用；返回新数组） */
export function defaultBandsForPreset(): EqBand[] {
  return defaultBands()
}

function defaultBands(): EqBand[] {
  return EQ_FREQUENCIES.map((freq, i) => ({
    freq,
    gainDb: 0,
    q: DEFAULT_Q,
    filter: i === 0 ? 'lowShelf' : i === EQ_FREQUENCIES.length - 1 ? 'highShelf' : 'peaking',
  }))
}

function defaultConfig(): EqConfig {
  return {
    enabled: false,
    outputGainDb: 0,
    bypass: false,
    crossfeed: { enabled: false, level: 30 },
    autoEq: defaultAutoEq(),
    bands: defaultBands(),
  }
}

function clampGain(db: number): number {
  if (!Number.isFinite(db)) return 0
  return Math.max(-15, Math.min(15, db))
}

/** 解析预设的 Q 为「单值或按频段数组」 */
function resolveQ(p: EqPreset): number | number[] {
  return p.q ?? DEFAULT_Q
}

/** 取第 i 段的 Q（数组按索引，单值统一） */
function qFor(q: number | number[], i: number): number {
  if (Array.isArray(q)) return q[i] ?? DEFAULT_Q
  return q
}

/** 归一化滤波器类型；非法值回落到默认（首尾 shelf），兼容旧配置缺字段 */
function normalizeFilter(value: unknown, index: number): EqFilterType {
  if (typeof value === 'string' && EQ_FILTER_TYPES.includes(value as EqFilterType)) {
    return value as EqFilterType
  }
  return index === 0 ? 'lowShelf' : index === EQ_FREQUENCIES.length - 1 ? 'highShelf' : 'peaking'
}

/** 取预设第 i 段的滤波器类型 */
function filterFor(f: EqFilterType | EqFilterType[] | undefined, i: number): EqFilterType {
  if (!f) return normalizeFilter(undefined, i)
  if (Array.isArray(f)) return f[i] ?? normalizeFilter(undefined, i)
  return f
}

/* ---------- 模块级单例状态：面板与 activate 共用同一份 ---------- */

const config = ref<EqConfig>(defaultConfig())
const loaded = ref(false)
/** 当前预设名；与滑块值不一致时为 null（用户手动改过） */
const preset = ref<string | null>('flat')
const error = ref<string | null>(null)

let commitTimer: ReturnType<typeof setTimeout> | null = null

/** 读取后端已保存的 EQ 配置（浏览器预览回落默认值） */
export async function loadEqualizer(): Promise<void> {
  if (!isTauriRuntime()) {
    loaded.value = true
    return
  }
  try {
    const cfg = await callCommand<EqConfig>('player_get_eq')
    // 后端频段数可能因版本变化，以本地频率表为准对齐，避免长度不一致
    const bands = EQ_FREQUENCIES.map((freq, i) => {
      const src = cfg.bands?.[i]
      return {
        freq,
        gainDb: typeof src?.gainDb === 'number' ? clampGain(src.gainDb) : 0,
        q: typeof src?.q === 'number' ? src.q : DEFAULT_Q,
        filter: normalizeFilter(src?.filter, i),
      }
    })
    config.value = {
      enabled: Boolean(cfg.enabled),
      outputGainDb:
        typeof cfg.outputGainDb === 'number'
          ? Math.max(OUTPUT_GAIN_MIN, Math.min(OUTPUT_GAIN_MAX, cfg.outputGainDb))
          : 0,
      bands,
      bypass: Boolean(cfg.bypass),
      crossfeed: {
        enabled: Boolean(cfg.crossfeed?.enabled),
        level: Math.max(0, Math.min(100, cfg.crossfeed?.level ?? 30)),
      },
      autoEq: normalizeAutoEq(cfg.autoEq),
    }
    preset.value = matchPreset(bands.map((b) => b.gainDb))
    error.value = null
  } catch {
    // 读取失败保持本地默认，不阻塞面板渲染
  }
  loaded.value = true
}

/** 判断当前曲线是否命中某预设（含滤波器类型与 Q）；无命中返回 null */
function matchPreset(gains: number[]): string | null {
  for (const [id, p] of Object.entries(allEqPresets())) {
    if (p.gains.length !== gains.length) continue
    if (!p.gains.every((g, i) => Math.abs(g - gains[i]) < 0.01)) continue
    // 滤波器类型也需匹配，否则改了类型仍显示命中预设
    const filtersOk = config.value.bands.every(
      (b, i) => b.filter === filterFor(p.filters, i),
    )
    if (filtersOk) return id
  }
  return null
}

/** 下发当前配置到后端（立即，清除防抖） */
async function commit(): Promise<void> {
  if (commitTimer) {
    clearTimeout(commitTimer)
    commitTimer = null
  }
  if (!isTauriRuntime()) return
  try {
    await callCommand('player_set_eq', {
      enabled: config.value.enabled,
      bands: config.value.bands.map((b, i) => ({
        freq: b.freq,
        gainDb: clampGain(b.gainDb),
        q: b.q,
        filter: normalizeFilter(b.filter, i),
      })),
      outputGainDb: config.value.outputGainDb,
      bypass: config.value.bypass,
      crossfeed: config.value.crossfeed,
      autoEq: normalizeAutoEq(config.value.autoEq),
    })
    error.value = null
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : String(cause)
  }
}

/** 防抖下发：拖动滑块时用 */
function commitDebounced(): void {
  if (commitTimer) clearTimeout(commitTimer)
  commitTimer = setTimeout(() => {
    commitTimer = null
    void commit()
  }, COMMIT_DEBOUNCE_MS)
}

/** 设置某段增益（dB），触发防抖下发。拖动任意滑块即视为开启均衡器。 */
export function setBandGain(index: number, gainDb: number): void {
  const band = config.value.bands[index]
  if (!band) return
  band.gainDb = clampGain(gainDb)
  preset.value = matchPreset(config.value.bands.map((b) => b.gainDb))
  config.value.enabled = true
  commitDebounced()
}

/** 设置某段 Q 值，触发防抖下发 */
export function setBandQ(index: number, q: number): void {
  const band = config.value.bands[index]
  if (!band) return
  band.q = Math.max(0.1, Math.min(10, q))
  commitDebounced()
}

/** 设置某段滤波器类型，触发防抖下发；改类型视为自定义曲线 */
export function setBandFilter(index: number, filter: EqFilterType): void {
  const band = config.value.bands[index]
  if (!band || !EQ_FILTER_TYPES.includes(filter)) return
  band.filter = filter
  preset.value = null
  commitDebounced()
}

/** 设置输出增益（dB），触发防抖下发（用于防削波 / 整体提亮） */
export function setOutputGain(db: number): void {
  config.value.outputGainDb = Math.max(OUTPUT_GAIN_MIN, Math.min(OUTPUT_GAIN_MAX, db))
  commitDebounced()
}

/** 设置交叉馈送（强度 0-100；0 或 enabled=false 即旁通） */
export function setCrossfeed(patch: { enabled?: boolean; level?: number }): void {
  const cf = config.value.crossfeed ?? { enabled: false, level: 30 }
  config.value.crossfeed = {
    enabled: patch.enabled ?? cf.enabled,
    level: Math.max(0, Math.min(100, patch.level ?? cf.level)),
  }
  commitDebounced()
}

/**
 * 热更新自动 EQ 参数：只调用 `player_set_auto_eq`，不重建播放链、不改写用户曲线。
 * 后端复用既有 SetEq 引擎命令，Biquad 系数走 1024 样本斜坡，音频流不中断。
 */
export async function setAutoEq(patch: Partial<AutoEqConfig>): Promise<void> {
  config.value.autoEq = normalizeAutoEq({ ...config.value.autoEq, ...patch })
  if (!isTauriRuntime()) return
  try {
    await callCommand('player_set_auto_eq', config.value.autoEq)
    error.value = null
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : String(cause)
  }
}

/** 自动模式开关：开启时同时确保 EQ 主开关打开（否则自适应结果不会进入音频链）。 */
export async function setAutoEqEnabled(enabled: boolean): Promise<void> {
  if (enabled) config.value.enabled = true
  await setAutoEq({ enabled })
  if (enabled) await commit()
}

/** 设置总开关（立即下发——开关需要即时听感反馈） */
export async function setEqEnabled(enabled: boolean): Promise<void> {
  config.value.enabled = enabled
  await commit()
}

/** 切换 A/B 旁通：保留频段与输出增益，仅旁路 EQ（后端 512 样本干湿渐变，无爆音） */
export async function setEqBypass(bypass: boolean): Promise<void> {
  config.value.bypass = bypass
  await commit()
}

/** 当前完整 EQ 配置（DSP 预设保存用；返回深拷贝避免外部直接改响应式状态） */
export function getEqConfig(): EqConfig {
  return {
    enabled: config.value.enabled,
    outputGainDb: config.value.outputGainDb,
    bypass: false,
    bands: config.value.bands.map((b) => ({ ...b })),
    crossfeed: config.value.crossfeed ? { ...config.value.crossfeed } : undefined,
    autoEq: normalizeAutoEq(config.value.autoEq),
  }
}

/** 应用一整套 EQ 配置（DSP 预设切换用）：增益平滑过渡，参数即时生效 */
export async function applyEqConfig(target: EqConfig): Promise<void> {
  const start = config.value.bands.map((b) => b.gainDb)
  const end = target.bands.map((b) => clampGain(b.gainDb ?? 0))
  const q = target.bands.map((b) => b.q ?? DEFAULT_Q)
  const filters = target.bands.map((b, i) => normalizeFilter(b.filter, i))
  config.value.enabled = target.enabled
  config.value.outputGainDb = Math.max(
    OUTPUT_GAIN_MIN,
    Math.min(OUTPUT_GAIN_MAX, target.outputGainDb ?? 0),
  )
  config.value.bypass = false
  // DSP 预设是静态曲线，切换时关闭自动跟踪避免与用户选定曲线叠加。
  config.value.autoEq = normalizeAutoEq(target.autoEq ?? { enabled: false })
  preset.value = matchPreset(end)
  await tweenGains(start, end, q, filters)
  await commit()
}

/** 应用预设（带滑块平滑过渡 + 立即下发）。选任何预设即开启均衡器（含「原声」）。 */
export async function applyPreset(id: string): Promise<void> {
  const p = allEqPresets()[id]
  if (!p) return
  const start = config.value.bands.map((b) => b.gainDb)
  const end = EQ_FREQUENCIES.map((_, i) => clampGain(p.gains[i] ?? 0))
  const q = resolveQ(p)
  const pFilters = p.filters
  preset.value = id
  config.value.enabled = true
  await tweenGains(start, end, q, pFilters)
  await commit()
}

/** 滑块平滑过渡：从 start 渐变到 end，期间逐帧更新本地状态（曲线与滑块同步动画） */
function tweenGains(
  start: number[],
  end: number[],
  q: number | number[],
  filters?: EqFilterType | EqFilterType[],
): Promise<void> {
  return new Promise((resolve) => {
    const t0 = performance.now()
    const step = () => {
      const t = Math.min(1, (performance.now() - t0) / PRESET_ANIM_MS)
      const e = t < 0.5 ? 2 * t * t : 1 - (-2 * t + 2) * (-2 * t + 2) / 2 // easeInOutQuad
      config.value.bands = EQ_FREQUENCIES.map((freq, i) => ({
        freq,
        gainDb: clampGain(start[i] + (end[i] - start[i]) * e),
        q: qFor(q, i),
        filter: filterFor(filters, i),
      }))
      if (t < 1) requestAnimationFrame(step)
      else resolve()
    }
    requestAnimationFrame(step)
  })
}

/** 复位为原声（全部 0 dB）并关闭均衡器 */
export async function resetEqualizer(): Promise<void> {
  config.value.bands = defaultBands()
  preset.value = 'flat'
  config.value.enabled = false
  config.value.bypass = false
  config.value.autoEq = defaultAutoEq()
  await commit()
}

/* ---------- 自定义预设（localStorage 持久化） ---------- */

interface StoredCustomPreset {
  name: string
  bands: EqBand[]
  outputGainDb: number
}

function loadCustomPresets(): Record<string, StoredCustomPreset> {
  try {
    const raw = localStorage.getItem(EQ_CUSTOM_PRESETS_STORAGE_KEY)
    if (!raw) return {}
    const parsed = JSON.parse(raw) as Record<string, StoredCustomPreset>
    return parsed && typeof parsed === 'object' ? parsed : {}
  } catch {
    return {}
  }
}

function persistCustomPresets(all: Record<string, StoredCustomPreset>): void {
  try {
    localStorage.setItem(EQ_CUSTOM_PRESETS_STORAGE_KEY, JSON.stringify(all))
  } catch {
    /* 存储不可用：预设仅本次会话有效 */
  }
}

/** 自定义预设列表（响应式版本号，UI 借此重算） */
const customPresetsVersion = ref(0)

/** 所有预设（内置 + 自定义），供 UI 列表展示 */
export function allEqPresets(): Record<string, EqPreset> {
  const all: Record<string, EqPreset> = { ...EQ_PRESETS }
  const custom = loadCustomPresets()
  void customPresetsVersion.value
  for (const [id, cp] of Object.entries(custom)) {
    all[id] = {
      nameKey: '',
      customName: cp.name,
      gains: cp.bands.map((b) => b.gainDb),
      q: cp.bands.map((b) => b.q),
      filters: cp.bands.map((b) => normalizeFilter(b.filter, 0)),
    }
  }
  return all
}

/** 保存当前曲线为自定义预设 */
export function saveCustomPreset(name: string): boolean {
  const trimmed = name.trim()
  if (!trimmed) return false
  const all = loadCustomPresets()
  const id = `custom:${Date.now().toString(36)}`
  all[id] = {
    name: trimmed.slice(0, 32),
    bands: config.value.bands.map((b) => ({ ...b })),
    outputGainDb: config.value.outputGainDb,
  }
  persistCustomPresets(all)
  customPresetsVersion.value += 1
  preset.value = id
  return true
}

/** 删除自定义预设 */
export function deleteCustomPreset(id: string): void {
  if (!id.startsWith('custom:')) return
  const all = loadCustomPresets()
  delete all[id]
  persistCustomPresets(all)
  customPresetsVersion.value += 1
  if (preset.value === id) preset.value = null
}

/** 挂载均衡器（App 启动 / 抽屉首次打开时调用一次）。
 * 只做「读取一次后端配置」，滑块状态由面板直接读写本模块的单例 ref。
 */
export function useEqualizer(): void {
  if (!loaded.value) {
    void loadEqualizer()
  }
}

export function useEqualizerState() {
  return {
    config,
    loaded,
    preset,
    error,
    EQ_FREQUENCIES,
    EQ_PRESETS,
    EQ_FILTER_TYPES,
    OUTPUT_GAIN_MIN,
    OUTPUT_GAIN_MAX,
    allEqPresets,
    saveCustomPreset,
    deleteCustomPreset,
  }
}

/**
 * 计算合成幅频响应曲线（dB），供 UI 绘制响应图。纯前端，与后端 biquad 公式一致。
 * 在 20Hz~20kHz 对数取点，逐频段相乘得到复合响应，叠加输出增益。
 *
 * @param bands 当前频段（含 gainDb / q）
 * @param sampleRate 采样率（默认 44100）
 * @param points 采样点数（默认 160）
 * @returns { freqs, db } 对数频率数组与对应的 dB 值
 */
export function computeResponseCurve(
  bands: EqBand[],
  sampleRate = 44100,
  points = 160,
): { freqs: number[]; db: number[] } {
  const freqs: number[] = []
  const db: number[] = []
  for (let i = 0; i <= points; i++) {
    const freq = 20 * Math.pow(1000, i / points) // 20Hz .. 20kHz 对数
    let mag = 1.0
    for (const band of bands) {
      mag *= magnitudeAt(sampleRate, band.freq, band.gainDb, band.q, band.filter, freq)
    }
    freqs.push(freq)
    db.push(20 * Math.log10(mag) + (config.value?.outputGainDb ?? 0))
  }
  return { freqs, db }
}

/** 按滤波器类型返回 RBJ 系数（归一化后），与后端 biquad_coeffs 逐式对应 */
function coeffsFor(
  sampleRate: number,
  center: number,
  gainDb: number,
  q: number,
  filter: EqFilterType,
): [number, number, number, number, number] {
  const nyquist = sampleRate / 2
  const f0 = Math.max(20, Math.min(nyquist * 0.98, center)) / sampleRate
  const w = 2 * Math.PI * f0
  const cosw = Math.cos(w)
  const sinw = Math.sin(w)
  const qq = Math.max(0.1, Math.min(10, q))
  const a = Math.pow(10, Math.max(-15, Math.min(15, gainDb)) / 40)
  let b0: number, b1: number, b2: number, a0: number, a1: number, a2: number
  switch (filter) {
    case 'peaking': {
      const alpha = sinw / (2 * qq)
      b0 = 1 + alpha * a; b1 = -2 * cosw; b2 = 1 - alpha * a
      a0 = 1 + alpha / a; a1 = -2 * cosw; a2 = 1 - alpha / a
      break
    }
    case 'lowShelf': {
      const s = Math.max(0.1, Math.min(1, qq))
      const alpha = sinw / 2 * Math.sqrt((a + 1 / a) * (1 / s - 1) + 2)
      const t = 2 * Math.sqrt(a)
      b0 = a * ((a + 1) - (a - 1) * cosw + t * alpha)
      b1 = 2 * a * ((a - 1) - (a + 1) * cosw)
      b2 = a * ((a + 1) - (a - 1) * cosw - t * alpha)
      a0 = (a + 1) + (a - 1) * cosw + t * alpha
      a1 = -2 * ((a - 1) + (a + 1) * cosw)
      a2 = (a + 1) + (a - 1) * cosw - t * alpha
      break
    }
    case 'highShelf': {
      const s = Math.max(0.1, Math.min(1, qq))
      const alpha = sinw / 2 * Math.sqrt((a + 1 / a) * (1 / s - 1) + 2)
      const t = 2 * Math.sqrt(a)
      b0 = a * ((a + 1) + (a - 1) * cosw + t * alpha)
      b1 = -2 * a * ((a - 1) + (a + 1) * cosw)
      b2 = a * ((a + 1) + (a - 1) * cosw - t * alpha)
      a0 = (a + 1) - (a - 1) * cosw + t * alpha
      a1 = 2 * ((a - 1) - (a + 1) * cosw)
      a2 = (a + 1) - (a - 1) * cosw - t * alpha
      break
    }
    case 'lowPass': {
      const alpha = sinw / (2 * qq)
      const omc = 1 - cosw
      b0 = omc / 2; b1 = omc; b2 = omc / 2
      a0 = 1 + alpha; a1 = -2 * cosw; a2 = 1 - alpha
      break
    }
    case 'highPass': {
      const alpha = sinw / (2 * qq)
      const opc = 1 + cosw
      b0 = opc / 2; b1 = -opc; b2 = opc / 2
      a0 = 1 + alpha; a1 = -2 * cosw; a2 = 1 - alpha
      break
    }
    case 'notch': {
      const alpha = sinw / (2 * qq)
      b0 = 1; b1 = -2 * cosw; b2 = 1
      a0 = 1 + alpha; a1 = -2 * cosw; a2 = 1 - alpha
      break
    }
  }
  return [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
}

/** 在求值频率 evalHz 处计算某段的稳态幅值（线性） */
function magnitudeAt(
  sampleRate: number,
  center: number,
  gainDb: number,
  q: number,
  filter: EqFilterType,
  evalHz: number,
): number {
  const [b0, b1, b2, a1, a2] = coeffsFor(sampleRate, center, gainDb, q, filter)
  const w = (2 * Math.PI * evalHz) / sampleRate
  const cosw = Math.cos(w)
  const sinw = Math.sin(w)
  const c2 = 2 * cosw * cosw - 1
  const s2 = 2 * sinw * cosw
  const numRe = b0 + b1 * cosw + b2 * c2
  const numIm = -(b1 * sinw + b2 * s2)
  const denRe = 1 + a1 * cosw + a2 * c2
  const denIm = -(a1 * sinw + a2 * s2)
  return Math.sqrt(
    (numRe * numRe + numIm * numIm) / (denRe * denRe + denIm * denIm),
  )
}
