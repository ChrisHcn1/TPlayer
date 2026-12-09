<script setup lang="ts">
/**
 * ModuleCard — 工作台模块卡片外壳
 *
 * 只负责：标题栏（拖拽把手）、层级、几何定位、8 个缩放手柄、移除按钮。
 * 内容通过默认组件注入，由各模块组件订阅业务 store 渲染真实内容。
 *
 * 拖拽实现要点（性能）：
 *  - 拖动中只用 style.transform 做视觉位移，不写 store → 零 Vue 重渲染，拖动顺滑；
 *  - 每帧实时调用 computeSnap，命中即刻出参考线；
 *  - 松手时才把最终坐标写回 store 并固化比例关系。
 */
import { ref, computed, onBeforeUnmount, type Component } from 'vue'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { useWorkspace } from './useWorkspace'
import { computeSnap, type Rect } from './snapping'
import { snapDrag, applyTransform, clearTransform, getCanvasElement } from './useSnapDrag'
import { getModuleDef } from './registry'
import {
  canOpenWorkspaceWindow,
  detachCardToDesktop,
} from '../../services/workspaceWindow'
import { t } from '../../i18n'
import Icon from '../../components/common/Icon.vue'
import { useToastStore } from '../../stores/toast'
import type { ModuleInstance, ResizeHandle } from './types'

const props = defineProps<{ module: ModuleInstance; content: Component }>()
const workspace = useWorkspace()

/** 网格尺寸（与 store 保持一致） */
const GRID_SIZE = 8

const cardRef = ref<HTMLElement | null>(null)
const headerRef = ref<HTMLElement | null>(null)
const def = computed(() => getModuleDef(props.module.type))
const resizeHandles: ResizeHandle[] = ['n', 's', 'e', 'w', 'ne', 'nw', 'se', 'sw']

/** 拖拽起始几何（快照，拖动中不依赖 store 变化） */
let startGeom = { x: 0, y: 0, width: 0, height: 0 }
let startX = 0
let startY = 0
/** 指针相对卡片左上角的抓取偏移，离开 WebView 时用来把桌面窗口放在指针位置 */
let grabOffsetX = 0
let grabOffsetY = 0
let raf = 0
let pendingEvent: PointerEvent | null = null
let dragging = false
/** 脱离是异步的（要先读窗口屏幕坐标），防止 pointerout/mouseleave 重复触发创建多个窗口 */
let detaching = false

/**
 * 计算本次移动的最终位置（含磁吸修正）。
 * 只改位置，不改尺寸 —— 吸附永不形变。
 */
function resolveMove(clientX: number, clientY: number): {
  x: number
  y: number
  snapped: boolean
  guides: ReturnType<typeof computeSnap>['guides']
} {
  const rawX = startGeom.x + (clientX - startX)
  const rawY = startGeom.y + (clientY - startY)

  const config = workspace.snapConfig
  if (!config.enabled) {
    return { x: Math.max(0, rawX), y: Math.max(0, rawY), snapped: false, guides: [] }
  }

  // 先按网格取整（若开启），再算磁吸 —— 磁吸拥有最终决定权
  const gridX = workspace.snapToGrid ? Math.round(rawX / GRID_SIZE) * GRID_SIZE : rawX
  const gridY = workspace.snapToGrid ? Math.round(rawY / GRID_SIZE) * GRID_SIZE : rawY

  const rect: Rect = {
    x: Math.max(0, gridX),
    y: Math.max(0, gridY),
    width: startGeom.width,
    height: startGeom.height,
  }
  const targets = workspace.modules
    .filter((m) => m.id !== props.module.id)
    .map((m) => ({ id: m.id, rect: { ...m.geometry } }))

  const result = computeSnap(rect, props.module.id, targets, config)
  if (!result.snapped) {
    return { x: rect.x, y: rect.y, snapped: false, guides: [] }
  }
  return {
    x: Math.max(0, rect.x + result.dx),
    y: Math.max(0, rect.y + result.dy),
    snapped: true,
    guides: result.guides,
  }
}

/**
 * 让关联模块跟随移动，维持它们与被拖模块的比例关系。
 * 使用与落定时完全相同的求解器，保证拖动预览与最终结果一致。
 */
