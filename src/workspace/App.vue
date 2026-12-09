<script setup lang="ts">
/**
 * 模块管理器 —— 独立桌面窗口外壳
 *
 * 自定义标题栏（无原生装饰）：可拖动 / 双击最大化 / 最小化 / 一键返回原界面。
 * 主体复用 WorkspaceView 作为模块管理器：所有模块都是独立桌面悬浮窗，
 * 这里不再承载任何嵌套区块；启动时只恢复标记为可见的悬浮窗。
 */
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { getCurrentWindow, PhysicalPosition } from '@tauri-apps/api/window'
import { listen } from '@tauri-apps/api/event'

import { windowService } from '../services/window'
import { isTauriRuntime } from '../services/ipc'
import { closeWorkspaceWindow, restoreClassicUI } from '../services/workspaceWindow'
import { useWorkspace } from '../lab/workspace/useWorkspace'
import { restoreVisibleDesktopWidgets } from '../lab/workspace/restoreWidgets'
import { usePlayerStore } from '../stores/player'
import { useLibraryStore } from '../stores/library'
import { t } from '../i18n'
import Icon from '../components/common/Icon.vue'
import WorkspaceView from '../lab/workspace/WorkspaceView.vue'
import type { ModuleType } from '../lab/workspace/types'

const restoring = ref(false)
const workspace = useWorkspace()

/** 旧版「收回工作台」事件：新模型没有画布，统一按隐藏悬浮窗处理 */
const CARD_REATTACH_EVENT = 'workspace://card-reattach'
let unlistenCardReturn: (() => void) | null = null
let unlistenCardCreated: (() => void) | null = null
let unlistenWidgetVisibility: (() => void) | null = null
let unlistenRegroup: (() => void) | null = null

/** 窗口位置记忆键（与悬浮歌词同策略：桌面窗口的位置应该跨重开保留） */
const POSITION_KEY = 'tplayer.workspace.windowPosition'

function loadPosition(): { x: number; y: number } | null {
  try {
    const raw = localStorage.getItem(POSITION_KEY)
    if (!raw) return null
    const p = JSON.parse(raw) as { x: number; y: number }
    return Number.isFinite(p.x) && Number.isFinite(p.y) ? p : null
  } catch {
    return null
  }
}

function savePosition(): void {
  if (!isTauriRuntime()) return
  getCurrentWindow()
    .outerPosition()
    .then((p) => {
      try {
        localStorage.setItem(POSITION_KEY, JSON.stringify({ x: p.x, y: p.y }))
      } catch {
        /* 存储不可用：忽略 */
      }
    })
    .catch(() => {})
}

/**
 * 窗口拖动：用 setPosition 跟随鼠标，而不是 startDragging()。
 *
 * 实测 WebView2 上 startDragging() 即使用同步调用也可能被静默拒绝，
 * 表现为「窗口怎么拖都不动」。setPosition 是普通 IPC 命令，没有手势限制，
 * 在 Windows / Linux / macOS 上行为一致，是可靠的兜底方案。
 */
interface WindowDragState {
  startX: number
  startY: number
  winX: number
  winY: number
  nextX: number
  nextY: number
  raf: number
}
let windowDrag: WindowDragState | null = null

function onWindowDragMove(e: PointerEvent): void {
  const drag = windowDrag
  if (!drag) return
  // clientX/Y 是 CSS 像素，outerPosition/setPosition 用物理像素，必须换算
  const dpr = window.devicePixelRatio || 1
  drag.nextX = drag.winX + (e.clientX - drag.startX) * dpr
  drag.nextY = drag.winY + (e.clientY - drag.startY) * dpr
  if (drag.raf) return
  drag.raf = requestAnimationFrame(() => {
    const current = windowDrag
    if (!current) return
    current.raf = 0
    void getCurrentWindow()
      .setPosition(
        new PhysicalPosition(Math.round(current.nextX), Math.round(current.nextY)),
      )
      .catch(() => {})
  })
}

function onWindowDragEnd(): void {
  if (!windowDrag) return
  if (windowDrag.raf) cancelAnimationFrame(windowDrag.raf)
  windowDrag = null
  window.removeEventListener('pointermove', onWindowDragMove)
  window.removeEventListener('pointerup', onWindowDragEnd)
  window.removeEventListener('pointercancel', onWindowDragEnd)
  savePosition()
}

function onWindowDragStart(e: PointerEvent): void {
  if (e.button !== 0 || !isTauriRuntime() || windowDrag) return
  void getCurrentWindow()
    .outerPosition()
    .then((pos) => {
      windowDrag = {
        startX: e.clientX,
        startY: e.clientY,
        winX: pos.x,
        winY: pos.y,
        nextX: pos.x,
        nextY: pos.y,
        raf: 0,
      }
      window.addEventListener('pointermove', onWindowDragMove)
      window.addEventListener('pointerup', onWindowDragEnd)
      window.addEventListener('pointercancel', onWindowDragEnd)
    })
    .catch(() => {})
}

