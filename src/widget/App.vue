<script setup lang="ts">
/**
 * 桌面组件小组件窗口
 *
 * 每个窗口承载**一个或多个**模块：未贴合的组件独占一个窗口；贴合的多个组件
 * 合并到组长窗口里渲染（成员不再各自拥有 WebView，显著减少渲染进程与内存）。
 *
 * 交互约定：
 *  - 拖动任意面板标题栏 = 移动整个窗口，贴靠规则与单组件时一致；
 *  - 单组件窗口由右下角手柄缩放窗口；合并窗口由每个面板自己的右下角手柄缩放，
 *    面板超出窗口时窗口随之扩大；
 *  - 合并窗口的每个成员面板都有「拆出」按钮，拆出后重新变回独立窗口；
 *  - 关闭只隐藏对应模块，模块仍保留在管理器清单里。
 *
 * 位移一律按**屏幕坐标**（PointerEvent.screenX/Y）计算，避免窗口跟随鼠标时
 * 形成反馈环而抖动 / 定位漂移。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { getCurrentWindow, PhysicalPosition, PhysicalSize } from '@tauri-apps/api/window'
import { listen } from '@tauri-apps/api/event'

import { isTauriRuntime } from '../services/ipc'
import { windowService } from '../services/window'
import { listDesktopWidgetRects, restoreClassicUI, showDesktopWidget } from '../services/workspaceWindow'
import { useWorkspace } from '../lab/workspace/useWorkspace'
import { getModuleDef, MODULE_DEFS } from '../lab/workspace/registry'
import { CONTENT_COMPONENTS } from '../lab/workspace/contentComponents'
import { computeDock, DEFAULT_DOCK_OPTIONS } from '../lab/workspace/docking'
import type { DockRect, DockTarget } from '../lab/workspace/docking'
import { computeWidgetGroups, groupOf, normalizeGroupRects } from '../lab/workspace/groups'
import { applyVisibleWidgetWindows } from '../lab/workspace/windowLayout'
import WidgetSettings from '../lab/workspace/WidgetSettings.vue'
import { usePlayerStore } from '../stores/player'
import { useLibraryStore } from '../stores/library'
import { t } from '../i18n'
import Icon from '../components/common/Icon.vue'
import type { DetachedModule, ModuleType } from '../lab/workspace/types'

const params = new URLSearchParams(window.location.search)
const id = params.get('id') ?? ''
const type = (params.get('type') ?? '') as ModuleType
const workspace = useWorkspace()
const busy = ref(false)

/** 右键任意组件弹出的「添加组件」菜单：不经过独立管理器窗口 */
const addMenu = ref<{ x: number; y: number; anchorId: string } | null>(null)

function openAddMenu(event: MouseEvent, panelId: string): void {
  addMenu.value = { x: event.clientX, y: event.clientY, anchorId: panelId }
}

function closeAddMenu(): void {
  addMenu.value = null
}

async function addModuleFromMenu(moduleType: ModuleType): Promise<void> {
  const menu = addMenu.value
  closeAddMenu()
  const def = getModuleDef(moduleType)
  if (!def) return
  const anchor = workspace.detachedModules.find((m) => m.id === menu?.anchorId)
  const x = Math.round((anchor?.x ?? 80) + (anchor?.width ?? def.defaultSize.width) + 16)
  const y = Math.round(anchor?.y ?? 80)
  const newModule: DetachedModule = {
    id: `${moduleType}-${Date.now().toString(36)}`,
    type: moduleType,
    x,
    y,
    width: def.defaultSize.width,
    height: def.defaultSize.height,
    zIndex: Math.max(10, ...workspace.detachedModules.map((m) => m.zIndex ?? 0)) + 1,
    visible: true,
  }
  workspace.addDetachedModule(newModule)
  workspace.flushSave()
  try {
    await showDesktopWidget({
      id: newModule.id,
      moduleType: newModule.type,
      x: newModule.x,
      y: newModule.y,
      width: newModule.width,
      height: newModule.height,
    })
    await applyVisibleWidgetWindows()
  } catch {
    workspace.setModuleVisible(newModule.id, false)
    workspace.flushSave()
  }
}

