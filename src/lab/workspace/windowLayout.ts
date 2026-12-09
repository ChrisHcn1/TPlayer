/**
 * 桌面小组件窗口对齐
 *
 * 组件（模块实例）与窗口不再一一对应：贴合的多个组件合并到组长窗口里渲染，
 * 因此任何布局变化（拖动、缩放、显示 / 隐藏、拆出、排列、启动恢复）之后，
 * 都要按最新的组件矩形重新推导「期望窗口清单」并与实际窗口对齐。
 *
 * 对齐本身交给后端的 workspace_widget_apply：缺少的创建、已有的移动/缩放、
 * 多余的关闭。前端只负责算清单，后端不持有分组逻辑。
 */
import { useWorkspace } from './useWorkspace'
import {
  computeWidgetGroups,
  groupOf,
  mergedGroupWindow,
  type DesktopWindowSpec,
  type GroupWidget,
} from './groups'
import { applyDesktopWindows, canOpenWorkspaceWindow } from '../../services/workspaceWindow'

/** 当前可见组件（隐藏的组件不参与分组，也不会占窗口） */
function visibleWidgets(): GroupWidget[] {
  return useWorkspace()
    .detachedModules.filter((d) => d.visible !== false)
    .map((d) => ({
      id: d.id,
      type: d.type,
      x: d.x,
      y: d.y,
      width: d.width,
      height: d.height,
    }))
}

/**
 * 把桌面窗口对齐到当前布局。
 *
 * 先从共享布局文件刷新一次快照：多个窗口各自持有 store，
 * 直接按本窗口的旧清单对齐会把别的窗口刚创建的组件关掉。
 */
export async function applyVisibleWidgetWindows(): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  const store = useWorkspace()
  await store.loadFromBackend().catch(() => {})
  // 每个组件独立窗口，不再合并贴合组，避免内容被吞
  const specs = visibleWidgets().map((w) => ({
    id: w.id,
    moduleType: w.type,
    x: Math.round(w.x),
    y: Math.round(w.y),
    width: Math.round(w.width),
    height: Math.round(w.height),
  }))
  await applyDesktopWindows(specs)
}

/**
 * 某组件实际所在的窗口。
 *
 * 贴合组内所有组件共用一个窗口（组长窗口、包围盒尺寸）；
 * 未贴合的组件就是自己的窗口。
 */
export function resolveGroupWindowFor(widgetId: string): DesktopWindowSpec | null {
  const widgets = visibleWidgets()
  const group = groupOf(computeWidgetGroups(widgets), widgetId)
  if (!group) return null
  const merged = mergedGroupWindow(group, widgets)
  if (!merged) return null
  return {
    id: merged.id,
    moduleType: merged.moduleType,
    x: merged.x,
    y: merged.y,
    width: merged.width,
    height: merged.height,
  }
}
