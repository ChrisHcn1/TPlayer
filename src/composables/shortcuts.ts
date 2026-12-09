/**
 * 快捷键统一注册表（应用内 + 系统级）
 *
 * 唯一事实源：动作标识、默认键位、展示文案、作用域、持久化读写都集中在这里。
 *  - useKeyboardShortcuts：按本表构建「键位 → 动作」映射，处理 WebView 内按键；
 *  - useGlobalShortcuts：按本表 system 作用域条目注册系统级全局快捷键；
 *  - 设置页「播放」与「关于」：都从本表渲染，不再各自硬编码键位。
 *
 * 存储：localStorage 单键 `SHORTCUTS_STORAGE_KEY`，结构为 action → 键位字符串；
 * 旧版本写入的应用内动作直接兼容，新增的系统级动作只是多几个可覆盖项。
 */
import { SHORTCUTS_STORAGE_KEY } from '../constants'

/** 快捷键动作标识（应用内 + 系统级） */
export type ShortcutAction =
  /* ---- 应用内：播放控制 ---- */
  | 'toggle-play'
  | 'previous-track'
  | 'next-track'
  | 'seek-backward'
  | 'seek-forward'
  | 'volume-up'
  | 'volume-down'
  | 'toggle-mute'
  | 'toggle-favorite'
  | 'cycle-play-mode'
  /* ---- 应用内：搜索 / 歌词 / 面板 ---- */
  | 'focus-search'
  | 'toggle-fullscreen-lyrics'
  | 'toggle-lyrics-panel'
  | 'toggle-queue-panel'
  | 'toggle-sidebar'
  /* ---- 系统级：播放器未聚焦时仍生效 ---- */
  | 'global-toggle-play'
  | 'global-next-track'
  | 'global-previous-track'

/** 作用域：app = WebView 内；system = 操作系统级全局快捷键 */
export type ShortcutScope = 'app' | 'system'

export interface ShortcutDefinition {
  action: ShortcutAction
  /** 展示文案的 i18n 键 */
  labelKey: string
  /** 默认键位（小写；修饰键顺序 ctrl → alt → shift） */
  defaultKey: string
  /** 同一动作的额外别名（如搜索同时支持 Ctrl+K 与 /） */
  aliases?: string[]
  scope: ShortcutScope
}

/** 全量快捷键定义（应用内 + 系统级），顺序即设置页展示顺序 */
export const SHORTCUT_DEFINITIONS: ReadonlyArray<ShortcutDefinition> = [
  { action: 'toggle-play', labelKey: 'shortcuts.action.toggle-play', defaultKey: 'space', scope: 'app' },
  { action: 'previous-track', labelKey: 'shortcuts.action.previous-track', defaultKey: 'ctrl+arrowleft', scope: 'app' },
  { action: 'next-track', labelKey: 'shortcuts.action.next-track', defaultKey: 'ctrl+arrowright', scope: 'app' },
  { action: 'seek-backward', labelKey: 'shortcuts.action.seek-backward', defaultKey: 'arrowleft', scope: 'app' },
  { action: 'seek-forward', labelKey: 'shortcuts.action.seek-forward', defaultKey: 'arrowright', scope: 'app' },
  { action: 'volume-up', labelKey: 'shortcuts.action.volume-up', defaultKey: 'arrowup', scope: 'app' },
  { action: 'volume-down', labelKey: 'shortcuts.action.volume-down', defaultKey: 'arrowdown', scope: 'app' },
  { action: 'toggle-mute', labelKey: 'shortcuts.action.toggle-mute', defaultKey: 'm', scope: 'app' },
  { action: 'toggle-favorite', labelKey: 'shortcuts.action.toggle-favorite', defaultKey: 'f', scope: 'app' },
  { action: 'cycle-play-mode', labelKey: 'shortcuts.action.cycle-play-mode', defaultKey: 'r', scope: 'app' },
  { action: 'focus-search', labelKey: 'shortcuts.action.focus-search', defaultKey: 'ctrl+k', aliases: ['/'], scope: 'app' },
  { action: 'toggle-fullscreen-lyrics', labelKey: 'shortcuts.action.toggle-fullscreen-lyrics', defaultKey: 'ctrl+l', scope: 'app' },
  { action: 'toggle-lyrics-panel', labelKey: 'shortcuts.action.toggle-lyrics-panel', defaultKey: 'ctrl+u', scope: 'app' },
  { action: 'toggle-queue-panel', labelKey: 'shortcuts.action.toggle-queue-panel', defaultKey: 'ctrl+shift+u', scope: 'app' },
  { action: 'toggle-sidebar', labelKey: 'shortcuts.action.toggle-sidebar', defaultKey: 'ctrl+b', scope: 'app' },
  { action: 'global-toggle-play', labelKey: 'shortcuts.action.global-toggle-play', defaultKey: 'alt+shift+p', scope: 'system' },
  { action: 'global-next-track', labelKey: 'shortcuts.action.global-next-track', defaultKey: 'alt+shift+arrowright', scope: 'system' },
  { action: 'global-previous-track', labelKey: 'shortcuts.action.global-previous-track', defaultKey: 'alt+shift+arrowleft', scope: 'system' },
]

