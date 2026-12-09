/**
 * 模块化工作台独立窗口服务
 *
 * 约束（与 services/index.ts 一致）：组件不得直接 import @tauri-apps/api 的 invoke，
 * 窗口创建 / 关闭一律经 callCommand 走后端命令；非 Tauri 环境安全降级，
 * 由调用方（设置页）退化为内嵌预览。
 */
import { computed, ref } from 'vue'
import { listen } from '@tauri-apps/api/event'

import { callCommand, isTauriRuntime } from './ipc'
import { isAndroid } from '../utils/platform'
import { t } from '../i18n'

/** 只有桌面 Tauri 才有独立窗口能力；浏览器 / Android 走内嵌预览兜底 */
export function canOpenWorkspaceWindow(): boolean {
  return isTauriRuntime() && !isAndroid()
}

/**
 * 工作台显隐状态：语义与悬浮歌词一致——独立窗口是常驻桌面能力，不是一次性面板。
 * 主窗口持有“期望可见”，独立窗口关闭时由后端广播同步，下次启动据此恢复。
 */
const VISIBILITY_KEY = 'tplayer.workspace.windowVisible'
const windowOpen = ref(false)

function persistVisibility(): void {
  try {
    localStorage.setItem(VISIBILITY_KEY, windowOpen.value ? '1' : '0')
  } catch {
    /* 存储不可用：仅影响下次启动恢复，不影响本次操作 */
  }
}

/** 从持久化配置恢复显隐状态（在 App.vue 数据就绪后调用） */
export function restoreWorkspaceVisibility(): void {
  try {
    windowOpen.value = localStorage.getItem(VISIBILITY_KEY) === '1'
  } catch {
    windowOpen.value = false
  }
}

if (isTauriRuntime() && typeof window !== 'undefined') {
  void listen<{ visible: boolean }>('workspace-visibility', (event) => {
    windowOpen.value = event.payload.visible === true
    persistVisibility()
  }).catch(() => {})
}

/** 打开（或聚焦）工作台独立窗口 */
export async function openWorkspaceWindow(): Promise<void> {
  if (!canOpenWorkspaceWindow()) {
    throw new Error(t('lab.workspace.openFailed'))
  }
  await callCommand('workspace_window_open')
  windowOpen.value = true
  persistVisibility()
}

/** 隐藏工作台：关闭独立窗口与桌面卡片，但保留布局，下次显示时原样恢复 */
export async function closeWorkspaceWindow(): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_window_close')
  windowOpen.value = false
  persistVisibility()
}

/**
 * 一键恢复原界面：关闭工作台独立窗口并唤起主窗口。
 * 与 hide 的区别：调用方会先把桌面卡片收回画布，避免下次打开又弹出孤立窗口。
 */
export async function restoreClassicUI(): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_window_restore_main')
  windowOpen.value = false
  persistVisibility()
}

/** 启用模块化工作台：隐藏原始主界面，只保留桌面组件窗口 */
export async function activateModularWorkspace(): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_main_window_hide')
  windowOpen.value = true
  persistVisibility()
}

/** 停用模块化工作台：隐藏所有组件，恢复原始主界面 */
export async function deactivateModularWorkspace(): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await restoreClassicUI()
}

/** 隐藏工作台管理器窗口（用户不再需要单独的编辑界面） */
export async function closeWorkspaceManager(): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_window_close')
}

/** 与悬浮歌词同形的对外契约，供设置页开关 / 启动恢复使用 */
export function useWorkspaceWindow() {
  return {
    isOpen: computed(() => windowOpen.value),
    restoreVisibility: restoreWorkspaceVisibility,
    open: activateModularWorkspace,
    close: deactivateModularWorkspace,
    toggleVisible: async (): Promise<void> => {
      // 浏览器 / Android 没有独立窗口，设置页自己退化为内嵌预览，这里保持 no-op
      if (!canOpenWorkspaceWindow()) return
      if (windowOpen.value) await deactivateModularWorkspace()
      else await activateModularWorkspace()
    },
  }
}

/**
 * Tauri v2 的命令参数按 **Rust 形参名** 取值。
 *
 * 工作台的悬浮窗命令都带一个结构体形参 `payload`，因此前端必须写成
 * `{ payload: { ...字段 } }`，把字段平铺在最外层会被后端拒绝：
 * `invalid args 'payload' ... missing required key payload`。
 *
 * 统一走这个包装，避免各处手写嵌套时再次踩坑。
 */
function withPayload(payload: Record<string, unknown>): Record<string, unknown> {
  return { payload }
}

