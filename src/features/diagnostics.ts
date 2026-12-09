/**
 * 诊断快照：从后端聚合「解码 → DSP → 输出」的可观测状态。
 *
 * 信号链面板里的前端设置开关只表示「用户想怎么设」；这里的快照表示
 * 「引擎当前实际做到了什么」。设备能力查询失败时字段为 null，不伪装。
 */
import { ref } from 'vue'

import { callCommand, isTauriRuntime } from '../services/ipc'

export interface DecodedDiag {
  sampleRate: number
  channels: number
  sampleFormat: string
  resampled: boolean
}

export interface ProcessingDiag {
  eqEnabled: boolean
  eqBypass: boolean
  limiterEnabled: boolean
  limiterReductionDb: number
  clipping: boolean
  replaygainEnabled: boolean
  crossfadeEnabled: boolean
  crossfadeDurationMs: number
  crossfadeCurve: string
}

export interface OutputDiag {
  backend: string
  deviceName: string | null
  deviceSampleRate: number | null
  deviceChannels: number | null
  deviceSampleFormat: string | null
  requestedSampleFormat: string
  sharedMixer: boolean
  bitPerfect: boolean
}

export interface LibraryDiag {
  trackCount: number
  sacdCacheVersion: string
}

/** 性能档位与欠载近似观测（全平台） */
export interface PerformanceDiag {
  tier: 'critical' | 'low' | 'medium' | 'high'
  tierLabel: string
  starvationCount: number
  lastStarvationAgoMs: number
  maxCallGapUs: number
  minRingLevel: number
  /** 已学习到的曲目降级规则数 */
  learnedRules?: number
}

export interface DiagnosticsReport {
  generatedAt: string
  decoded: DecodedDiag
  processing: ProcessingDiag
  output: OutputDiag
  library: LibraryDiag
  performance: PerformanceDiag
}

const report = ref<DiagnosticsReport | null>(null)
const loading = ref(false)
const error = ref('')

/** 拉取最新快照；Web 预览返回 null（没有真实音频引擎） */
export async function refreshDiagnostics(): Promise<DiagnosticsReport | null> {
  if (!isTauriRuntime()) {
    report.value = null
    return null
  }
  loading.value = true
  error.value = ''
  try {
    report.value = await callCommand<DiagnosticsReport>('player_diagnostics')
    return report.value
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : String(cause)
    return null
  } finally {
    loading.value = false
  }
}

export function useDiagnosticsState() {
  return { report, loading, error, refreshDiagnostics }
}

/** 崩溃与恢复状态 + 日志目录清单（来自真实运行标记与文件枚举） */
export interface LogFileInfo {
  name: string
  sizeBytes: number
  modifiedMs: number
}

export interface HealthReport {
  logDir: string
  files: LogFileInfo[]
  crashedLastRun: boolean
  libraryRestored: boolean
}

/** 拉取崩溃 / 日志状态；Web 预览返回 null */
export async function refreshHealth(): Promise<HealthReport | null> {
  if (!isTauriRuntime()) return null
  return callCommand<HealthReport>('diagnostics_health')
}

/** 读取指定日志文件末尾（后端限制 16 KB 默认 / 64 KB 上限）；Web 预览返回 null */
export async function readDiagnosticsLog(
  name: string,
  maxBytes?: number,
): Promise<string | null> {
  if (!isTauriRuntime()) return null
  return callCommand<string>('diagnostics_read_log', { name, maxBytes })
}

/** 重置实时性能计数（饥饿次数 / 回调间隔 / 环形水位） */
export async function resetPerformanceStats(): Promise<void> {
  if (!isTauriRuntime()) return
  await callCommand('diagnostics_reset_perf')
}

/** 用系统文件管理器打开日志目录（Android 会返回不支持） */
export async function openDiagnosticsLogDir(): Promise<void> {
  if (!isTauriRuntime()) return
  await callCommand('diagnostics_open_log_dir')
}