/** 设置页可自定义的全部动作（应用内 + 系统级） */
export const CUSTOMIZABLE_SHORTCUTS: ReadonlyArray<{ action: ShortcutAction; labelKey: string }> =
  SHORTCUT_DEFINITIONS.map(({ action, labelKey }) => ({ action, labelKey }))

const APP_DEFINITIONS = SHORTCUT_DEFINITIONS.filter((item) => item.scope === 'app')

/** 默认「键位 → 动作」映射（应用内，含别名） */
export const DEFAULT_SHORTCUTS: Record<string, ShortcutAction> = (() => {
  const map: Record<string, ShortcutAction> = {}
  for (const def of APP_DEFINITIONS) {
    map[def.defaultKey] = def.action
    for (const alias of def.aliases ?? []) map[alias] = def.action
  }
  return map
})()

/** 读取用户覆盖（action → 键位）；存储损坏或越界值一律忽略 */
export function loadCustomShortcuts(): Partial<Record<ShortcutAction, string>> {
  try {
    const raw = localStorage.getItem(SHORTCUTS_STORAGE_KEY)
    if (!raw) return {}
    const parsed = JSON.parse(raw) as Record<string, unknown>
    const allowed = new Set<string>(SHORTCUT_DEFINITIONS.map((def) => def.action))
    const result: Partial<Record<ShortcutAction, string>> = {}
    for (const [action, value] of Object.entries(parsed)) {
      if (!allowed.has(action)) continue
      if (typeof value === 'string' && value.trim()) {
        result[action as ShortcutAction] = value.trim()
      }
    }
    return result
  } catch {
    return {}
  }
}

/** 保存自定义快捷键；传入空映射即恢复默认 */
export function saveCustomShortcuts(map: Partial<Record<ShortcutAction, string>>): void {
  try {
    localStorage.setItem(SHORTCUTS_STORAGE_KEY, JSON.stringify(map))
  } catch {
    /* 存储不可用：快捷键仅本次会话有效 */
  }
}

/** 把「action → 键位」反转为键盘事件需要的「键位 → action」映射（仅应用内） */
export function buildShortcutMap(
  custom: Partial<Record<ShortcutAction, string>> = loadCustomShortcuts(),
): Record<string, ShortcutAction> {
  const map: Record<string, ShortcutAction> = { ...DEFAULT_SHORTCUTS }
  for (const [action, key] of Object.entries(custom) as [ShortcutAction, string][]) {
    const def = SHORTCUT_DEFINITIONS.find((item) => item.action === action)
    if (!def || def.scope !== 'app') continue
    // 覆盖时删掉该动作的旧键位与别名，避免一键两用
    for (const [existingKey, existingAction] of Object.entries(map)) {
      if (existingAction === action) delete map[existingKey]
    }
    if (key.trim()) map[key.trim().toLowerCase()] = action
  }
  return map
}

/** 某个动作当前生效的键位（用户覆盖 > 默认；无则 null） */
export function shortcutKeyFor(
  action: ShortcutAction,
  custom: Partial<Record<ShortcutAction, string>> = loadCustomShortcuts(),
): string | null {
  const override = custom[action]
  if (override && override.trim()) return override.trim()
  return SHORTCUT_DEFINITIONS.find((item) => item.action === action)?.defaultKey ?? null
}

/** 把内部键位转成展示文本（Ctrl + B / Space / Alt + Shift + →） */
export function formatShortcutKey(key: string): string {
  const labels: Record<string, string> = {
    ctrl: 'Ctrl',
    alt: 'Alt',
    shift: 'Shift',
    meta: 'Meta',
    space: 'Space',
    arrowright: '→',
    arrowleft: '←',
    arrowup: '↑',
    arrowdown: '↓',
  }
  return key
    .split('+')
    .map((part) => labels[part] ?? part.toUpperCase())
    .join(' + ')
}

/** 转成 Tauri global-shortcut 插件要求的规范写法（Ctrl/Alt/Shift + ArrowRight / P） */
function toPluginCombo(key: string): string {
  const names: Record<string, string> = {
    ctrl: 'Ctrl',
    alt: 'Alt',
    shift: 'Shift',
    meta: 'Meta',
    space: 'Space',
    arrowright: 'ArrowRight',
    arrowleft: 'ArrowLeft',
    arrowup: 'ArrowUp',
    arrowdown: 'ArrowDown',
  }
  return key
    .split('+')
    .map((part) => names[part] ?? (part.length === 1 ? part.toUpperCase() : part.charAt(0).toUpperCase() + part.slice(1)))
    .join('+')
}

/** 系统级全局快捷键绑定（供 useGlobalShortcuts 使用） */
export function systemShortcutBindings(
  custom: Partial<Record<ShortcutAction, string>> = loadCustomShortcuts(),
): Array<{ combo: string; action: 'toggle' | 'next' | 'previous' }> {
  const mapping: Array<[ShortcutAction, 'toggle' | 'next' | 'previous']> = [
    ['global-toggle-play', 'toggle'],
    ['global-next-track', 'next'],
    ['global-previous-track', 'previous'],
  ]
  return mapping
    .map(([shortcut, action]) => {
      const key = shortcutKeyFor(shortcut, custom)
      return { combo: key ? toPluginCombo(key) : null, action }
    })
    .filter((item): item is { combo: string; action: 'toggle' | 'next' | 'previous' } => Boolean(item.combo))
}
