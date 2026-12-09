/**
 * 窗口控制服务（最小化 / 最大化切换 / 关闭）
 *
 * 为什么单独成服务：组件不得直接 import @tauri-apps/api（见 services/index.ts 约定），
 * 且必须能在浏览器（npm run dev）中安全降级——非 Tauri 环境为 no-op，不抛错。
 *
 * 运行前提（属 src-tauri 侧配置）：
 *  1) capabilities/default.json 增加 core:window:allow-minimize / allow-toggle-maximize /
 *     allow-close / allow-start-dragging / allow-is-maximized / allow-is-fullscreen
 *     （core:default 不包含这几个写权限与形态读取权限）；
 *  2) tauri.conf.json 的 windows[0].decorations 为 false，自绘标题栏取代系统标题栏（§4.3）。
 * 在配置补齐前调用会被 Tauri 拒绝；本服务捕获后只记录警告，不向 UI 抛出
 * （避免产生未捕获的 Promise 拒绝）。
 */
import { isTauriRuntime } from './ipc'

type WindowAction = 'minimize' | 'toggleMaximize' | 'close' | 'startDragging'

async function invokeWindowAction(action: WindowAction): Promise<void> {
  if (!isTauriRuntime()) return

  try {
    const { getCurrentWindow } = await import('@tauri-apps/api/window')
    const current = getCurrentWindow()
    if (action === 'minimize') {
      await current.minimize()
    } else if (action === 'toggleMaximize') {
      await current.toggleMaximize()
    } else if (action === 'startDragging') {
      await current.startDragging()
    } else {
      await current.close()
    }
  } catch (error) {
    console.warn(`[window] ${action} 调用失败（请核对 src-tauri 窗口权限与 decorations 配置）`, error)
  }
}

export const windowService = {
  minimize: (): Promise<void> => invokeWindowAction('minimize'),
  toggleMaximize: (): Promise<void> => invokeWindowAction('toggleMaximize'),
  close: (): Promise<void> => invokeWindowAction('close'),
  /** 无边框窗口拖拽移动（WebView2 不识别 CSS app-region，必须用 Tauri API） */
  startDragging: (): Promise<void> => invokeWindowAction('startDragging'),
}

/**
 * 窗口形态：圆角只在「窗口化」时生效（最大化 / 全屏贴边，圆角会被屏幕裁掉一半、观感差）。
 * 非 Tauri 环境（浏览器预览）无法得知宿主窗口状态，一律按窗口化处理。
 */
export type WindowShape = 'normal' | 'maximized' | 'fullscreen'

async function queryShape(): Promise<WindowShape> {
  if (!isTauriRuntime()) return 'normal'
  try {
    const { getCurrentWindow } = await import('@tauri-apps/api/window')
    const current = getCurrentWindow()
    // 全屏优先：某些平台全屏时 isMaximized 同样为真
    if (await current.isFullscreen()) return 'fullscreen'
    return (await current.isMaximized()) ? 'maximized' : 'normal'
  } catch (error) {
    console.warn('[window] 读取窗口形态失败（按窗口化处理）', error)
    return 'normal'
  }
}

/** 读取当前窗口形态 */
export function readWindowShape(): Promise<WindowShape> {
  return queryShape()
}

/**
 * 订阅形态变化：最大化 / 全屏切换都会让窗口尺寸改变，故挂在 resize 上重查状态。
 * 返回取消订阅函数；非 Tauri 环境为空操作。
 */
export function watchWindowShape(onChange: (shape: WindowShape) => void): () => void {
  if (!isTauriRuntime()) return () => {}

  let disposed = false
  let unlisten: (() => void) | null = null
  let timer: ReturnType<typeof setTimeout> | null = null

  // 拖拽改变窗口尺寸会连发 resize，形态（窗口化/最大化）其实只在松手时才可能变化：
  // 合并成一次查询，避免每次 resize 都打两个 IPC 读权限调用。
  const scheduleQuery = (): void => {
    if (timer !== null) clearTimeout(timer)
    timer = setTimeout(() => {
      timer = null
      void queryShape().then((shape) => {
        if (!disposed) onChange(shape)
      })
    }, 120)
  }

  void (async () => {
    try {
      const { getCurrentWindow } = await import('@tauri-apps/api/window')
      const stop = await getCurrentWindow().onResized(scheduleQuery)
      // 订阅建立前组件已卸载：立即释放，避免泄漏
      if (disposed) stop()
      else unlisten = stop
    } catch (error) {
      console.warn('[window] 监听窗口尺寸失败（圆角状态可能不随最大化更新）', error)
    }
  })()

  return () => {
    disposed = true
    if (timer !== null) clearTimeout(timer)
    unlisten?.()
  }
}
