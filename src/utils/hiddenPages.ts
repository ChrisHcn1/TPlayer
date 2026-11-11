/**
 * 隐藏工具页的访问控制。
 *
 * 「工具」页（音频转换 + 解码组件，设置页 tools 页签 / 独立 /converter 路由）
 * 默认不出现在任何导航里，也不允许直接改地址栏进入。只有顶部输入框 / Ctrl+K
 * 命令面板执行 `/tools` 时才解锁，解锁状态在**当前标签页会话**内有效：
 * 刷新页面仍可停留在工具页，关闭应用或换标签页后重新回到隐藏状态。
 *
 * 本模块刻意不 import router / i18n / store，供路由守卫与命令模块双向引用，
 * 避免循环依赖。
 */

const STORAGE_KEY = 'tplayer.hidden.tools.unlocked'

/** 需要解锁才能访问的路径（含设置页内嵌页签与独立转换页） */
export const HIDDEN_TOOLS_PATHS: readonly string[] = ['/converter', '/settings/tools']

/** sessionStorage 不可用（受限 WebView 等）时，用内存标志保证同一页面会话内仍可用 */
let unlockedInMemory = false

export function unlockHiddenTools(): void {
  unlockedInMemory = true
  try {
    if (typeof sessionStorage !== 'undefined') {
      sessionStorage.setItem(STORAGE_KEY, '1')
    }
  } catch {
    // 存储被禁用：忽略，内存标志已置位
  }
}

export function isHiddenToolsUnlocked(): boolean {
  if (unlockedInMemory) return true
  try {
    return (
      typeof sessionStorage !== 'undefined' && sessionStorage.getItem(STORAGE_KEY) === '1'
    )
  } catch {
    return false
  }
}

/** 仅测试使用：清除解锁状态 */
export function resetHiddenToolsUnlockForTest(): void {
  unlockedInMemory = false
  try {
    if (typeof sessionStorage !== 'undefined') sessionStorage.removeItem(STORAGE_KEY)
  } catch {
    // 存储被禁用：忽略
  }
}
