<script setup lang="ts">
/**
 * 模块管理器（取代原模块化工作台画布）
 *
 * 所有模块都是独立桌面悬浮窗：这里不再布局任何嵌套区块，只负责
 * 添加、显示/隐藏、自动排列和移除悬浮窗。拖拽模块库条目时由全屏
 * 透明投放层接管，松手位置就是悬浮窗在桌面上的位置。
 */
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { getCurrentWindow } from '@tauri-apps/api/window'

import { useWorkspace } from './useWorkspace'
import { MODULE_DEFS, getModuleDef } from './registry'
import Icon from '../../components/common/Icon.vue'
import { t } from '../../i18n'
import type { DetachedModule, ModuleType } from './types'
import {
  canOpenWorkspaceWindow,
  closeDropOverlay,
  openDropOverlay,
  showDesktopWidget,
} from '../../services/workspaceWindow'
import { computeUniformLayout } from './docking'
import { applyVisibleWidgetWindows, resolveGroupWindowFor } from './windowLayout'

const workspace = useWorkspace()
const busyId = ref<string | null>(null)
/** 最近一次悬浮窗操作失败的原因：直接显示在管理器里，避免「清单显示中但桌面没有」的盲区 */
const lastError = ref<string | null>(null)
let suppressClickAfterDesktopDrop = false
let fallbackClose: (() => void) | null = null

/** 把 invoke 抛出的错误转成可展示的短文案 */
function errorText(error: unknown): string {
  if (error && typeof error === 'object') {
    const e = error as { message?: string }
    if (typeof e.message === 'string' && e.message) return e.message
  }
  if (error instanceof Error) return error.message
  return String(error)
}

function clearFallbackClose(): void {
  if (!fallbackClose) return
  window.removeEventListener('pointerup', fallbackClose)
  fallbackClose = null
}

/** DetachedModule 的 type 字段映射到后端命令要求的 moduleType */
function toWidgetPayload(d: DetachedModule) {
  return {
    id: d.id,
    moduleType: d.type,
    x: d.x,
    y: d.y,
    width: d.width,
    height: d.height,
  }
}

function makeId(type: ModuleType): string {
  return `${type}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`
}

/** 当前屏幕工作区（逻辑像素，含多屏偏移） */
function screenWorkArea(): { left: number; top: number; width: number; height: number } {
  const info = screen as unknown as {
    availLeft?: number
    availTop?: number
    availWidth: number
    availHeight: number
  }
  return {
    left: info.availLeft ?? 0,
    top: info.availTop ?? 0,
    width: info.availWidth || window.screen.width || 1920,
    height: info.availHeight || window.screen.height || 1080,
  }
}

/** 管理器窗口自身矩形（逻辑像素）：新悬浮窗默认排在它下面，避免一创建就被工作台盖住 */
const managerRect = ref<{ x: number; y: number; width: number; height: number } | null>(null)

async function loadManagerRect(): Promise<void> {
  if (!canOpenWorkspaceWindow()) return
  try {
    const win = getCurrentWindow()
    const dpr = window.devicePixelRatio || 1
    const [pos, size] = await Promise.all([win.outerPosition(), win.outerSize()])
    managerRect.value = {
      x: pos.x / dpr,
      y: pos.y / dpr,
      width: size.width / dpr,
      height: size.height / dpr,
    }
  } catch {
    /* 读不到窗口位置就退回网格落点 */
  }
}

/** 新悬浮窗的默认落点：先排在管理器下方，放不下再退回屏幕左上角网格 */
function cascadePosition(index: number): { x: number; y: number } {
  const area = screenWorkArea()
  const gap = 24
  const margin = 24
  const rowHeight = 300
  const columns = Math.max(1, Math.min(4, Math.floor((area.width - margin * 2 + gap) / 380)))
  let originY = area.top + margin
  const rect = managerRect.value
  if (rect) {
    const below = rect.y + rect.height + gap
    if (below + rowHeight <= area.top + area.height - margin) originY = below
  }
  return {
    x: area.left + margin + (index % columns) * 360,
    y: originY + Math.floor(index / columns) * rowHeight,
  }
}

