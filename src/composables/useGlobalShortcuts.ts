/**
 * 系统级全局快捷键：播放器未聚焦（最小化到托盘、在别的窗口工作）时仍可控制播放。
 *
 * 与「应用内快捷键」(useKeyboardShortcuts) 互补：后者只在 WebView 聚焦时生效。
 * 键位不再硬编码——统一来自 `composables/shortcuts.ts` 的 system 作用域条目，
 * 用户在设置页修改后通过 `tplayer:shortcuts-changed` 事件触发重新注册。
 *
 * 占用时 Tauri 会注册失败，这里逐个 catch 降级：某个组合被其它软件占用不影响其余。
 * 仅桌面 Tauri 生效；Android/Web 无系统快捷键概念，直接跳过。
 * 返回 dispose 供调用方在卸载 / 重新注册时注销。
 */
import { register, unregister } from '@tauri-apps/plugin-global-shortcut'

import { isTauriRuntime } from '../services/ipc'
import { PLATFORM_CAPS } from '../utils/platform'
import { systemShortcutBindings } from './shortcuts'

interface Actions {
  toggle: () => void
  next: () => void
  previous: () => void
}

/** 设置页保存快捷键后广播，供外壳重新注册系统级快捷键 */
export const SHORTCUTS_CHANGED_EVENT = 'tplayer:shortcuts-changed'

/** 注册一组系统级快捷键，返回注销函数 */
export function useGlobalShortcuts(actions: Actions): () => void {
  const registered: string[] = []
  // L-05：Wayland 会话无全局按键抓取，注册必然失败——直接跳过，
  // 由设置页的 systemShortcuts 说明告知用户（applySessionCapabilities 校正）。
  if (!isTauriRuntime() || !PLATFORM_CAPS.desktopLayout || !PLATFORM_CAPS.systemShortcuts) {
    return () => {}
  }

  for (const binding of systemShortcutBindings()) {
    const fire = actions[binding.action]
    void register(binding.combo, (event) => {
      if (event.state === 'Pressed') fire()
    })
      .then(() => registered.push(binding.combo))
      .catch(() => {
        /* 组合被占用 / 非法：静默跳过，不影响其它快捷键 */
      })
  }

  return () => {
    for (const combo of registered) void unregister(combo).catch(() => {})
    registered.length = 0
  }
}