/** 本窗口要渲染的面板：单组件窗口 1 个，贴合合并窗口 N 个 */
interface PanelState {
  id: string
  type: ModuleType
  /** 相对窗口左上角的偏移（CSS px） */
  x: number
  y: number
  width: number
  height: number
}

const panels = ref<PanelState[]>([])
/** 是否处于贴合合并模式（一个窗口里渲染多个组件） */
const groupMode = ref(false)
/** 各面板是否打开了组件内设置页 */
const settingsOpen = ref<Record<string, boolean>>({})
/** 布局是否已与后端 layout.json 对齐：未对齐前不写回，避免覆盖共享布局 */
const layoutReady = ref(false)
/** 拖动时用于贴靠计算的其它窗口矩形 */
let siblingRects: DockTarget[] = []

const title = computed(() => {
  const def = getModuleDef(type)
  return def ? t(def.nameKey) : t('lab.workspace.windowTitle')
})

function isOwner(panel: PanelState): boolean {
  return panel.id === id
}

function panelDef(panel: PanelState) {
  return getModuleDef(panel.type)
}

// ---------- 窗口拖动（带贴靠） ----------
interface DragState {
  pointerId: number
  /** 指针起始的**屏幕**坐标（CSS px） */
  startScreenX: number
  startScreenY: number
  lastScreenX: number
  lastScreenY: number
  originX: number
  originY: number
  width: number
  height: number
  ready: boolean
  sentX: number
  sentY: number
  sentW: number
  sentH: number
  finalRect: DockRect | null
  raf: number
  finished: boolean
}
let drag: DragState | null = null

function dragDpr(): number {
  return window.devicePixelRatio || 1
}

/** 只在位置真的变化时下发，避免同一帧重复移动造成抖动 */
function moveSelfIfChanged(d: DragState, x: number, y: number): void {
  const dpr = dragDpr()
  const px = Math.round(x * dpr)
  const py = Math.round(y * dpr)
  if (px === d.sentX && py === d.sentY) return
  d.sentX = px
  d.sentY = py
  void getCurrentWindow()
    .setPosition(new PhysicalPosition(px, py))
    .catch(() => {})
}

function applyDragFrame(d: DragState): void {
  if (drag !== d || d.finished || !d.ready) return
  const raw: DockRect = {
    x: d.originX + (d.lastScreenX - d.startScreenX),
    y: d.originY + (d.lastScreenY - d.startScreenY),
    width: d.width,
    height: d.height,
  }
  // 合并窗口内部是固定排布的面板，不能再跟着对方改尺寸，否则面板会被拉变形
  const options = groupMode.value
    ? { ...DEFAULT_DOCK_OPTIONS, matchSize: false }
    : DEFAULT_DOCK_OPTIONS
  const docked = computeDock(raw, siblingRects, options)
  d.finalRect = docked
  if (docked.snapped) {
    const dpr = dragDpr()
    const pxW = Math.round(docked.width * dpr)
    const pxH = Math.round(docked.height * dpr)
    // 只下发尺寸变化，不回写 d.width/d.height：computeDock 每帧都基于原始窗口尺寸，
    // 回写会让贴边锚点在两侧间来回翻转，表现为拖动抖动。
    if (pxW !== d.sentW || pxH !== d.sentH) {
      d.sentW = pxW
      d.sentH = pxH
      void getCurrentWindow()
        .setSize(new PhysicalSize(pxW, pxH))
        .catch(() => {})
    }
  }
  moveSelfIfChanged(d, docked.x, docked.y)
}

function onDragMove(e: PointerEvent): void {
  const d = drag
  if (!d || e.pointerId !== d.pointerId) return
  d.lastScreenX = e.screenX
  d.lastScreenY = e.screenY
  if (d.raf) return
  d.raf = requestAnimationFrame(() => {
    if (drag !== d) return
    d.raf = 0
    applyDragFrame(d)
  })
}

function detachDragListeners(): void {
  window.removeEventListener('pointermove', onDragMove)
  window.removeEventListener('pointerup', onDragEnd)
  window.removeEventListener('pointercancel', onDragEnd)
  window.removeEventListener('blur', onWindowBlur)
}

/** 丢弃当前拖拽会话（上次 pointerup 丢失时兜底） */
function discardDrag(): void {
  const d = drag
  drag = null
  if (!d) return
  d.finished = true
  if (d.raf) cancelAnimationFrame(d.raf)
  d.raf = 0
  detachDragListeners()
}

