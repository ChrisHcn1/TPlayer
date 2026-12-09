/**
 * 音频转换服务
 *
 *  - Tauri 实现：converter_start / converter_cancel / converter_probe_files 命令，
 *    订阅 Rust 侧 converter://event（真实 ffmpeg 转码，进度/取消/失败全覆盖）；
 *  - Web mock：浏览器预览环境用本地定时器模拟同一套事件结构，UI 联调零改动。
 */
import { listen } from '@tauri-apps/api/event'

import type {
  ConvertEvent,
  ConvertFileProbe,
  ConvertOptions,
  ConvertTaskStart,
  ConverterService,
} from '../types'
import { callCommand, isTauriRuntime } from './ipc'
import { t } from '../i18n'

const tauriConverter: ConverterService = {
  async start(tasks: ConvertTaskStart[], options: ConvertOptions): Promise<void> {
    await callCommand('converter_start', { tasks, options })
  },

  async cancel(): Promise<void> {
    await callCommand('converter_cancel')
  },

  async probeFiles(paths: string[]): Promise<ConvertFileProbe[] | null> {
    try {
      return await callCommand<ConvertFileProbe[]>('converter_probe_files', { paths })
    } catch {
      return null
    }
  },

  subscribe(listener: (event: ConvertEvent) => void): () => void {
    let unlisten: (() => void) | null = null
    let disposed = false
    // 与 playback 订阅同理：覆盖「Promise 未 resolve 就被注销」的竞态
    void listen<ConvertEvent>('converter://event', (event) => listener(event.payload))
      .then((un) => {
        if (disposed) {
          un()
          return
        }
        unlisten = un
      })
      .catch(() => {
        /* 订阅建立失败：不阻断转换，也不产生未处理的 rejection */
      })
    return () => {
      disposed = true
      unlisten?.()
      unlisten = null
    }
  },
}

/** Web mock：定时器模拟顺序转码，事件结构与 Rust 侧完全一致 */
class WebConverter implements ConverterService {
  private listeners = new Set<(event: ConvertEvent) => void>()
  private timer: ReturnType<typeof setInterval> | null = null
  private queue: ConvertTaskStart[] = []
  private total = 0
  private currentProgress = 0
  private cancelled = false

  subscribe(listener: (event: ConvertEvent) => void): () => void {
    this.listeners.add(listener)
    return () => {
      this.listeners.delete(listener)
    }
  }

  private emit(event: ConvertEvent): void {
    this.listeners.forEach((listener) => listener(event))
  }

  async start(tasks: ConvertTaskStart[]): Promise<void> {
    if (tasks.length === 0) throw new Error(t('converterService.emptyFiles'))
    if (this.timer !== null) throw new Error(t('converterService.alreadyRunning'))
    // 浏览器预览：模拟后端 expand_input 的展开（.cue/.iso → 多条分轨，其余 → 单文件）
    const work: ConvertTaskStart[] = []
    for (const task of tasks) {
      const ext = task.path.split('.').pop()?.toLowerCase()
      if (ext === 'cue' || ext === 'iso') {
        for (let i = 0; i < 3; i++) work.push({ id: `${task.id}#${i}`, path: `${task.path}#${i}` })
      } else {
        work.push(task)
      }
    }
    this.queue = work
    this.total = work.length
    this.currentProgress = 0
    this.cancelled = false
    this.timer = setInterval(() => this.tick(), 240)
  }

  private tick(): void {
    if (this.cancelled) {
      this.finish(true)
      return
    }
    const current = this.queue[0]
    if (!current) {
      this.finish(false)
      return
    }
    if (this.currentProgress === 0) {
      this.emit({ type: 'started', payload: { taskId: current.id, outputPath: `模拟输出/${current.path}` } })
    }
    this.currentProgress = Math.min(100, this.currentProgress + Math.round(8 + Math.random() * 14))
    if (this.currentProgress >= 100) {
      this.emit({ type: 'completed', payload: { taskId: current.id, outputPath: `模拟输出/${current.path}` } })
      this.queue.shift()
      this.currentProgress = 0
      if (this.queue.length === 0) this.finish(false)
    } else {
      this.emit({ type: 'progress', payload: { taskId: current.id, progress: this.currentProgress } })
    }
  }

  private finish(cancelled: boolean): void {
    if (this.timer !== null) {
      clearInterval(this.timer)
      this.timer = null
    }
    this.emit({
      type: 'finished',
      payload: { completed: this.total - this.queue.length, failed: 0, cancelled },
    })
    this.queue = []
    this.total = 0
    this.currentProgress = 0
  }

  async cancel(): Promise<void> {
    this.cancelled = true
  }

  async probeFiles(): Promise<ConvertFileProbe[] | null> {
    return null
  }
}

export const converterService: ConverterService = isTauriRuntime()
  ? tauriConverter
  : new WebConverter()
