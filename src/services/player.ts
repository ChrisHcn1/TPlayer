/**
 * 播放服务：`IPlayer` 的运行时实现选择
 *
 *  - Tauri 环境：每个方法映射 src-tauri/src/commands/player.rs 的命令，
 *    subscribe 桥接后端 playback://event 推送；
 *  - 浏览器环境：使用 services/web 的本地逻辑引擎（不发声，但完整驱动播放状态）。
 *
 * 前端只依赖 types/player.ts 的 IPlayer 契约，不感知底层引擎差异。
 */
import { listen } from '@tauri-apps/api/event'

import type {
  CrossfadeCurve,
  EqBand,
  IPlayer,
  LimiterConfig,
  PlayContext,
  PlayMode,
  PlaybackEvent,
  PlaybackSnapshot,
  PlayerCapabilities,
} from '../types'

import { LONG_RUNNING_TIMEOUT_MS, callCommand, isTauriRuntime } from './ipc'
import { WebPlayer } from './web/player'

/** 前端默认（未初始化）播放快照：后端快照到达前，UI 的稳定初值 */
export function createIdleSnapshot(): PlaybackSnapshot {
  return {
    status: 'idle',
    trackId: null,
    positionMs: 0,
    durationMs: 0,
    volume: 1,
    muted: false,
    rate: 1,
    mode: 'order',
    error: null,
    errorCode: null,
  }
}

/**
 * 只读获取当前播放上下文（队列）。
 *
 * 与 `player_init` 的区别：不触发续播 / 引擎加载，可安全地由第二前端
 * （独立小组件、工作台窗口）或被「释放内存」后重建的主窗口调用，
 * 用来回填队列显示 —— 否则这些窗口的队列会一直为空。
 */
export async function fetchPlayContext(): Promise<PlayContext | null> {
  if (!isTauriRuntime()) return null
  return callCommand<PlayContext | null>('player_context')
}

/**
 * 在途快照请求（单飞）。
 *
 * 后端 `player` 是单一互斥体，切歌 / 连点 / 事件回拉叠加时会产生多个并发的
 * `player_snapshot`，全部排在播放命令后面争锁，反过来拉长"点下一首"的感知延迟。
 * 这里把并发拉取合并成一次；结果返回后自动清空，不会读到过期值。
 */
let snapshotInFlight: Promise<PlaybackSnapshot> | null = null

function requestSnapshot(): Promise<PlaybackSnapshot> {
  if (snapshotInFlight) return snapshotInFlight
  const pending = callCommand<PlaybackSnapshot>('player_snapshot')
  snapshotInFlight = pending
  const clear = (): void => {
    if (snapshotInFlight === pending) snapshotInFlight = null
  }
  pending.then(clear, clear)
  return pending
}

/** Tauri 实现：经 callCommand 调用 Rust 命令，subscribe 桥接 playback://event */
const tauriPlayer: IPlayer = {
  subscribe(listener: (event: PlaybackEvent) => void): () => void {
    let unlisten: (() => void) | null = null
    let disposed = false
    // listen 返回 Promise<UnlistenFn>：若在 Promise resolve 前就调用清理函数，
    // 旧实现会让订阅永久存活（泄漏）。用 disposed 标志补上该竞态。
    void listen<PlaybackEvent>('playback://event', (e) => listener(e.payload))
      .then((un) => {
        if (disposed) {
          un()
          return
        }
        unlisten = un
      })
      .catch(() => {
        /* 订阅建立失败：不阻断播放，也不产生未处理的 rejection */
      })
    return () => {
      disposed = true
      unlisten?.()
      unlisten = null
    }
  },
  init: () => callCommand<PlayContext | null>('player_init', undefined, { timeoutMs: LONG_RUNNING_TIMEOUT_MS }),
  capabilities: () => callCommand<PlayerCapabilities>('player_capabilities'),
  // 快照单飞：切歌、连点、事件回拉可能在同一瞬间发起多次拉取，
  // 合并为一次在途请求可显著减少对后端 player 锁的争用。
  snapshot: () => requestSnapshot(),
  play: (trackId: string, context?: PlayContext) =>
    callCommand('player_play', { trackId, context }, { timeoutMs: LONG_RUNNING_TIMEOUT_MS }),
  pause: () => callCommand('player_pause'),
  resume: () => callCommand('player_resume', undefined, { timeoutMs: LONG_RUNNING_TIMEOUT_MS }),
  stop: () => callCommand('player_stop'),
  next: () => callCommand('player_next', undefined, { timeoutMs: LONG_RUNNING_TIMEOUT_MS }),
  previous: () => callCommand('player_previous', undefined, { timeoutMs: LONG_RUNNING_TIMEOUT_MS }),
  seek: (positionMs: number) => callCommand('player_seek', { positionMs }),
  setVolume: (volume: number) => callCommand('player_set_volume', { volume }),
  setMuted: (muted: boolean) => callCommand('player_set_muted', { muted }),
  setMode: (mode: PlayMode) => callCommand('player_set_mode', { mode }),
  setRate: (rate: number) => callCommand('player_set_rate', { rate }),
  setAbLoop: (range: { aMs: number; bMs: number } | null) =>
    callCommand('player_set_ab_loop', {
      aMs: range?.aMs ?? null,
      bMs: range?.bMs ?? null,
    }),
  setCrossfade: (enabled: boolean, durationMs: number, curve?: CrossfadeCurve) =>
    callCommand('player_set_crossfade', { enabled, durationMs, curve }),
  setGapless: (enabled: boolean) => callCommand('player_set_gapless', { enabled }),
  setReplaygain: (enabled: boolean, targetLufs?: number) =>
    callCommand('player_set_replaygain', { enabled, targetLufs }),
  setEq: (enabled: boolean, bands: EqBand[], outputGainDb = 0, bypass = false) =>
    callCommand('player_set_eq', { enabled, bands, outputGainDb, bypass }),
  setLimiter: (enabled: boolean, thresholdDb: number, releaseMs: number) =>
    callCommand('player_set_limiter', { enabled, thresholdDb, releaseMs }),
  getLimiter: () => callCommand<LimiterConfig>('player_get_limiter'),
  setSleepTimer: (delayMs: number, waitTrackEnd: boolean) =>
    callCommand('player_set_sleep_timer', { delayMs, waitTrackEnd }),
  cancelSleepTimer: () => callCommand('player_cancel_sleep_timer'),
  sleepTimerStatus: () => callCommand('player_sleep_timer_status'),
  removeFromQueue: (index: number) => callCommand('player_remove_from_queue', { index }),
  moveInQueue: (from: number, to: number) => callCommand('player_move_in_queue', { from, to }),
  dispose: () => callCommand('player_dispose'),
}