async function initDrag(d: DragState): Promise<void> {
  const win = getCurrentWindow()
  try {
    const [pos, size] = await Promise.all([win.outerPosition(), win.outerSize()])
    if (drag !== d) return
    const dpr = dragDpr()
    d.originX = pos.x / dpr
    d.originY = pos.y / dpr
    d.width = size.width / dpr
    d.height = size.height / dpr
    d.sentX = Math.round(pos.x)
    d.sentY = Math.round(pos.y)
    const rects = await listDesktopWidgetRects()
    if (drag !== d) return
    siblingRects = rects.filter((r) => r.id !== id)
    d.ready = true
    applyDragFrame(d)
  } catch {
    if (drag !== d) return
    const rec = workspace.detachedModules.find((m) => m.id === id)
    d.originX = window.screenX || rec?.x || 0
    d.originY = window.screenY || rec?.y || 0
    d.width = rec?.width ?? 320
    d.height = rec?.height ?? 240
    siblingRects = []
    d.ready = true
    applyDragFrame(d)
  }
}

function onDragStart(e: PointerEvent): void {
  if (e.button !== 0 || !isTauriRuntime()) return
  e.preventDefault()
  discardDrag()

  const target = e.currentTarget as HTMLElement | null
  try {
    target?.setPointerCapture(e.pointerId)
  } catch {
    /* 不支持捕获时退回 window 监听 */
  }

  const rec = workspace.detachedModules.find((m) => m.id === id)
  const d: DragState = {
    pointerId: e.pointerId,
    startScreenX: e.screenX,
    startScreenY: e.screenY,
    lastScreenX: e.screenX,
    lastScreenY: e.screenY,
    originX: window.screenX || rec?.x || 0,
    originY: window.screenY || rec?.y || 0,
    width: rec?.width ?? 320,
    height: rec?.height ?? 240,
    ready: false,
    sentX: Number.NaN,
    sentY: Number.NaN,
    sentW: Number.NaN,
    sentH: Number.NaN,
    finalRect: null,
    raf: 0,
    finished: false,
  }
  drag = d
  void getCurrentWindow().setFocus().catch(() => {})
  window.addEventListener('pointermove', onDragMove)
  window.addEventListener('pointerup', onDragEnd)
  window.addEventListener('pointercancel', onDragEnd)
  window.addEventListener('blur', onWindowBlur)
  void initDrag(d)
}

function onWindowBlur(): void {
  onDragEnd()
}

function onDragEnd(): void {
  const d = drag
  if (!d) return
  drag = null
  d.finished = true
  if (d.raf) cancelAnimationFrame(d.raf)
  d.raf = 0
  detachDragListeners()
  void finalizeDrag(d)
}

/** 松手：落定最终位置，回写布局，再按最新矩形合并 / 拆窗 */
async function finalizeDrag(d: DragState): Promise<void> {
  const final = d.finalRect
  if (!d.ready || !final) return
  const win = getCurrentWindow()
  const dpr = dragDpr()
  const pw = Math.round(final.width * dpr)
  const ph = Math.round(final.height * dpr)
  if (
    Math.abs(pw - Math.round(d.width * dpr)) > 1 ||
    Math.abs(ph - Math.round(d.height * dpr)) > 1
  ) {
    try {
      await win.setSize(new PhysicalSize(pw, ph))
    } catch {
      /* 尺寸设置失败不影响位置落定 */
    }
  }
  try {
    await win.setPosition(new PhysicalPosition(Math.round(final.x * dpr), Math.round(final.y * dpr)))
  } catch {
    /* 位置设置失败时保持当前窗口位置 */
  }
  // 单组件窗口：贴靠会自动统一尺寸，面板尺寸必须跟着窗口一起更新，
  // 否则写回布局的是拖动前的旧尺寸
  if (!groupMode.value) {
    const panel = panels.value[0]
    if (panel) {
      panel.width = Math.round(final.width)
      panel.height = Math.round(final.height)
    }
  }
  await persistPanels(final.x, final.y)
  await reconcile()
}

// ---------- 布局持久化 ----------
/**
 * 把当前面板的真实屏幕矩形写回布局。
 *
 * 先与共享布局对齐：其它窗口可能在此期间新增了组件，直接用本窗口的旧清单
 * 落盘会把它们抹掉。
 */
