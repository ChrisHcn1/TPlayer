/**
 * 真峰值限制器（正式版特性）
 *
 * 后端把限制器挂在共享 EQ 节点末尾，所有播放链路（原生 / ffmpeg / SACD）统一生效。
 * 本模块只维护前端配置回显与削波指示，参数持久化与音频处理都在 Rust 侧。
 */
import { ref } from 'vue'
import { listen } from '@tauri-apps/api/event'

import { isTauriRuntime } from '../services/ipc'
import { playerService } from '../services/player'
import type { LimiterConfig } from '../types'

const DEFAULT_LIMITER: LimiterConfig = { enabled: true, thresholdDb: -1, releaseMs: 80 }

const config = ref<LimiterConfig>({ ...DEFAULT_LIMITER })
const reductionDb = ref(0)
const clipping = ref(false)
const loaded = ref(false)
let unloading: (() => void) | null = null

/** 读取后端限制器配置并订阅削波状态事件（重复调用安全） */
export async function loadLimiter(): Promise<void> {
  if (isTauriRuntime()) {
    try {
      config.value = await playerService.getLimiter()
    } catch {
      config.value = { ...DEFAULT_LIMITER }
    }
    if (!unloading) {
      unloading = await listen<{ reductionDb: number; clipping: boolean }>(
        'dsp-limiter',
        (event) => {
          reductionDb.value = Number.isFinite(event.payload.reductionDb)
            ? Math.max(0, event.payload.reductionDb)
            : 0
          clipping.value = Boolean(event.payload.clipping)
        },
      )
    }
  }
  loaded.value = true
}

/** 更新限制器参数（立即下发后端，在播生效） */
export async function setLimiter(patch: Partial<LimiterConfig>): Promise<void> {
  const next = { ...config.value, ...patch }
  config.value = next
  if (!isTauriRuntime()) return
  const db = Math.max(-12, Math.min(0, next.thresholdDb))
  const release = Math.max(20, Math.min(500, next.releaseMs))
  await playerService.setLimiter(next.enabled, db, release)
}

/** 清空削波指示（用户点击确认后调用；后端下一帧会按真实状态重新置位） */
export function acknowledgeClipping(): void {
  clipping.value = false
}

export { config, reductionDb, clipping }

/** 挂载（App 启动时调用一次） */
export function useLimiter(): void {
  if (!loaded.value) void loadLimiter()
}

export function useLimiterState() {
  return {
    config,
    reductionDb,
    clipping,
    loaded,
    DEFAULT_LIMITER,
    setLimiter,
    acknowledgeClipping,
  }
}
