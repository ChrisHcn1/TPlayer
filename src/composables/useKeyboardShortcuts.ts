/**
 * useKeyboardShortcuts —— 应用内（WebView）快捷键监听。
 *
 * 键位表、默认值、持久化与系统级绑定统一在 `composables/shortcuts.ts`；
 * 本文件只负责把按键事件归一化并分发动作，避免同一份配置散落在设置页与关于页。
 */
import { onBeforeUnmount, onMounted } from 'vue'

import { DEFAULT_SHORTCUTS, type ShortcutAction } from './shortcuts'

export interface UseKeyboardShortcutsOptions {
  /** 自定义映射或 getter（getter 便于设置页改键后立即生效），默认使用 DEFAULT_SHORTCUTS */
  shortcuts?: Record<string, ShortcutAction> | (() => Record<string, ShortcutAction>)
  /** 命中动作时的回调；由调用方注入（通常是 player store 的方法） */
  handler: (action: ShortcutAction, event: KeyboardEvent) => void
}

export function useKeyboardShortcuts(options: UseKeyboardShortcutsOptions) {
  const resolveShortcuts = (): Record<string, ShortcutAction> => {
    const source = options.shortcuts
    if (!source) return DEFAULT_SHORTCUTS
    return typeof source === 'function' ? source() : source
  }

  /** 归一化事件为映射表键：修饰键顺序固定，字符键小写，空格归一为 space */
  function toShortcutKey(event: KeyboardEvent): string {
    const parts: string[] = []
    if (event.ctrlKey) parts.push('ctrl')
    if (event.altKey) parts.push('alt')
    if (event.shiftKey) parts.push('shift')
    parts.push(event.key === ' ' ? 'space' : event.key.toLowerCase())
    return parts.join('+')
  }

  function onKeydown(event: KeyboardEvent) {
    // 输入法组合期间（中文输入）不触发快捷键，避免误吞按键
    if (event.isComposing) return

    // 输入类元素中不劫持按键，避免影响文本输入（搜索框 / 表单 / contenteditable）
    const target = event.target as HTMLElement | null
    if (
      target &&
      (target.tagName === 'INPUT' ||
        target.tagName === 'TEXTAREA' ||
        target.tagName === 'SELECT' ||
        target.isContentEditable)
    ) {
      return
    }

    const action = resolveShortcuts()[toShortcutKey(event)]
    if (!action) return

    event.preventDefault()
    options.handler(action, event)
  }

  onMounted(() => {
    window.addEventListener('keydown', onKeydown)
  })

  onBeforeUnmount(() => {
    window.removeEventListener('keydown', onKeydown)
  })

  return { onKeydown }
}