async function persistPanels(originX: number, originY: number): Promise<void> {
  if (!isTauriRuntime() || !layoutReady.value) return
  try {
    await workspace.loadFromBackend()
    for (const p of panels.value) {
      workspace.updateDetachedGeometry(p.id, {
        x: originX + p.x,
        y: originY + p.y,
        width: p.width,
        height: p.height,
      })
    }
    workspace.flushSave()
  } catch {
    /* 读不到共享布局时保留现有布局 */
  }
}

/** 按最新布局对齐窗口（合并贴合组、关闭多余窗口） */
async function reconcile(): Promise<void> {
  try {
    await applyVisibleWidgetWindows()
  } catch (error) {
    console.error('[widget] 同步贴合窗口失败:', error)
  }
}

// ---------- 面板组成 ----------
/** 单组件模式：面板铺满整个窗口 */
async function setSingle(): Promise<void> {
  groupMode.value = false
  let w = window.innerWidth
  let h = window.innerHeight
  try {
    const size = await getCurrentWindow().outerSize()
    const dpr = dragDpr()
    w = size.width / dpr
    h = size.height / dpr
  } catch {
    /* 读不到外框时退回视口尺寸 */
  }
  panels.value = [
    { id, type, x: 0, y: 0, width: Math.round(w), height: Math.round(h) },
  ]
}

/**
 * 依据共享布局重算本窗口该渲染哪些面板。
 *
 * 只有组长窗口需要渲染整组；别的窗口即使意外存在也只显示自己（随后会被对齐逻辑关闭）。
 */
async function refreshPanels(): Promise<void> {
  if (!isTauriRuntime() || !id) {
    await setSingle()
    return
  }
  const visible = workspace.detachedModules.filter((m) => m.visible !== false)
  const mine = groupOf(computeWidgetGroups(visible), id)
  if (mine && mine.members.length > 1 && mine.leader === id) {
    const rawMembers = mine.members
      .map((mid) => visible.find((m) => m.id === mid))
      .filter((m): m is NonNullable<typeof m> => Boolean(m))
    const members = normalizeGroupRects(rawMembers)
    if (members.length > 1) {
      const minX = Math.min(...members.map((m) => m.x))
      const minY = Math.min(...members.map((m) => m.y))
      groupMode.value = true
      panels.value = members.map((m) => ({
        id: m.id,
        type: m.type,
        x: Math.round(m.x - minX),
        y: Math.round(m.y - minY),
        width: Math.round(m.width),
        height: Math.round(m.height),
      }))
      // 合并窗口的 WebView 尺寸变化后，画布类组件需要重新同步 backing store
      void nextTick(() => window.dispatchEvent(new Event('resize')))
      return
    }
  }
  await setSingle()
}

// ---------- 面板缩放 ----------
interface PanelResizeState {
  pointerId: number
  panelId: string
  startX: number
  startY: number
  w: number
  h: number
  raf: number
}
let panelResize: PanelResizeState | null = null

interface WindowResizeState {
  pointerId: number
  startX: number
  startY: number
  w: number
  h: number
  nextW: number
  nextH: number
  raf: number
}
let windowResize: WindowResizeState | null = null

function onResizeStart(e: PointerEvent, panel: PanelState): void {
  if (e.button !== 0 || !isTauriRuntime()) return
  e.stopPropagation()
  if (groupMode.value) startPanelResize(e, panel)
  else startWindowResize(e)
}

function startPanelResize(e: PointerEvent, panel: PanelState): void {
  if (panelResize) return
  panelResize = {
    pointerId: e.pointerId,
    panelId: panel.id,
    startX: e.clientX,
    startY: e.clientY,
    w: panel.width,
    h: panel.height,
    raf: 0,
  }
  window.addEventListener('pointermove', onPanelResizeMove)
  window.addEventListener('pointerup', onPanelResizeEnd)
  window.addEventListener('pointercancel', onPanelResizeEnd)
}

/** 按模块注册表取最小尺寸，避免播放控制这类小组件被硬编码 160px 高度撑大 */
function minSizeFor(panel: { type: ModuleType }): { width: number; height: number } {
  const def = getModuleDef(panel.type)
  return {
    width: Math.max(180, def?.minSize.width ?? 220),
    height: Math.max(88, def?.minSize.height ?? 160),
  }
}