/** 画布空白区也能拖动窗口（模块卡片 / 按钮 / 输入控件保留各自交互）。 */
function onContentPointerDown(e: PointerEvent): void {
  if (e.button !== 0) return
  const target = e.target as HTMLElement | null
  if (!target) return
  if (target.closest('.module-card, button, input, select, textarea, label, a, [role="button"]')) return
  onWindowDragStart(e)
}

/** 记忆位置若落在屏幕外（副屏拔除 / 分辨率变化），回到屏幕中央，避免窗口「消失」 */
async function ensureOnScreen(): Promise<void> {
  try {
    const win = getCurrentWindow()
    const pos = await win.outerPosition()
    const size = await win.outerSize()
    const scr = screen as unknown as { left: number; top: number; width: number; height: number }
    const sl = scr.left ?? 0
    const st = scr.top ?? 0
    const sw = scr.width ?? 0
    const sh = scr.height ?? 0
    if (!sw || !sh) return
    const cx = pos.x + size.width / 2
    const cy = pos.y + size.height / 2
    if (cx < sl || cx > sl + sw || cy < st || cy > st + sh) await win.center()
  } catch {
    /* 判定失败不阻断启动 */
  }
}

/**
 * 关闭工作台窗口：桌面小组件是独立的常驻桌面窗口，关闭管理器不影响它们，
 * 只有显式的「返回原界面」才会收起全部小组件。
 */
async function onCloseManager(): Promise<void> {
  try {
    await closeWorkspaceWindow()
  } catch (error) {
    console.error('[workspace] 关闭工作台失败:', error)
  }
}

/** 一键恢复原界面：关闭本窗口并唤起主窗口 */
async function onRestoreClassic(): Promise<void> {
  if (restoring.value) return
  restoring.value = true
  // 工作台已不再承载画布：返回原界面只隐藏悬浮窗，保留模块清单与位置
  workspace.setAllModulesVisible(false)
  workspace.flushSave()
  try {
    await restoreClassicUI()
  } catch (error) {
    console.error('[workspace] 恢复原界面失败:', error)
  } finally {
    restoring.value = false
  }
}

// 在 setup 上下文中初始化 store：player 用 skipBackendInit 避免重复触发后端续播副作用
// （主窗口已经完成过 player_init），这里只订阅 playback://event + 拉快照。
onMounted(() => {
  void usePlayerStore()
    .init({ skipBackendInit: true })
    .catch((error) => console.error('[workspace] player store 初始化失败:', error))
  void useLibraryStore()
    .refresh()
    .catch((error) => console.error('[workspace] library store 初始化失败:', error))

  // 恢复上次摆放位置；无记忆时沿用 Rust 的 center() 居中
  if (isTauriRuntime()) {
    // 悬浮窗与管理器是不同 WebView，各自持有 Pinia 内存副本：
    // 旧版收回事件到达时，这里只同步几何与隐藏状态。
    void listen<{ id: string; width?: number; height?: number }>(
      CARD_REATTACH_EVENT,
      (event) => {
        const { id, width, height } = event.payload
        const patch: { width?: number; height?: number } = {}
        if (typeof width === 'number' && Number.isFinite(width)) patch.width = width
        if (typeof height === 'number' && Number.isFinite(height)) patch.height = height
        if (patch.width !== undefined || patch.height !== undefined) {
          workspace.updateDetachedGeometry(id, patch)
        }
        workspace.setModuleVisible(id, false)
        workspace.flushSave()
      },
    )
      .then((fn) => {
        unlistenCardReturn = fn
      })
      .catch((error) => console.error('[workspace] 监听卡片收回失败:', error))

    // 悬浮窗关闭按钮 / 管理器开关都会广播可见性，保持管理器清单与实际窗口一致
    void listen<{ id: string; visible: boolean }>('workspace://widget-visibility', (event) => {
      workspace.setModuleVisible(event.payload.id, event.payload.visible)
      workspace.flushSave()
    })
      .then((fn) => {
        unlistenWidgetVisibility = fn
      })
      .catch((error) => console.error('[workspace] 监听悬浮窗显隐失败:', error))

    // 桌面窗口按布局合并 / 拆出后，清单需重新读取共享布局：
    // 组件显隐由各个小组件窗口自己改写，管理器不监听就会显示过期状态。
    void listen('workspace://widget-regroup', () => {
      void workspace.loadFromBackend().catch(() => {})
    })
      .then((fn) => {
        unlistenRegroup = fn
      })
      .catch((error) => console.error('[workspace] 监听窗口重分组失败:', error))

    // 从模块库直接投放到桌面的新卡片：投放层窗口有自己的上下文，必须同步回本窗口
    void listen<{
      id: string
      moduleType: ModuleType
      x: number
      y: number
      width: number
      height: number
    }>('workspace://card-created', (event) => {
      workspace.addDetachedModule({
        id: event.payload.id,
        type: event.payload.moduleType,
        x: event.payload.x,
        y: event.payload.y,
        width: event.payload.width,
        height: event.payload.height,
        zIndex: 10,
      })
      workspace.flushSave()
    })
      .then((fn) => {
        unlistenCardCreated = fn
      })
      .catch((error) => console.error('[workspace] 监听新建卡片失败:', error))

    // 上次会话中可见的悬浮窗，在管理器重开时恢复；已隐藏的保持隐藏。
    // 贴合的组件会恢复成一个合并窗口，所以统一走布局对齐而不是逐个开窗。
    void restoreVisibleDesktopWidgets()

    const saved = loadPosition()
    if (saved) {
      void getCurrentWindow()
        .setPosition(new PhysicalPosition(saved.x, saved.y))
        .then(() => ensureOnScreen())
        .catch(() => {})
    }
    // 窗口移动结束后记录位置（卡片拖动也会触发，此时窗口位置未变，写入无害）
    window.addEventListener('pointerup', savePosition)
  }
})

