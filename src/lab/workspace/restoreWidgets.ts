/**
 * 启动时恢复可见的桌面悬浮窗
 *
 * 悬浮窗是常驻的桌面能力，与工作台窗口互相独立：
 *  - 关闭工作台窗口不会让悬浮窗消失；
 *  - 因此应用重启时也要按清单恢复，不能依赖工作台窗口是否打开。
 *
 * 贴合的多个组件在重启后要恢复成**一个**合并窗口，所以不能逐个开窗：
 * 先恢复布局，再按组件矩形算出期望窗口清单，统一对齐一次。
 */
import { useWorkspace } from './useWorkspace'
import { applyVisibleWidgetWindows } from './windowLayout'
import { MODULE_DEFS } from './registry'
import type { DetachedModule, ModuleType } from './types'

export async function restoreVisibleDesktopWidgets(): Promise<void> {
  const store = useWorkspace()
  await store.loadFromBackend().catch(() => {})
  try {
    await applyVisibleWidgetWindows()
  } catch (error) {
    console.error('[workspace] 恢复桌面组件失败:', error)
  }
}

/**
 * 从主界面启用模块化工作台时调用：如果上次把所有组件都关掉了，
 * 恢复一套默认组件，避免出现「开关已开启但屏幕上什么都没有」。
 */
export async function ensureVisibleDesktopWidgets(): Promise<void> {
  const store = useWorkspace()
  await store.loadFromBackend().catch(() => {})
  const visible = store.detachedModules.filter((m) => m.visible !== false)
  if (visible.length === 0) {
    const defaults: ModuleType[] = ['now-playing', 'controls']
    let x = 100
    for (const type of defaults) {
      const def = MODULE_DEFS.find((d) => d.type === type)
      if (!def) continue
      const module: DetachedModule = {
        id: `${type}-${Date.now().toString(36)}-${x}`,
        type,
        x,
        y: 100,
        width: def.defaultSize.width,
        height: def.defaultSize.height,
        zIndex: 10 + x,
        visible: true,
      }
      store.addDetachedModule(module)
      x += def.defaultSize.width + 16
    }
    store.flushSave()
  }
  await restoreVisibleDesktopWidgets()
}