function onPanelResizeMove(e: PointerEvent): void {
  const r = panelResize
  if (!r || e.pointerId !== r.pointerId) return
  const panel = panels.value.find((p) => p.id === r.panelId)
  if (!panel) return
  const min = minSizeFor(panel)
  panel.width = Math.max(min.width, Math.round(r.w + (e.clientX - r.startX)))
  panel.height = Math.max(min.height, Math.round(r.h + (e.clientY - r.startY)))
  if (r.raf) return
  r.raf = requestAnimationFrame(() => {
    r.raf = 0
    // 面板超出当前窗口时把窗口撑大（只向右下扩，不动窗口原点）
    const needW = Math.max(...panels.value.map((p) => p.x + p.width))
    const needH = Math.max(...panels.value.map((p) => p.y + p.height))
    const dpr = dragDpr()
    void getCurrentWindow()
      .setSize(
        new PhysicalSize(Math.round(needW * dpr), Math.round(needH * dpr)),
      )
      .catch(() => {})
  })
}

function onPanelResizeEnd(): void {
  if (!panelResize) return
  if (panelResize.raf) cancelAnimationFrame(panelResize.raf)
  panelResize = null
  window.removeEventListener('pointermove', onPanelResizeMove)
  window.removeEventListener('pointerup', onPanelResizeEnd)
  window.removeEventListener('pointercancel', onPanelResizeEnd)
  void finishResize()
}

function startWindowResize(e: PointerEvent): void {
  if (windowResize) return
  void getCurrentWindow()
    .outerSize()
    .then((size) => {
      windowResize = {
        pointerId: e.pointerId,
        startX: e.clientX,
        startY: e.clientY,
        w: size.width,
        h: size.height,
        nextW: size.width,
        nextH: size.height,
        raf: 0,
      }
      window.addEventListener('pointermove', onWindowResizeMove)
      window.addEventListener('pointerup', onWindowResizeEnd)
      window.addEventListener('pointercancel', onWindowResizeEnd)
    })
    .catch(() => {})
}

function onWindowResizeMove(e: PointerEvent): void {
  const r = windowResize
  if (!r || e.pointerId !== r.pointerId) return
  const dpr = dragDpr()
  r.nextW = r.w + (e.clientX - r.startX) * dpr
  r.nextH = r.h + (e.clientY - r.startY) * dpr
  if (r.raf) return
  r.raf = requestAnimationFrame(() => {
    const current = windowResize
    if (!current) return
    current.raf = 0
    const min = minSizeFor(panels.value[0] ?? { type: 'now-playing' })
    void getCurrentWindow()
      .setSize(
        new PhysicalSize(
          Math.max(min.width, Math.round(current.nextW)),
          Math.max(min.height, Math.round(current.nextH)),
        ),
      )
      .catch(() => {})
  })
}

function onWindowResizeEnd(): void {
  if (!windowResize) return
  if (windowResize.raf) cancelAnimationFrame(windowResize.raf)
  windowResize = null
  window.removeEventListener('pointermove', onWindowResizeMove)
  window.removeEventListener('pointerup', onWindowResizeEnd)
  window.removeEventListener('pointercancel', onWindowResizeEnd)
  void finishResize()
}

/** 缩放结束：回写真实矩形并重新对齐窗口 */
async function finishResize(): Promise<void> {
  let originX = window.screenX || 0
  let originY = window.screenY || 0
  try {
    const pos = await getCurrentWindow().outerPosition()
    const dpr = dragDpr()
    originX = pos.x / dpr
    originY = pos.y / dpr
  } catch {
    /* 读不到位置时退回 screenX/Y */
  }
  if (!groupMode.value) {
    // 单组件窗口：面板铺满窗口，尺寸以窗口为准
    const size = await getCurrentWindow().outerSize().catch(() => null)
    if (size) {
      const dpr = dragDpr()
      const p = panels.value[0]
      if (p) {
        p.width = Math.round(size.width / dpr)
        p.height = Math.round(size.height / dpr)
      }
    }
  }
  await persistPanels(originX, originY)
  await reconcile()
}