function applyPartnerOffsets(dx: number, dy: number): void {
  const nextGeom = { ...startGeom, x: startGeom.x + dx, y: startGeom.y + dy }
  const offsets = workspace.previewOffsets(props.module.id, nextGeom)
  for (const [pid, off] of Object.entries(offsets)) {
    applyTransform(pid, off.dx, off.dy)
  }
  snapDrag.value.partnerOffsets = offsets
}

/** 脱离后立刻收掉拖拽态，避免指针已离开 WebView 时残留监听与临时位移 */
function stopDragTracking(): void {
  if (raf) {
    cancelAnimationFrame(raf)
    raf = 0
  }
  dragging = false
  window.removeEventListener('pointermove', onPointerMove)
  window.removeEventListener('pointerup', onPointerUp)
  window.removeEventListener('pointercancel', onPointerCancel)
  window.removeEventListener('pointerout', onPointerOut)
  document.removeEventListener('mouseleave', onDocumentMouseLeave)
  clearTransform(props.module.id)
  for (const pid of Object.keys(snapDrag.value.partnerOffsets)) clearTransform(pid)
  snapDrag.value = {
    active: false,
    moduleId: null,
    snapped: false,
    guides: [],
    partnerOffsets: {},
  }
}

/**
 * 把卡片脱离画布，变成桌面独立小组件窗口。
 *
 * 关键：Tauri 的 WebviewWindowBuilder::position 用的是**屏幕逻辑坐标**，
 * 而 getBoundingClientRect / clientX 只是工作台窗口内的客户区坐标。
 * 旧实现直接把客户区坐标传给后端，卡片窗口会被创建到主屏左上角并被工作台盖住，
 * 用户看到的就是「没有独立出现在桌面」。这里先加上工作台窗口的屏幕原点。
 */
async function detachToDesktop(clientX?: number, clientY?: number): Promise<void> {
  if (detaching || !canOpenWorkspaceWindow()) return
  detaching = true
  let detachedId: string | null = null
  try {
    const dpr = window.devicePixelRatio || 1
    let originX = window.screenX || 0
    let originY = window.screenY || 0
    try {
      const pos = await getCurrentWindow().outerPosition()
      originX = pos.x / dpr
      originY = pos.y / dpr
    } catch {
      /* 读不到窗口原点时退回 screenX/Y，至少不会比旧实现更差 */
    }

    const rect = cardRef.value?.getBoundingClientRect()
    const localX =
      typeof clientX === 'number'
        ? clientX - grabOffsetX
        : (rect?.left ?? props.module.geometry.x)
    const localY =
      typeof clientY === 'number'
        ? clientY - grabOffsetY
        : (rect?.top ?? props.module.geometry.y)
    const x = Math.round(originX + localX)
    const y = Math.round(originY + localY)

    const detached = workspace.detachModule(props.module.id, x, y)
    if (!detached) return
    detachedId = detached.id
    stopDragTracking()
    // 新窗口会立即读取 localStorage，先同步落盘，避免它拿不到这条脱离记录
    workspace.flushSave()
    await detachCardToDesktop({
      id: detached.id,
      type: detached.type,
      x: detached.x,
      y: detached.y,
      width: detached.width,
      height: detached.height,
    })
  } catch (error) {
    console.error('[workspace] 卡片移到桌面失败:', error)
    useToastStore().error(t('lab.workspace.detachFailed'))
    // 创建窗口失败：把卡片放回画布，避免用户丢失它
    if (detachedId) {
      workspace.reattachModule(detachedId)
      workspace.flushSave()
    }
  } finally {
    detaching = false
  }
}

/** 指针彻底离开工作台 WebView：pointermove 不再送达，必须在这里兜底脱离 */
function onPointerOut(e: PointerEvent): void {
  if (!dragging || !canOpenWorkspaceWindow()) return
  if (e.relatedTarget) return
  void detachToDesktop(e.clientX, e.clientY)
}

/** Firefox / 某些 WebView2 场景只发 document.mouseleave，同样兜底 */
function onDocumentMouseLeave(e: MouseEvent): void {
  if (!dragging || !canOpenWorkspaceWindow()) return
  void detachToDesktop(e.clientX, e.clientY)
}

