/**
 * Android 系统栏避让：把原生侧读到的 systemBars insets 写入 :root CSS 变量。
 *
 * WebView 在 edge-to-edge 下会绘制到状态栏 / 手势条之下，CSS 的
 * env(safe-area-inset-*) 在 Android 上多为 0。因此由 src-tauri/android/insets
 * 读取真实像素值，再由这里注入 --app-inset-*；调用失败时保留 theme.css 的兜底值。
 */
import { callCommand } from './ipc'
import { isMobile } from '../utils/platform'

interface WindowInsets {
  top: number
  bottom: number
  left: number
  right: number
}

function cssPx(value: number): string {
  return `${Math.max(0, Math.round(value))}px`
}

export async function applyWindowInsets(): Promise<void> {
  if (!isMobile()) return
  try {
    const insets = await callCommand<WindowInsets>('android_window_insets')
    const root = document.documentElement
    root.style.setProperty('--app-inset-top', cssPx(insets.top))
    root.style.setProperty('--app-inset-bottom', cssPx(insets.bottom))
    root.style.setProperty('--app-inset-left', cssPx(insets.left))
    root.style.setProperty('--app-inset-right', cssPx(insets.right))
  } catch {
    // 插件不可用（旧包 / 浏览器预览）时保留 CSS 兜底，避免布局塌陷
  }
}