// ---------- 动作 ----------
/** 隐藏本面板对应的模块：记录保留，可从管理器重新显示 */
async function onHidePanel(panel: PanelState): Promise<void> {
  if (busy.value) return
  busy.value = true
  try {
    await workspace.loadFromBackend().catch(() => {})
    workspace.setModuleVisible(panel.id, false)
    workspace.flushSave()
    await reconcile()
  } catch (error) {
    console.error('[widget] 隐藏组件失败:', error)
  } finally {
    busy.value = false
  }
}

/** 把面板从贴合组里拆出成独立窗口（挪到组外侧，避免立刻又贴回去） */
async function onPopOut(panel: PanelState): Promise<void> {
  if (busy.value) return
  busy.value = true
  try {
    const win = getCurrentWindow()
    const [pos, size] = await Promise.all([win.outerPosition(), win.outerSize()])
    const dpr = dragDpr()
    const ox = pos.x / dpr
    const oy = pos.y / dpr
    const sw = size.width / dpr
    const sh = size.height / dpr
    const gap = 24
    let nx = ox + sw + gap
    let ny = oy + panel.y
    const availW = window.screen.availWidth || window.screen.width
    const availH = window.screen.availHeight || window.screen.height
    if (nx + panel.width > availW) {
      nx = ox
      ny = oy + sh + gap
    }
    if (ny + panel.height > availH) {
      ny = Math.max(0, availH - panel.height - gap)
    }
    await workspace.loadFromBackend().catch(() => {})
    workspace.updateDetachedGeometry(panel.id, { x: nx, y: ny })
    workspace.flushSave()
    await reconcile()
  } catch (error) {
    console.error('[widget] 拆出组件失败:', error)
  } finally {
    busy.value = false
  }
}

/** 一键恢复原界面：隐藏所有组件 + 关闭工作台，回到主窗口 */
async function onRestoreClassic(): Promise<void> {
  if (busy.value) return
  busy.value = true
  workspace.setAllModulesVisible(false)
  workspace.flushSave()
  try {
    await restoreClassicUI()
  } catch (error) {
    console.error('[widget] 恢复原界面失败:', error)
  } finally {
    busy.value = false
  }
}

/** 屏幕分辨率变化或副屏拔除后，把跑出可视区的窗口拉回屏幕内 */
function ensureOnScreen(): void {
  if (!isTauriRuntime()) return
  const win = getCurrentWindow()
  void Promise.all([win.outerPosition(), win.outerSize()])
    .then(([pos, size]) => {
      const dpr = window.devicePixelRatio || 1
      const screenInfo = screen as unknown as {
        availLeft?: number
        availTop?: number
        availWidth: number
        availHeight: number
      }
      const left = screenInfo.availLeft || 0
      const top = screenInfo.availTop || 0
      const sw = screenInfo.availWidth || window.screen.width
      const sh = screenInfo.availHeight || window.screen.height
      const x = pos.x / dpr
      const y = pos.y / dpr
      const w = size.width / dpr
      const h = size.height / dpr
      if (x + w < left + 40 || x > left + sw - 40 || y + h < top + 40 || y > top + sh - 40) {
        void win
          .setPosition(
            new PhysicalPosition(
              Math.round((left + 40) * dpr),
              Math.round((top + 40) * dpr),
            ),
          )
          .catch(() => {})
      }
    })
    .catch(() => {})
}

onMounted(() => {
  ensureOnScreen()
  void getCurrentWindow().setFocus().catch(() => {})
  void workspace
    .loadFromBackend()
    .catch(() => {})
    .then(() => refreshPanels())
    .catch(() => {})
    .finally(() => {
      layoutReady.value = true
    })
  void usePlayerStore()
    .init({ skipBackendInit: true })
    .catch((error) => console.error('[widget] player store 初始化失败:', error))
  void useLibraryStore()
    .refresh()
    .catch((error) => console.error('[widget] library store 初始化失败:', error))
  if (isTauriRuntime()) {
    // 合并 / 拆出 / 隐藏后，其它窗口会广播重分组：重新读取布局并重算面板
    void listen('workspace://widget-regroup', () => {
      void workspace
        .loadFromBackend()
        .catch(() => {})
        .then(() => refreshPanels())
        .catch(() => {})
    }).catch((error) => console.error('[widget] 监听重分组失败:', error))
  }
})