/** 标题栏按下：开始拖拽 */
function onHeaderPointerDown(e: PointerEvent): void {
  if (e.button !== 0) return
  dragging = true
  startGeom = { ...props.module.geometry }
  startX = e.clientX
  startY = e.clientY
  const cardRect = cardRef.value?.getBoundingClientRect()
  grabOffsetX = startX - (cardRect?.left ?? startGeom.x)
  grabOffsetY = startY - (cardRect?.top ?? startGeom.y)
  workspace.bringToFront(props.module.id)
  snapDrag.value = {
    active: true,
    moduleId: props.module.id,
    snapped: false,
    guides: [],
    partnerOffsets: {},
  }
  headerRef.value?.setPointerCapture?.(e.pointerId)
  window.addEventListener('pointermove', onPointerMove)
  window.addEventListener('pointerup', onPointerUp)
  window.addEventListener('pointercancel', onPointerCancel)
  window.addEventListener('pointerout', onPointerOut)
  document.addEventListener('mouseleave', onDocumentMouseLeave)
  e.preventDefault()
}

function onPointerMove(e: PointerEvent): void {
  if (!dragging) return
  pendingEvent = e
  if (raf) return
  raf = requestAnimationFrame(() => {
    raf = 0
    const ev = pendingEvent
    if (!ev || !dragging) return

    // 一越过画布边界就脱离：独立窗口里向外拖时指针很快离开 WebView，
    // 再要求 40px 余量会让 pointermove 先断掉，用户看到的就是“拖不出来”。
    const canvas = getCanvasElement()
    if (canvas && canOpenWorkspaceWindow()) {
      const cr = canvas.getBoundingClientRect()
      if (
        ev.clientX < cr.left ||
        ev.clientX > cr.right ||
        ev.clientY < cr.top ||
        ev.clientY > cr.bottom
      ) {
        void detachToDesktop(ev.clientX, ev.clientY)
        return
      }
    }

    const resolved = resolveMove(ev.clientX, ev.clientY)
    const dx = resolved.x - startGeom.x
    const dy = resolved.y - startGeom.y
    applyTransform(props.module.id, dx, dy)
    applyPartnerOffsets(dx, dy)
    snapDrag.value.snapped = resolved.snapped
    snapDrag.value.guides = resolved.guides
  })
}

function onPointerUp(e: PointerEvent): void {
  if (!dragging) return
  if (raf) {
    cancelAnimationFrame(raf)
    raf = 0
  }
  dragging = false
  window.removeEventListener('pointermove', onPointerMove)
  window.removeEventListener('pointerup', onPointerUp)
  window.removeEventListener('pointercancel', onPointerCancel)
  window.removeEventListener('pointerout', onPointerOut)
  document.removeEventListener('mouseleave', onDocumentMouseLeave)

  const resolved = resolveMove(e.clientX, e.clientY)

  // 写回 store（位置已含磁吸修正，落下时会连带传播关系约束）
  workspace.moveModule(props.module.id, resolved.x, resolved.y, false)

  // 固化本次吸附建立的比例关系
  if (resolved.snapped) workspace.commitSnapRelations(props.module.id)

  // 清理临时位移（store 已持有最终坐标）
  clearTransform(props.module.id)
  for (const pid of Object.keys(snapDrag.value.partnerOffsets)) clearTransform(pid)
  snapDrag.value = {
    active: false,
    moduleId: null,
    snapped: false,
    guides: [],
    partnerOffsets: {},
  }
}

function onPointerCancel(): void {
  if (!dragging) return
  if (raf) {
    cancelAnimationFrame(raf)
    raf = 0
  }
  dragging = false
  window.removeEventListener('pointermove', onPointerMove)
  window.removeEventListener('pointerup', onPointerUp)
  window.removeEventListener('pointercancel', onPointerCancel)
  window.removeEventListener('pointerout', onPointerOut)
  document.removeEventListener('mouseleave', onDocumentMouseLeave)
  // 取消：回到原位
  clearTransform(props.module.id)
  for (const pid of Object.keys(snapDrag.value.partnerOffsets)) clearTransform(pid)
  snapDrag.value = { active: false, moduleId: null, snapped: false, guides: [], partnerOffsets: {} }
}

/** 边缘/角拖动：调整尺寸（写 store，尺寸关系随之联动） */
let resizeStart = { x: 0, y: 0, width: 0, height: 0 }
let activeHandle: ResizeHandle | null = null
let resizing = false
let startResizeX = 0
let startResizeY = 0

