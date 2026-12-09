/** 统一可见性状态：Web 生命周期 + Android 原生生命周期 + 后端节流下发 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const ipc = vi.hoisted(() => ({
  callCommand: vi.fn(async () => undefined),
  isTauriRuntime: vi.fn(() => true),
}))
vi.mock('../services/ipc', () => ipc)

/** 桌面端后端窗口事件（main://visibility / main://resumed） */
const tauriEvent = vi.hoisted(() => {
  const handlers = new Map<string, (payload: unknown) => void>()
  return {
    handlers,
    listen: vi.fn(async (event: string, handler: (payload: unknown) => void) => {
      handlers.set(event, handler)
      return () => handlers.delete(event)
    }),
  }
})
vi.mock('@tauri-apps/api/event', () => tauriEvent)

function setVisibilityState(state: 'visible' | 'hidden'): void {
  Object.defineProperty(document, 'visibilityState', { configurable: true, value: state })
}

describe('useAppVisibility', () => {
  beforeEach(() => {
    vi.resetModules()
    ipc.callCommand.mockClear()
    ipc.isTauriRuntime.mockReturnValue(true)
    tauriEvent.handlers.clear()
    tauriEvent.listen.mockClear()
    setVisibilityState('visible')
    Object.defineProperty(document, 'hasFocus', { configurable: true, value: () => true })
    delete document.documentElement.dataset.appVisible
  })

  afterEach(() => {
    vi.useRealTimers()
    setVisibilityState('visible')
    delete document.documentElement.dataset.appVisible
  })

  it('initializes from document state and notifies backend once', async () => {
    setVisibilityState('hidden')
    const { initAppVisibility, useAppVisibility } = await import('./useAppVisibility')
    initAppVisibility()
    initAppVisibility() // 幂等

    expect(useAppVisibility().isHidden()).toBe(true)
    expect(document.documentElement.dataset.appVisible).toBe('false')
    expect(ipc.callCommand).toHaveBeenCalledTimes(1)
    expect(ipc.callCommand).toHaveBeenCalledWith('player_set_app_backgrounded', {
      backgrounded: true,
      unfocused: false,
    })
  })

  it('reacts to native lifecycle events even when WebView stays visible', async () => {
    const { initAppVisibility, useAppVisibility } = await import('./useAppVisibility')
    initAppVisibility()
    const visibility = useAppVisibility()
    const listener = vi.fn()
    const off = visibility.onHiddenChange(listener)

    window.dispatchEvent(
      new CustomEvent('tplayer-app-visibility', { detail: { hidden: true } }),
    )
    expect(visibility.isHidden()).toBe(true)
    expect(visibility.visible.value).toBe(false)
    expect(document.documentElement.dataset.appVisible).toBe('false')
    expect(listener).toHaveBeenCalledTimes(1)

    // 同一状态重复下发不应重复通知后端 / 订阅者
    window.dispatchEvent(
      new CustomEvent('tplayer-app-visibility', { detail: { hidden: true } }),
    )
    expect(ipc.callCommand).toHaveBeenCalledTimes(2) // 初始 visible + 一次 hidden
    expect(listener).toHaveBeenCalledTimes(1)

    window.dispatchEvent(
      new CustomEvent('tplayer-app-visibility', { detail: { hidden: false } }),
    )
    expect(visibility.isHidden()).toBe(false)
    expect(listener).toHaveBeenCalledTimes(2) // hidden → visible
    off()
    window.dispatchEvent(
      new CustomEvent('tplayer-app-visibility', { detail: { hidden: true } }),
    )
    expect(listener).toHaveBeenCalledTimes(2) // 取消订阅后不再通知
  })

  it('throttles on blur without suspending visible rendering', async () => {
    const { initAppVisibility, useAppVisibility } = await import('./useAppVisibility')
    initAppVisibility()
    const visibility = useAppVisibility()
    const listener = vi.fn()
    visibility.onHiddenChange(listener)

    window.dispatchEvent(new Event('blur'))
    expect(visibility.focused.value).toBe(false)
    expect(visibility.isHidden()).toBe(false)
    expect(visibility.visible.value).toBe(true)
    expect(listener).not.toHaveBeenCalled()
    expect(ipc.callCommand).toHaveBeenLastCalledWith('player_set_app_backgrounded', {
      backgrounded: false,
      unfocused: true,
    })

    window.dispatchEvent(new Event('focus'))
    expect(visibility.focused.value).toBe(true)
    expect(ipc.callCommand).toHaveBeenLastCalledWith('player_set_app_backgrounded', {
      backgrounded: false,
      unfocused: false,
    })
  })

  it('renderActive 在失焦/后台 5s 后才关闭，恢复焦点立即打开', async () => {
    vi.useFakeTimers()
    const { initAppVisibility, useAppVisibility } = await import('./useAppVisibility')
    initAppVisibility()
    const visibility = useAppVisibility()
    const renderListener = vi.fn()
    const hiddenListener = vi.fn()
    visibility.onRenderActiveChange(renderListener)
    visibility.onHiddenChange(hiddenListener)

    expect(visibility.renderActive.value).toBe(true)

    // 失焦（被其它窗口覆盖）：5s 内保持绘制，不打扰只关心前后台的订阅者
    window.dispatchEvent(new Event('blur'))
    expect(visibility.renderActive.value).toBe(true)
    expect(renderListener).not.toHaveBeenCalled()
    expect(hiddenListener).not.toHaveBeenCalled()

    vi.advanceTimersByTime(5000)
    expect(visibility.renderActive.value).toBe(false)
    expect(renderListener).toHaveBeenLastCalledWith(false)

    // 回到前台：立即恢复，不需要等待
    window.dispatchEvent(new Event('focus'))
    expect(visibility.renderActive.value).toBe(true)
    expect(renderListener).toHaveBeenLastCalledWith(true)

    // 真正后台（Android 原生事件 / 最小化）：同样延迟停止绘制
    window.dispatchEvent(
      new CustomEvent('tplayer-app-visibility', { detail: { hidden: true } }),
    )
    expect(visibility.renderActive.value).toBe(true)
    vi.advanceTimersByTime(5000)
    expect(visibility.renderActive.value).toBe(false)
    expect(renderListener).toHaveBeenLastCalledWith(false)
    expect(hiddenListener).toHaveBeenCalledTimes(1)
  })

  it('初次未聚焦时不误判为后台（避免浏览器预览白屏）', async () => {
    Object.defineProperty(document, 'hasFocus', { configurable: true, value: () => false })
    const { initAppVisibility, useAppVisibility } = await import('./useAppVisibility')
    initAppVisibility()
    expect(useAppVisibility().focused.value).toBe(false)
    expect(useAppVisibility().renderActive.value).toBe(true)
  })

  it('falls back to document visibility when native event has no detail', async () => {
    setVisibilityState('hidden')
    const { initAppVisibility, useAppVisibility } = await import('./useAppVisibility')
    initAppVisibility()
    window.dispatchEvent(new CustomEvent('tplayer-app-visibility'))
    expect(useAppVisibility().isHidden()).toBe(true)
  })

  it('桌面端以后端窗口事件为准：最小化 5s 后停绘，还原后立即恢复', async () => {
    vi.useFakeTimers()
    const { initAppVisibility, useAppVisibility } = await import('./useAppVisibility')
    initAppVisibility()
    const visibility = useAppVisibility()

    // 后端下发「已最小化」（WebView 可能并未派发 DOM 事件）
    tauriEvent.handlers.get('main://visibility')?.({
      payload: { hidden: true, focused: false },
    })
    expect(visibility.isHidden()).toBe(true)
    // 5s 宽限期：短暂最小化/切窗不改变界面
    expect(visibility.renderActive.value).toBe(true)
    vi.advanceTimersByTime(5000)
    expect(visibility.renderActive.value).toBe(false)
    expect(ipc.callCommand).toHaveBeenLastCalledWith('player_set_app_backgrounded', {
      backgrounded: true,
      unfocused: false,
    })

    // DOM 仍报 visible：不得覆盖后端的「已隐藏」判定
    setVisibilityState('visible')
    window.dispatchEvent(new Event('focus'))
    expect(visibility.isHidden()).toBe(true)
    expect(visibility.renderActive.value).toBe(false)

    // 后端下发「已还原」→ 立即恢复绘制（不等 5s）
    tauriEvent.handlers.get('main://visibility')?.({
      payload: { hidden: false, focused: true },
    })
    expect(visibility.isHidden()).toBe(false)
    expect(visibility.renderActive.value).toBe(true)
    expect(ipc.callCommand).toHaveBeenLastCalledWith('player_set_app_backgrounded', {
      backgrounded: false,
      unfocused: false,
    })
  })

  it('main://resumed 触发后重新读取 DOM 可见性', async () => {
    setVisibilityState('hidden')
    const { initAppVisibility, useAppVisibility } = await import('./useAppVisibility')
    initAppVisibility()
    const visibility = useAppVisibility()
    expect(visibility.isHidden()).toBe(true)

    setVisibilityState('visible')
    tauriEvent.handlers.get('main://resumed')?.({ payload: {} })
    expect(visibility.isHidden()).toBe(false)
    expect(visibility.renderActive.value).toBe(true)
  })

  it('浏览器预览（无 Tauri 运行时）不注册后端窗口事件监听', async () => {
    ipc.isTauriRuntime.mockReturnValue(false)
    const { initAppVisibility } = await import('./useAppVisibility')
    initAppVisibility()
    expect(tauriEvent.listen).not.toHaveBeenCalled()
  })
})