/** 添加模块：桌面直接创建悬浮窗；浏览器/Android 只登记清单并提示不可用 */
async function addModule(type: ModuleType): Promise<void> {
  const def = getModuleDef(type)
  if (!def) return
  // 落点依赖管理器窗口当前位置，先刷新一次再算坐标
  await loadManagerRect()
  const pos = cascadePosition(workspace.detachedModules.length)
  const d: DetachedModule = {
    id: makeId(type),
    type,
    x: pos.x,
    y: pos.y,
    width: def.defaultSize.width,
    height: def.defaultSize.height,
    zIndex: 10 + workspace.detachedModules.length,
    visible: canOpenWorkspaceWindow(),
  }
  workspace.addDetachedModule(d)
  workspace.flushSave()
  if (canOpenWorkspaceWindow()) {
    busyId.value = d.id
    try {
      await showDesktopWidget(toWidgetPayload(d))
      lastError.value = null
    } catch (error) {
      // 创建失败时必须回滚显隐状态，否则清单会显示「显示中」而桌面根本没有窗口
      workspace.setModuleVisible(d.id, false)
      lastError.value = t('lab.workspace.widgetFailed', { message: errorText(error) })
      console.error('[workspace] 创建悬浮窗失败:', error)
    } finally {
      workspace.flushSave()
      busyId.value = null
    }
  }
}

function onAddClick(type: ModuleType): void {
  if (suppressClickAfterDesktopDrop) return
  void addModule(type)
}

/**
 * 从模块库拖出：位移超过阈值才打开全屏投放层；纯点击保留给 @click 走级联添加。
 * 旧实现在 pointerdown 就开投放层并抑制 click，导致桌面端「点一下添加」完全失效。
 */
function onModulePointerDown(e: PointerEvent, type: ModuleType): void {
  if (e.button !== 0 || !canOpenWorkspaceWindow()) return
  const rect = (e.currentTarget as HTMLElement).getBoundingClientRect()
  const startX = e.clientX
  const startY = e.clientY

  const detachGesture = (): void => {
    window.removeEventListener('pointermove', onGestureMove)
    window.removeEventListener('pointerup', onGestureUp)
    window.removeEventListener('pointercancel', onGestureUp)
  }
  const onGestureUp = (): void => {
    // 纯点击：不打开投放层，也不抑制随后的 click，让 onAddClick 正常添加
    detachGesture()
  }
  const onGestureMove = (ev: PointerEvent): void => {
    if (ev.pointerId !== e.pointerId) return
    if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < 5) return
    detachGesture()
    void beginDesktopDrop(e, type, rect)
  }
  window.addEventListener('pointermove', onGestureMove)
  window.addEventListener('pointerup', onGestureUp, { once: true })
  window.addEventListener('pointercancel', onGestureUp, { once: true })
}

/** 真正进入投放拖拽：置顶全屏层 + 兜底关窗，避免透明层残留吞掉桌面点击 */
async function beginDesktopDrop(
  e: PointerEvent,
  type: ModuleType,
  rect: DOMRect,
): Promise<void> {
  e.preventDefault()
  suppressClickAfterDesktopDrop = true
  setTimeout(() => {
    suppressClickAfterDesktopDrop = false
  }, 400)

  clearFallbackClose()
  let closed = false
  const close = (): void => {
    if (closed) return
    closed = true
    clearFallbackClose()
    void closeDropOverlay().catch(() => {})
  }
  fallbackClose = close
  window.addEventListener('pointerup', close, { once: true })
  // 原兜底只解绑不关窗：pointerup 被投放层抢走时，透明置顶层会永久残留。
  setTimeout(() => {
    clearFallbackClose()
    close()
  }, 800)

  const dpr = window.devicePixelRatio || 1
  let originX = window.screenX || 0
  let originY = window.screenY || 0
  try {
    const pos = await getCurrentWindow().outerPosition()
    originX = pos.x / dpr
    originY = pos.y / dpr
  } catch {
    /* 退回 screenX/Y */
  }
  void openDropOverlay({
    moduleType: type,
    offsetX: Math.min(e.clientX - rect.left, 120),
    offsetY: Math.min(e.clientY - rect.top, 24),
    screenX: originX + e.clientX,
    screenY: originY + e.clientY,
  })
    .then(() => {
      // 开窗比 800ms 兜底慢：刚建好就关掉，绝不留一个透明置顶层
      if (closed) void closeDropOverlay().catch(() => {})
    })
    .catch((error) => console.error('[workspace] 打开投放层失败:', error))
}