function onResizePointerDown(e: PointerEvent): void {
  if (e.button !== 0) return
  const handle = (e.target as HTMLElement)?.dataset?.resizeHandle as ResizeHandle | undefined
  if (!handle) return
  e.stopPropagation()
  e.preventDefault()
  resizing = true
  activeHandle = handle
  resizeStart = { ...props.module.geometry }
  startResizeX = e.clientX
  startResizeY = e.clientY
  workspace.bringToFront(props.module.id)
  cardRef.value?.setPointerCapture?.(e.pointerId)
  window.addEventListener('pointermove', onResizePointerMove)
  window.addEventListener('pointerup', onResizePointerUp)
  window.addEventListener('pointercancel', onResizePointerUp)
}

function onResizePointerMove(e: PointerEvent): void {
  if (!resizing || !activeHandle) return
  const dx = e.clientX - startResizeX
  const dy = e.clientY - startResizeY
  let nx = resizeStart.x
  let ny = resizeStart.y
  let nw = resizeStart.width
  let nh = resizeStart.height
  if (activeHandle.includes('e')) nw = resizeStart.width + dx
  if (activeHandle.includes('s')) nh = resizeStart.height + dy
  if (activeHandle.includes('w')) {
    nw = resizeStart.width - dx
    nx = resizeStart.x + dx
  }
  if (activeHandle.includes('n')) {
    nh = resizeStart.height - dy
    ny = resizeStart.y + dy
  }
  workspace.resizeModule(props.module.id, activeHandle, nx, ny, nw, nh)
}

function onResizePointerUp(): void {
  if (!resizing) return
  resizing = false
  activeHandle = null
  window.removeEventListener('pointermove', onResizePointerMove)
  window.removeEventListener('pointerup', onResizePointerUp)
  window.removeEventListener('pointercancel', onResizePointerUp)
}

/** 移除按钮 */
function onRemove(): void {
  workspace.removeModule(props.module.id)
}

/** 组件卸载时兜底清理拖拽监听与临时位移，避免切页后残留 */
onBeforeUnmount(() => {
  window.removeEventListener('pointermove', onPointerMove)
  window.removeEventListener('pointerup', onPointerUp)
  window.removeEventListener('pointercancel', onPointerCancel)
  window.removeEventListener('pointerout', onPointerOut)
  document.removeEventListener('mouseleave', onDocumentMouseLeave)
  window.removeEventListener('pointermove', onResizePointerMove)
  window.removeEventListener('pointerup', onResizePointerUp)
  window.removeEventListener('pointercancel', onResizePointerUp)
  if (raf) cancelAnimationFrame(raf)
  clearTransform(props.module.id)
  for (const pid of Object.keys(snapDrag.value.partnerOffsets)) clearTransform(pid)
})
</script>

<template>
  <div
    ref="cardRef"
    class="module-card"
    :data-module-id="module.id"
    :class="{
      'module-card--dragging': snapDrag.active && snapDrag.moduleId === module.id,
      'module-card--linked': workspace.partnersOf(module.id).length > 0,
    }"
    :style="{
      left: module.geometry.x + 'px',
      top: module.geometry.y + 'px',
      width: module.geometry.width + 'px',
      height: module.geometry.height + 'px',
      zIndex: module.zIndex,
    }"
    role="group"
    :aria-label="t(def?.nameKey || '')"
    @pointerdown="workspace.bringToFront(module.id)"
  >
    <header
      ref="headerRef"
      class="module-card__header"
      :aria-label="t('lab.workspace.dragToMove')"
      @pointerdown="onHeaderPointerDown"
    >
      <Icon v-if="def" :name="def.icon" :size="15" class="module-card__icon" />
      <span class="module-card__title">{{ t(def?.nameKey || '') }}</span>
      <span
        v-if="workspace.partnersOf(module.id).length > 0"
        class="module-card__linked"
        :title="t('lab.workspace.linkedHint')"
      >
        <Icon name="link" :size="12" />
      </span>
      <button
        v-if="canOpenWorkspaceWindow()"
        class="module-card__detach"
        :aria-label="t('lab.workspace.detachToDesktop') + ' ' + t(def?.nameKey || '')"
        :title="t('lab.workspace.detachHint')"
        @pointerdown.stop
        @click.stop="detachToDesktop()"
      >
        <Icon name="external-link" :size="13" />
      </button>
      <button
        class="module-card__remove"
        :aria-label="t('lab.workspace.removeModule') + ' ' + t(def?.nameKey || '')"
        :title="t('lab.workspace.removeModule')"
        @pointerdown.stop
        @click.stop="onRemove"
      >
        <Icon name="x" :size="14" />
      </button>
    </header>

    <div class="module-card__body">
      <component :is="content" />
    </div>

    <div
      v-for="handle in resizeHandles"
      :key="handle"
      class="module-card__handle"
      :class="`module-card__handle--${handle}`"
      :data-resize-handle="handle"
      aria-hidden="true"
      @pointerdown="onResizePointerDown"
    />
  </div>