/** 桌面卡片窗口的 label（与后端 workspace.rs 的校验规则一致） */
export function widgetLabel(id: string): string {
  return `workspace-widget-${id.replace(/[^A-Za-z0-9_-]/g, '_')}`
}

/** 把一张卡片以独立小组件窗口的形式放到桌面 */
export async function detachCardToDesktop(payload: {
  id: string
  type: string
  x: number
  y: number
  width: number
  height: number
}): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand(
    'workspace_widget_open',
    withPayload({
      label: widgetLabel(payload.id),
      id: payload.id,
      moduleType: payload.type,
      x: payload.x,
      y: payload.y,
      width: payload.width,
      height: payload.height,
    }),
  )
}

/** 收起一张桌面卡片窗口（收回画布时调用） */
export async function closeDesktopCard(id: string): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_widget_close', { label: widgetLabel(id) })
}

/**
 * 把桌面卡片收回工作台画布。
 *
 * 由卡片窗口调用：后端会关闭该卡片窗口，并通知工作台窗口把状态同步回画布，
 * 避免两个 WebView 各自持有 Pinia 内存副本导致「卡片收不回来」。
 */
export async function returnCardToWorkspace(payload: {
  id: string
  width: number
  height: number
}): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_widget_return', withPayload({ ...payload }))
}

/** 显示一个已保存的桌面悬浮窗（管理器「显示」按钮） */
export async function showDesktopWidget(widget: {
  id: string
  moduleType: string
  x: number
  y: number
  width: number
  height: number
}): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_widget_show', withPayload({ ...widget }))
}

/** 隐藏一个桌面悬浮窗，但保留模块记录，之后可再次显示 */
export async function hideDesktopWidget(id: string): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_widget_hide', withPayload({ id }))
}

/** 桌面悬浮窗矩形（逻辑像素），拖动时用它做贴靠计算 */
export interface WidgetRect {
  id: string
  x: number
  y: number
  width: number
  height: number
}

/** 贴合分组状态：同一组内只有 leader 显示顶部菜单与「返回原界面」 */
export interface WidgetGroupState {
  id: string
  leader: string
  members: string[]
}

/** 列出所有桌面悬浮窗的矩形，供前端在拖动时做贴靠计算 */
export async function listDesktopWidgetRects(): Promise<WidgetRect[]> {
  if (!canOpenWorkspaceWindow()) return []
  return callCommand<WidgetRect[]>('workspace_widget_rects')
}

/** 重新计算贴合分组：后端按实际窗口位置判定，贴在一起的一组只保留一个顶部菜单 */
export async function syncDesktopWidgetGroups(): Promise<WidgetGroupState[]> {
  if (!canOpenWorkspaceWindow()) return []
  return callCommand<WidgetGroupState[]>('workspace_widget_sync_groups')
}

/**
 * 把桌面窗口对齐到「期望清单」：缺少的创建、已有的移动 / 缩放、多余的关闭。
 *
 * 贴合的多个组件共用一个窗口，所以窗口清单不能由组件清单直接映射得出，
 * 而是调用方按组件矩形算好（见 lab/workspace/windowLayout.ts）。
 * 后端只做幂等的窗口增删改，并在完成后广播重分组事件让各窗口重算渲染内容。
 */
export async function applyDesktopWindows(
  windows: Array<{
    id: string
    moduleType: string
    x: number
    y: number
    width: number
    height: number
  }>,
): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_widget_apply', withPayload({ windows }))
}

/** 批量排列悬浮窗位置（贴合排列时同时统一尺寸） */
export async function arrangeDesktopWidgets(
  items: Array<{ id: string; x: number; y: number; width?: number; height?: number }>,
): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_widget_arrange', withPayload({ items }))
}

/** 收起全部桌面卡片窗口（清空画布 / 恢复默认布局时调用） */
export async function closeAllDesktopCards(): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_widget_close_all')
}

/** 打开全屏透明投放层：模块库拖出后由它接管落点 */
export async function openDropOverlay(payload: {
  moduleType: string
  offsetX: number
  offsetY: number
  screenX: number
  screenY: number
}): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_drop_overlay_open', withPayload({ ...payload }))
}

/** 关闭全屏透明投放层（落点完成 / Esc / 取消） */
export async function closeDropOverlay(): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  await callCommand('workspace_drop_overlay_close')
}

/** 查询独立窗口是否打开 */
export async function isWorkspaceWindowOpen(): Promise<boolean> {
  if (!canOpenWorkspaceWindow()) return false
  try {
    return await callCommand<boolean>('workspace_window_is_open')
  } catch {
    return false
  }
}