onBeforeUnmount(() => {
  window.removeEventListener('pointerup', savePosition)
  unlistenCardReturn?.()
  unlistenCardCreated?.()
  unlistenWidgetVisibility?.()
  unlistenRegroup?.()
  onWindowDragEnd()
})
</script>

<template>
  <div class="ws-window">
    <header class="ws-window__bar">
      <div
        class="ws-window__drag"
        @pointerdown="onWindowDragStart"
        @dblclick="windowService.toggleMaximize()"
      >
        <Icon name="layers" :size="15" />
        <span class="ws-window__title">{{ t('lab.workspace.windowTitle') }}</span>
        <span class="ws-window__badge">{{ t('lab.workspace.experimental') }}</span>
      </div>

      <div class="ws-window__actions">
        <button
          class="ws-window__restore"
          :disabled="restoring"
          :title="t('lab.workspace.returnToClassicHint')"
          @click="onRestoreClassic"
        >
          <Icon name="back" :size="14" />
          <span>{{ t('lab.workspace.returnToClassic') }}</span>
        </button>
        <button
          class="ws-window__action"
          :aria-label="t('player.minimize')"
          :title="t('player.minimize')"
          @click="windowService.minimize()"
        >
          <Icon name="minus" :size="14" />
        </button>
        <button
          class="ws-window__action ws-window__action--close"
          :aria-label="t('player.close')"
          :title="t('player.close')"
          @click="onCloseManager"
        >
          <Icon name="x" :size="14" />
        </button>
      </div>
    </header>

    <div class="ws-window__content" @pointerdown="onContentPointerDown">
      <WorkspaceView />
    </div>
  </div>
</template>

<style scoped>
.ws-window {
  display: flex;
  flex-direction: column;
  height: 100vh;
  min-height: 0;
  background: var(--color-bg-base, #1a1d24);
  color: var(--color-text-primary, #fff);
  overflow: hidden;
}

.ws-window__bar {
  display: flex;
  align-items: center;
  gap: 12px;
  height: 38px;
  min-height: 38px;
  padding-left: 12px;
  border-bottom: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.08));
  background: var(--color-bg-surface, rgba(26, 29, 36, 0.9));
  user-select: none;
}
.ws-window__drag {
  flex: 1;
  min-width: 0;
  height: 100%;
  display: flex;
  align-items: center;
  gap: 8px;
  cursor: grab;
  color: var(--color-text-secondary, #9aa4b2);
}
.ws-window__drag:active {
  cursor: grabbing;
}
.ws-window__title {
  font-size: 12px;
  font-weight: 600;
  color: var(--color-text-primary, #fff);
  white-space: nowrap;
}
.ws-window__badge {
  font-size: 10px;
  padding: 2px 7px;
  border-radius: 999px;
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.15));
  color: var(--color-brand, #7a95ff);
}

.ws-window__actions {
  display: flex;
  align-items: center;
  align-self: stretch;
  gap: 2px;
}
.ws-window__restore,
.ws-window__action {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 100%;
  padding: 0 12px;
  border: none;
  background: transparent;
  color: var(--color-text-secondary, #9aa4b2);
  font-size: 11px;
  cursor: pointer;
  transition: background 0.12s, color 0.12s;
}
.ws-window__action {
  width: 38px;
  padding: 0;
}
.ws-window__restore:hover:not(:disabled),
.ws-window__action:hover {
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.08));
  color: var(--color-text-primary, #fff);
}
.ws-window__restore:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.ws-window__action--close:hover {
  background: var(--color-danger, #f87171);
  color: #fff;
}

.ws-window__content {
  flex: 1;
  min-height: 0;
  padding: 12px;
  overflow: hidden;
}
</style>
