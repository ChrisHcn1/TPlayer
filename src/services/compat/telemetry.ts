/**
 * 本地统计 —— 兜底触发率、成功率、平均/最大耗时。
 *
 * 所有记录均 try/catch 包裹，绝不向主播放器抛出异常。
 * 统计结果默认仅保存在本地。
 */
import type { TelemetrySample } from './types'

interface TelemetryState {
  triggered: number
  success: number
  failed: number
  totalDecodeMs: number
  maxDecodeMs: number
}

function emptyState(): TelemetryState {
  return { triggered: 0, success: 0, failed: 0, totalDecodeMs: 0, maxDecodeMs: 0 }
}

export class Telemetry {
  private state: TelemetryState = emptyState()

  record(sample: TelemetrySample): void {
    try {
      this.state.triggered += 1
      if (sample.success) this.state.success += 1
      else this.state.failed += 1
      this.state.totalDecodeMs += sample.durationMs
      if (sample.durationMs > this.state.maxDecodeMs) this.state.maxDecodeMs = sample.durationMs
    } catch {
      /* 忽略 */
    }
  }

  /** 聚合快照（供调试） */
  snapshot(): {
    triggered: number
    success: number
    failed: number
    successRate: number
    avgMs: number
    maxMs: number
  } {
    const s = this.state
    return {
      triggered: s.triggered,
      success: s.success,
      failed: s.failed,
      successRate: s.triggered > 0 ? s.success / s.triggered : 0,
      avgMs: s.triggered > 0 ? s.totalDecodeMs / s.triggered : 0,
      maxMs: s.maxDecodeMs,
    }
  }
}