onBeforeUnmount(() => {
  detachDragListeners()
  window.removeEventListener('pointermove', onPanelResizeMove)
  window.removeEventListener('pointerup', onPanelResizeEnd)
  window.removeEventListener('pointercancel', onPanelResizeEnd)
  window.removeEventListener('pointermove', onWindowResizeMove)
  window.removeEventListener('pointerup', onWindowResizeEnd)
  window.removeEventListener('pointercancel', onWindowResizeEnd)
  if (drag?.raf) cancelAnimationFrame(drag.raf)
  if (panelResize?.raf) cancelAnimationFrame(panelResize.raf)
  if (windowResize?.raf) cancelAnimationFrame(windowResize.raf)
  drag = null
  panelResize = null
  windowResize = null
})
</script>

<template>
  <div class="widget" :class="{ 'widget--group': groupMode }">
    <section
      v-for="panel in panels"
      :key="panel.id"
      class="panel"
      :class="{ 'panel--fill': !groupMode }"
      @contextmenu.prevent="openAddMenu($event, panel.id)"
      :style="
        groupMode
          ? {
              left: panel.x + 'px',
              top: panel.y + 'px',
              width: panel.width + 'px',
              height: panel.height + 'px',
            }
          : undefined
      "
    >
      <header class="panel__bar">
        <div
          class="panel__drag"
          @pointerdown="onDragStart"
          @dblclick="windowService.toggleMaximize()"
        >
          <button
            v-if="settingsOpen[panel.id]"
            type="button"
            class="panel__back"
            :aria-label="t('lab.workspace.widgetSettings.back')"
            :title="t('lab.workspace.widgetSettings.back')"
            @pointerdown.stop
            @click.stop="settingsOpen[panel.id] = false"
          >
            <Icon name="chevron-left" :size="13" />
          </button>
          <Icon v-else-if="panelDef(panel)" :name="panelDef(panel)!.icon" :size="14" />
          <span class="panel__title">
            {{
              settingsOpen[panel.id]
                ? t('lab.workspace.widgetSettings.title')
                : panelDef(panel)
                  ? t(panelDef(panel)!.nameKey)
                  : title
            }}
          </span>
          <span v-if="isOwner(panel) && !settingsOpen[panel.id]" class="panel__badge">
            {{ t('lab.workspace.desktopWidget') }}
          </span>
        </div>
        <div class="panel__actions">
          <template v-if="!settingsOpen[panel.id]">
            <button
              class="panel__action"
              :aria-label="t('lab.workspace.widgetSettings.title')"
              :title="t('lab.workspace.widgetSettings.title')"
              @click="settingsOpen[panel.id] = true"
            >
              <Icon name="settings" :size="13" />
            </button>
            <button
              v-if="groupMode"
              class="panel__action"
              :aria-label="t('lab.workspace.widgetSettings.popOut')"
              :title="t('lab.workspace.widgetSettings.popOut')"
              @click="onPopOut(panel)"
            >
              <Icon name="external-link" :size="13" />
            </button>
            <button
              v-if="isOwner(panel)"
              class="panel__action"
              :disabled="busy"
              :aria-label="t('lab.workspace.returnToClassic')"
              :title="t('lab.workspace.returnToClassicHint')"
              @click="onRestoreClassic"
            >
              <Icon name="grid" :size="13" />
            </button>
            <button
              v-if="isOwner(panel)"
              class="panel__action"
              :aria-label="t('player.minimize')"
              :title="t('player.minimize')"
              @click="windowService.minimize()"
            >
              <Icon name="minus" :size="13" />
            </button>
          </template>
          <button
            class="panel__action panel__action--close"
            :aria-label="t('lab.workspace.hide')"
            :title="t('lab.workspace.hide')"
            @click="onHidePanel(panel)"
          >
            <Icon name="x" :size="13" />
          </button>
        </div>
      </header>

      <div class="panel__body">
        <WidgetSettings v-if="settingsOpen[panel.id]" />
        <component :is="CONTENT_COMPONENTS[panel.type]" v-else />
      </div>

      <div
        class="panel__resize"
        aria-hidden="true"
        @pointerdown="(e) => onResizeStart(e, panel)"
      />
    </section>

    <!-- 任意组件上右键：添加新组件，无需独立工作台管理器 -->
    <div
      v-if="addMenu"
      class="add-menu"
      :style="{ left: `${addMenu.x}px`, top: `${addMenu.y}px` }"
      @pointerleave="closeAddMenu"
    >
      <div class="add-menu__title">{{ t('lab.workspace.availableModules') }}</div>
      <button
        v-for="def in MODULE_DEFS"
        :key="def.type"
        type="button"
        class="add-menu__item"
        @click="addModuleFromMenu(def.type)"
      >
        <Icon :name="def.icon" :size="14" />
        <span>{{ t(def.nameKey) }}</span>
      </button>
    </div>
  </div>