/** 单例：Web 引擎在应用生命周期内复用同一个时钟与监听器集合 */
const webPlayer = new WebPlayer()

/**
 * 音频输出设备变化后重建后端输出流（Android 耳机插拔 / 蓝牙连接或断开）。
 *
 * 不属于 IPlayer 契约：仅 Tauri 运行时有效，浏览器预览静默跳过。
 * 由 `android-audio-device` 原生事件驱动，见 stores/player.ts。
 */
export function reopenOutput(): Promise<void> {
  if (!isTauriRuntime()) return Promise.resolve()
  return callCommand<void>('player_reopen_output')
}

/** 输出链路快照（独占是否生效 / Bit-Perfect 判定） */
export interface OutputStatus {
  requestedMode: 'shared' | 'exclusive' | 'asio'
  activeMode: 'shared' | 'exclusive' | 'asio'
  sampleRate: number
  bitsPerSample: number
  channels: number
  bitPerfect: boolean
  reason: string
  /** 独占端已写入设备的帧数（持续为 0 表示渲染线程未真正输出） */
  framesWritten: number
  /**
   * 当前平台输出链路能否交付 DoP（Rust `platform_backend::dop_supported()`）。
   * false 时 DSD 开关必须禁用并说明原因——请求会被后端换算成 pcm，不该让用户点了才报错。
   */
  dsdSupported: boolean
  /** 实际输出设备 / 驱动名（ASIO 驱动名；WASAPI / 共享为空） */
  device: string
  /** 源 DSD 采样率（0 表示 PCM 源） */
  dsdRate: number
  /** 当前是否以 DoP 直通输出 */
  dop: boolean
}

export type OutputMode = 'shared' | 'exclusive' | 'asio'
export type DsdMode = 'pcm' | 'dop'

/** 已注册的 ASIO 驱动（非 Windows 恒为空） */
export interface AsioDriverInfo {
  name: string
  clsid: string
  bits: number
  /** 64 位进程能否加载（32 位驱动为 false） */
  loadable: boolean
}

/** 读取当前输出链路状态（含 Bit-Perfect 判定与原因） */
export function getOutputStatus(): Promise<OutputStatus | null> {
  if (!isTauriRuntime()) return Promise.resolve(null)
  return callCommand<OutputStatus>('player_get_output_status')
}

/** 读取用户选择的输出模式 */
export function getOutputMode(): Promise<OutputMode> {
  if (!isTauriRuntime()) return Promise.resolve('shared')
  return callCommand<OutputMode>('player_get_output_mode')
}

/**
 * 切换输出模式并重建输出链路。
 * ASIO / 独占初始化失败时后端会自动回退，实际生效模式以 `getOutputStatus` 为准。
 */
export function setOutputMode(mode: OutputMode): Promise<OutputMode> {
  if (!isTauriRuntime()) return Promise.resolve(mode)
  return callCommand<OutputMode>('player_set_output_mode', { mode })
}

/** 枚举已注册的 ASIO 驱动（非 Windows 返回空列表） */
export function listAsioDrivers(): Promise<AsioDriverInfo[]> {
  if (!isTauriRuntime()) return Promise.resolve([])
  return callCommand<AsioDriverInfo[]>('player_list_asio_drivers')
}

/** 读取 DSD 输出模式（PCM 解码 / DoP 直通） */
export function getDsdMode(): Promise<DsdMode> {
  if (!isTauriRuntime()) return Promise.resolve('pcm')
  return callCommand<DsdMode>('player_get_dsd_mode')
}

/** 设置 DSD 输出模式；条件不满足时后端回退 PCM 并在状态里说明 */
export function setDsdMode(mode: DsdMode): Promise<DsdMode> {
  if (!isTauriRuntime()) return Promise.resolve(mode)
  return callCommand<DsdMode>('player_set_dsd_mode', { dsdMode: mode })
}

/** 探测默认输出设备是否支持给定采样率的独占输出 */
export function probeExclusiveOutput(sampleRate: number): Promise<boolean> {
  if (!isTauriRuntime()) return Promise.resolve(false)
  return callCommand<boolean>('player_probe_exclusive_output', { sampleRate })
}

/**
 * 零侵入接入音频格式兼容补丁：
 * 把原生 IPlayer 包进 CompatPlayer —— 正常文件走原生（零开销），
 * 仅当原生 play 失败时才在 Web Worker 内魔数识别 + 分级解码 + 兜底播放。
 * 不修改 tauriPlayer / webPlayer / WebPlayer / Rust 引擎的任何代码。
 */
import { createCompatPlayer } from './compat'

const basePlayer: IPlayer = isTauriRuntime() ? tauriPlayer : webPlayer

export const playerService: IPlayer = createCompatPlayer(basePlayer)