/**
 * 切换一个模块的显示状态。
 *
 * 贴合后的多个模块共用一个窗口，所以不能简单「关掉这一个窗口」——
 * 改显隐后统一按布局对齐窗口（合并组会重建 / 关闭组长窗口）。
 */
async function toggleWidget(d: DetachedModule): Promise<void> {
  if (busyId.value) return
  busyId.value = d.id
  const makeVisible = d.visible === false
  try {
    workspace.setModuleVisible(d.id, makeVisible)
    workspace.flushSave()
    await applyVisibleWidgetWindows()
    lastError.value = null
  } catch (error) {
    // 失败时回滚显隐，避免清单状态与桌面实际情况脱节
    workspace.setModuleVisible(d.id, !makeVisible)
    workspace.flushSave()
    lastError.value = t('lab.workspace.widgetFailed', { message: errorText(error) })
    console.error('[workspace] 切换悬浮窗失败:', error)
  } finally {
    busyId.value = null
  }
}

/** 把悬浮窗拉到前台：窗口已存在时后端只做 show + focus，可用于找回被遮挡的窗口 */
async function focusWidget(d: DetachedModule): Promise<void> {
  if (busyId.value) return
  busyId.value = d.id
  try {
    // 贴合组共用一个窗口：把组长窗口拉到前台，而不是给成员再开一个窗口
    await workspace.loadFromBackend().catch(() => {})
    const spec = resolveGroupWindowFor(d.id) ?? toWidgetPayload(d)
    await showDesktopWidget(spec)
    workspace.setModuleVisible(d.id, true)
    workspace.flushSave()
    lastError.value = null
  } catch (error) {
    lastError.value = t('lab.workspace.widgetFailed', { message: errorText(error) })
    console.error('[workspace] 定位悬浮窗失败:', error)
  } finally {
    busyId.value = null
  }
}

async function showAll(): Promise<void> {
  for (const d of workspace.detachedModules) workspace.setModuleVisible(d.id, true)
  workspace.flushSave()
  try {
    await applyVisibleWidgetWindows()
    lastError.value = null
  } catch (error) {
    lastError.value = t('lab.workspace.widgetFailed', { message: errorText(error) })
    console.error('[workspace] 显示悬浮窗失败:', error)
  }
}

async function hideAll(): Promise<void> {
  workspace.setAllModulesVisible(false)
  workspace.flushSave()
  try {
    await applyVisibleWidgetWindows()
  } catch (error) {
    console.error('[workspace] 隐藏悬浮窗失败:', error)
  }
}

/**
 * 贴合排列：所有悬浮窗统一尺寸后整齐平铺。
 *
 * 统一尺寸取全体最大值，保证每个组件的框一样大；排列完成后由后端重新
 * 判定贴合分组，贴在一起的一组只保留一个顶部菜单。
 */
async function tileWidgets(): Promise<void> {
  const items = workspace.detachedModules.map((d) => ({
    id: d.id,
    x: d.x,
    y: d.y,
    width: d.width,
    height: d.height,
  }))
  if (items.length === 0) return
  const area = screenWorkArea()
  // 0 缝平铺：排列完成后相邻窗口贴边，后端会判定为同一贴合组
  const gap = 0
  const margin = 24
  const unitWidth = Math.max(...items.map((i) => i.width))
  const columns = Math.max(
    1,
    Math.min(4, Math.floor((area.width - margin * 2 + gap) / (unitWidth + gap))),
  )
  let originY = area.top + margin
  const rect = managerRect.value
  if (rect) {
    const below = rect.y + rect.height + gap
    if (below + 260 <= area.top + area.height - margin) originY = below
  }
  const layout = computeUniformLayout(items, {
    gap,
    columns,
    originX: area.left + margin,
    originY,
    matchSize: true,
  })
  try {
    workspace.updateModulePositions(layout)
    workspace.flushSave()
    // 排列后相邻组件贴边：统一按布局对齐窗口（贴在一起的一组会合并成一个窗口）
    await applyVisibleWidgetWindows()
  } catch (error) {
    console.error('[workspace] 贴合排列失败:', error)
  }
}