</template>

<style scoped>
.widget {
  position: relative;
  width: 100%;
  height: 100%;
  overflow: hidden;
}

.panel {
  position: absolute;
  display: flex;
  flex-direction: column;
  box-sizing: border-box;
  background: var(--color-bg-surface, rgba(26, 29, 36, 0.98));
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.12));
  border-radius: var(--radius-md, 10px);
  overflow: hidden;
}
/* 单组件：面板铺满窗口 */
.panel--fill {
  inset: 0;
}
/* 合并窗口：面板拼成整体，边缘直角、用边框区分彼此 */
.widget--group .panel {
  border-radius: 0;
}

.panel__bar {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 32px;
  min-height: 32px;
  padding-left: 10px;
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.04));
  border-bottom: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.08));
  user-select: none;
}
.panel__drag {
  flex: 1;
  min-width: 0;
  height: 100%;
  display: flex;
  align-items: center;
  gap: 6px;
  cursor: grab;
  touch-action: none;
  color: var(--color-text-secondary, #9aa4b2);
}
.panel__drag:active {
  cursor: grabbing;
}
.panel__back {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 18px;
  height: 18px;
  padding: 0;
  border: none;
  border-radius: 4px;
  background: transparent;
  color: inherit;
  cursor: pointer;
}
.panel__back:hover {
  color: var(--color-text-primary, #fff);
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.08));
}
.panel__title {
  font-size: 11px;
  font-weight: 600;
  color: var(--color-text-primary, #fff);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.panel__badge {
  flex-shrink: 0;
  font-size: 9px;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.15));
  color: var(--color-brand, #7a95ff);
}

.panel__actions {
  display: flex;
  align-items: center;
  align-self: stretch;
}
.panel__action {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 4px;
  min-width: 30px;
  height: 100%;
  padding: 0 8px;
  border: none;
  background: transparent;
  color: var(--color-text-secondary, #9aa4b2);
  font-size: 10px;
  cursor: pointer;
  transition: background 0.12s, color 0.12s;
}
.panel__action:hover:not(:disabled) {
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.08));
  color: var(--color-text-primary, #fff);
}
.panel__action:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.panel__action--close:hover:not(:disabled) {
  background: var(--color-danger, #f87171);
  color: #fff;
}

.panel__body {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 10px;
}

.panel__resize {
  position: absolute;
  right: 0;
  bottom: 0;
  width: 16px;
  height: 16px;
  z-index: var(--z-panel, 20);
  cursor: nwse-resize;
  touch-action: none;
}

.add-menu {
  position: fixed;
  /* 组件窗口自带的右键「添加组件」菜单：与主窗口同一层语义（全局浮层）。
     组件是独立窗口，这个 z-index 只在本窗口内生效，不会盖住主窗口界面。 */
  z-index: var(--z-dropdown, 100);
  min-width: 180px;
  max-height: 70vh;
  overflow-y: auto;
  padding: 6px;
  border: 1px solid var(--color-border-subtle, rgba(255,255,255,0.12));
  border-radius: var(--radius-md, 10px);
  background: var(--color-bg-elevated, rgba(26, 29, 36, 0.98));
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.35);
}
.add-menu__title {
  padding: 4px 8px 6px;
  font-size: 11px;
  color: var(--color-text-tertiary);
}
.add-menu__item {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  padding: 7px 8px;
  border: 0;
  border-radius: 6px;
  color: var(--color-text-primary);
  background: transparent;
  cursor: pointer;
  text-align: left;
}
.add-menu__item:hover {
  background: var(--color-bg-hover, rgba(255,255,255,0.08));
}
</style>