</template>

<style scoped>
.module-card {
  position: absolute;
  display: flex;
  flex-direction: column;
  background: var(--color-bg-surface, rgba(26, 29, 36, 0.96));
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.1));
  border-radius: var(--radius-md, 10px);
  box-shadow: var(--shadow-elevation-2, 0 8px 28px rgba(0, 0, 0, 0.35));
  overflow: hidden;
  contain: layout style paint;
  /* 拖动时用 transform 位移，GPU 合成，不触发重排 */
  will-change: transform;
}
.module-card:focus-within {
  border-color: var(--color-brand, #7a95ff);
}
.module-card--dragging {
  box-shadow: 0 16px 48px rgba(0, 0, 0, 0.55);
  cursor: grabbing;
}
.module-card--linked {
  border-color: var(--color-brand-subtle, rgba(122, 149, 255, 0.35));
}

.module-card__header {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 34px;
  min-height: 34px;
  padding: 0 10px;
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.04));
  border-bottom: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.08));
  cursor: grab;
  user-select: none;
  touch-action: none;
}
.module-card__header:active {
  cursor: grabbing;
}
.module-card__icon {
  color: var(--color-text-secondary, #9aa4b2);
  flex-shrink: 0;
}
.module-card__title {
  flex: 1;
  min-width: 0;
  font-size: 12px;
  font-weight: 600;
  color: var(--color-text-primary, #fff);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.module-card__linked {
  display: inline-flex;
  color: var(--color-brand, #7a95ff);
  flex-shrink: 0;
  opacity: 0.75;
}
.module-card__detach {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  padding: 0;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--color-text-secondary, #9aa4b2);
  cursor: pointer;
  opacity: 0.6;
  flex-shrink: 0;
  transition: opacity 0.12s, color 0.12s, background 0.12s;
}
.module-card__detach:hover {
  opacity: 1;
  color: var(--color-brand, #7a95ff);
  background: var(--color-bg-active, rgba(255, 255, 255, 0.08));
}
.module-card__detach:focus-visible {
  outline: 2px solid var(--color-brand, #7a95ff);
  outline-offset: -2px;
}

.module-card__remove {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  padding: 0;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--color-text-secondary, #9aa4b2);
  cursor: pointer;
  opacity: 0.6;
  transition: opacity 0.12s, color 0.12s, background 0.12s;
}
.module-card__remove:hover {
  opacity: 1;
  color: var(--color-danger, #f87171);
  background: var(--color-bg-active, rgba(255, 255, 255, 0.08));
}
.module-card__remove:focus-visible {
  outline: 2px solid var(--color-brand, #7a95ff);
  outline-offset: -2px;
}

.module-card__body {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 10px;
}

.module-card__handle {
  position: absolute;
  background: transparent;
  z-index: 2;
}
.module-card__handle--n,
.module-card__handle--s {
  left: 8px;
  right: 8px;
  height: 6px;
  cursor: ns-resize;
  touch-action: none;
}
.module-card__handle--e,
.module-card__handle--w {
  top: 8px;
  bottom: 8px;
  width: 6px;
  cursor: ew-resize;
  touch-action: none;
}
.module-card__handle--n { top: 0; }
.module-card__handle--s { bottom: 0; }
.module-card__handle--e { right: 0; }
.module-card__handle--w { left: 0; }
.module-card__handle--ne,
.module-card__handle--nw,
.module-card__handle--se,
.module-card__handle--sw {
  width: 14px;
  height: 14px;
  touch-action: none;
}
.module-card__handle--ne { top: 0; right: 0; cursor: nesw-resize; }
.module-card__handle--nw { top: 0; left: 0; cursor: nwse-resize; }
.module-card__handle--se { bottom: 0; right: 0; cursor: nwse-resize; }
.module-card__handle--sw { bottom: 0; left: 0; cursor: nesw-resize; }
</style>