async function removeWidget(d: DetachedModule): Promise<void> {
  workspace.removeModule(d.id)
  workspace.flushSave()
  try {
    await applyVisibleWidgetWindows()
  } catch (error) {
    console.error('[workspace] 移除组件窗口失败:', error)
  }
}

function moduleName(d: DetachedModule): string {
  const def = getModuleDef(d.type)
  return def ? t(def.nameKey) : d.type
}

onMounted(() => {
  void loadManagerRect()
})

onBeforeUnmount(() => {
  clearFallbackClose()
})
</script>

<template>
  <div class="manager">
    <header class="manager__head">
      <div class="manager__intro">
        <h1>{{ t('lab.workspace.title') }}</h1>
        <p>{{ t('lab.workspace.managerHint') }}</p>
        <p class="manager__intro-hint">{{ t('lab.workspace.dockHint') }}</p>
      </div>
      <div class="manager__actions">
        <button type="button" @click="showAll">{{ t('lab.workspace.showAll') }}</button>
        <button type="button" @click="hideAll">{{ t('lab.workspace.hideAll') }}</button>
        <button type="button" @click="tileWidgets">{{ t('lab.workspace.tileWidgets') }}</button>
      </div>
    </header>

    <p v-if="lastError" class="manager__error" role="alert">
      <span class="manager__error-text">{{ lastError }}</span>
      <button type="button" @click="lastError = null">{{ t('lab.workspace.dismissError') }}</button>
    </p>

    <p v-if="!canOpenWorkspaceWindow()" class="manager__fallback">
      {{ t('lab.workspace.browserManagerHint') }}
    </p>

    <section class="manager__section">
      <h2>{{ t('lab.workspace.availableModules') }}</h2>
      <div class="manager__grid">
        <div
          v-for="def in MODULE_DEFS"
          :key="def.type"
          class="module-tile"
          role="button"
          tabindex="0"
          :title="t(def.descKey)"
          @pointerdown="onModulePointerDown($event, def.type)"
          @click="onAddClick(def.type)"
          @keydown.enter.prevent="onAddClick(def.type)"
        >
          <span class="module-tile__icon"><Icon :name="def.icon" :size="18" /></span>
          <span class="module-tile__meta">
            <strong>{{ t(def.nameKey) }}</strong>
            <small>{{ t(def.descKey) }}</small>
          </span>
          <span class="module-tile__add"><Icon name="plus" :size="14" /></span>
        </div>
      </div>
      <p class="manager__tip">{{ t('lab.workspace.desktopDropHint') }}</p>
    </section>

    <section class="manager__section">
      <h2>{{ t('lab.workspace.activeModules') }} ({{ workspace.detachedModules.length }})</h2>
      <p v-if="workspace.isEmpty" class="manager__empty">{{ t('lab.workspace.emptyHint') }}</p>
      <div v-for="d in workspace.detachedModules" :key="d.id" class="widget-row">
        <Icon :name="getModuleDef(d.type)?.icon || 'grid'" :size="16" />
        <span class="widget-row__name">{{ moduleName(d) }}</span>
        <span
          class="widget-row__status"
          :class="{ 'widget-row__status--hidden': d.visible === false }"
        >
          {{ t(d.visible === false ? 'lab.workspace.hiddenStatus' : 'lab.workspace.visibleStatus') }}
        </span>
        <button type="button" :disabled="busyId === d.id" @click="toggleWidget(d)">
          {{ t(d.visible === false ? 'lab.workspace.showWidget' : 'lab.workspace.hideWidget') }}
        </button>
        <button type="button" :disabled="busyId === d.id" @click="focusWidget(d)">
          {{ t('lab.workspace.bringToFront') }}
        </button>
        <button type="button" class="widget-row__remove" @click="removeWidget(d)">
          {{ t('lab.workspace.removeModule') }}
        </button>
      </div>
    </section>
  </div>
