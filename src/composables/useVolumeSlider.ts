/**
 * 音量滑杆本地预览 + 「最新值优先」即时提交。
 *
 * 先前的实现把提交节流到 90ms，且每次提交都等待后端快照回拉；在播放器锁
 * 被长任务（装载 / 网络缓存 / SACD 提取）占用时，串行排队会让音量明显滞后，
 * 表现为「拖完标尺几秒后声音才变」。
 *
 * 现在的策略：
 *  - 本地预览即时更新（拖动过程零延迟）；
 *  - 每个 input 事件都尝试提交，但最多只保留一个在途请求（latest-wins）：
 *    在途期间只记录最新值，请求返回后立即补发最新值，既不排队堆积也不丢最终值；
 *  - 不丢弃中间值语义：最终值一定送达，声音响应延迟上限 ≈ 一次 IPC 往返。
 */
import { onBeforeUnmount, ref, watch } from 'vue'
import type { Ref } from 'vue'

export interface VolumeSliderOptions {
  /** 当前实际音量（0..1），来自播放快照 */
  volume: Ref<number>
  /** 提交函数（通常 playerStore.setVolume） */
  commit: (value: number) => void | Promise<void>
  /** 拖动到大于 0 且处于静音时调用（组件负责解除静音） */
  onUnmute?: () => void
}

export function useVolumeSlider(options: VolumeSliderOptions) {
  const { volume, commit, onUnmute } = options
  const preview = ref(volume.value)
  /** 待发送的最新音量；null 表示无待发送值 */
  let pending: number | null = null
  /** 是否有一次提交在途 */
  let sending = false
  /** 上次实际发送时刻（配合 16ms 合并窗口，避免拖动时每秒上百次 IPC） */
  let lastSentAt = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  let dragging = false

  // 外部（静音恢复、系统音量键、快捷键）改变音量时同步本地预览；
  // 拖动中跳过，避免 store 回写把手指拖到的值覆盖掉。
  watch(volume, (value) => {
    if (!dragging) preview.value = value
  })

  /** 串行泵：一次只发一个请求，永远补发最新值，不堆积历史值 */
  function pump(): void {
    if (timer !== undefined) {
      clearTimeout(timer)
      timer = undefined
    }
    if (sending || pending === null) return
    sending = true
    const value = pending
    pending = null
    lastSentAt = Date.now()
    Promise.resolve(commit(value))
      .catch(() => {
        /* 失败不阻塞后续拖动，下一次输入会再次提交 */
      })
      .finally(() => {
        sending = false
        pump()
      })
  }

  /** 提交最新值：16ms 内多次输入合并为一次，之后立即发出（延迟上限 ~16ms + 一次 IPC） */
  function schedule(value: number): void {
    pending = value
    const elapsed = Date.now() - lastSentAt
    if (elapsed >= 16) {
      pump()
    } else if (timer === undefined) {
      timer = setTimeout(pump, 16 - elapsed)
    }
  }

  function onInput(event: Event): void {
    const value = Number((event.target as HTMLInputElement).value) / 100
    dragging = true
    preview.value = value
    if (value > 0) onUnmute?.()
    // 即时提交：延迟上限 = 16ms 合并窗口 + 一次 IPC 往返
    schedule(value)
  }

  function onChange(): void {
    dragging = false
    // 松手立即补交最终值，保证最终音量一定送达
    pending = preview.value
    pump()
  }

  onBeforeUnmount(() => {
    if (timer !== undefined) {
      clearTimeout(timer)
      timer = undefined
    }
    // 卸载前补交最后一次：避免拖动中切页导致最终音量丢失。
    if (pending !== null) {
      const value = pending
      pending = null
      void commit(value)
    }
  })

  return { preview, onInput, onChange }
}