</template>

<style scoped>
.manager {
  display: flex;
  flex-direction: column;
  gap: 18px;
  height: 100%;
  overflow: auto;
  padding: 4px;
  color: var(--color-text-primary, #fff);
}
.manager__head {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}
.manager__intro h1 {
  margin: 0 0 6px;
  font-size: 16px;
}
.manager__intro p {
  margin: 0;
  font-size: 12px;
  color: var(--color-text-secondary, #9aa4b2);
}
.manager__intro-hint {
  margin: 4px 0 0;
  font-size: 11px;
  color: var(--color-text-tertiary, #6b7280);
}
.manager__actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.manager__actions button,
.widget-row button {
  padding: 6px 12px;
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.12));
  border-radius: 8px;
  background: var(--color-bg-surface, rgba(26, 29, 36, 0.8));
  color: var(--color-text-secondary, #9aa4b2);
  font-size: 12px;
  cursor: pointer;
}
.manager__actions button:hover,
.widget-row button:hover:not(:disabled) {
  border-color: var(--color-brand, #7a95ff);
  color: var(--color-brand, #7a95ff);
}
.widget-row button:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.manager__fallback,
.manager__tip {
  margin: 0;
  font-size: 11px;
  color: var(--color-text-tertiary, #6b7280);
}
.manager__error {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin: 0;
  padding: 8px 12px;
  border: 1px solid var(--color-danger, #f87171);
  border-radius: 10px;
  background: rgba(248, 113, 113, 0.12);
  color: var(--color-danger, #f87171);
  font-size: 11px;
}
.manager__error-text {
  flex: 1;
  min-width: 0;
  word-break: break-word;
}
.manager__error button {
  flex-shrink: 0;
  padding: 3px 10px;
  border: 1px solid currentColor;
  border-radius: 6px;
  background: transparent;
  color: inherit;
  font-size: 11px;
  cursor: pointer;
}
.manager__section {
  padding: 14px;
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.08));
  border-radius: 12px;
  background: var(--color-bg-surface, rgba(26, 29, 36, 0.5));
}
.manager__section h2 {
  margin: 0 0 12px;
  font-size: 12px;
  letter-spacing: 0.04em;
  color: var(--color-text-secondary, #9aa4b2);
}
.manager__grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
  gap: 10px;
}
.module-tile {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px;
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.1));
  border-radius: 10px;
  cursor: grab;
  user-select: none;
}
.module-tile:hover,
.module-tile:focus-visible {
  border-color: var(--color-brand, #7a95ff);
  outline: none;
}
.module-tile__icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 34px;
  height: 34px;
  border-radius: 8px;
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.12));
  color: var(--color-brand, #7a95ff);
}
.module-tile__meta {
  display: flex;
  flex: 1;
  min-width: 0;
  flex-direction: column;
  gap: 2px;
}
.module-tile__meta strong {
  font-size: 12px;
}
.module-tile__meta small {
  font-size: 10px;
  color: var(--color-text-tertiary, #6b7280);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.module-tile__add {
  color: var(--color-text-tertiary, #6b7280);
}
.manager__empty {
  margin: 0;
  font-size: 12px;
  color: var(--color-text-tertiary, #6b7280);
}
.widget-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 0;
  border-top: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.06));
  font-size: 12px;
}
.widget-row__name {
  flex: 1;
  min-width: 0;
}
.widget-row__status {
  padding: 2px 8px;
  border-radius: 999px;
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.14));
  color: var(--color-brand, #7a95ff);
  font-size: 10px;
}
.widget-row__status--hidden {
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.06));
  color: var(--color-text-tertiary, #6b7280);
}
.widget-row__remove:hover {
  border-color: var(--color-danger, #f87171);
  color: var(--color-danger, #f87171);
}
</style>
