/**
 * 工作台布局 store
 *
 * - 持有画布上的模块实例（增删改查 / 移动 / 缩放 / 层级）
 * - 持有模块之间的**比例关系**（对齐 / 等宽 / 等高 / 等间距），
 *   吸附命中后建立，后续拖动与缩放时自动维持这些约束
 * - 持久化双写：localStorage（同步兜底）+ appDataDir/layout.json（多窗口共享的唯一真相源）
 * - 只管布局，不碰播放器业务状态；模块内容由各模块组件自己订阅 store
 */
import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import { getModuleDef } from './registry'
import {
  DEFAULT_SNAP_CONFIG,
  anchorValue,
  computeSnap,
  relationsFromSnap,
  relationId,
  solveAnchor,
  type SnapConfig,
  type SnapRelation,
  type Rect,
} from './snapping'
import {
  loadWidgetLayout,
  saveWidgetLayout,
  type LayoutWidget,
} from '../../services/workspaceLayout'
import type {
  ModuleInstance,
  ModuleType,
  ModuleGeometry,
  DetachedModule,
  WorkspaceSnapshot,
  ResizeHandle,
} from './types'

const STORAGE_KEY = 'tplayer.lab.workspaceLayout'
/** v2：新增 detachedModules（脱离到桌面的卡片） */
const SNAPSHOT_VERSION = 2
const SAVE_DEBOUNCE = 300
const GRID_SIZE = 8

function genId(type: ModuleType): string {
  return `${type}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`
}

/** 桌面小组件 → 布局文件条目（坐标即屏幕逻辑像素） */
function toLayoutWidget(m: DetachedModule): LayoutWidget {
  return {
    id: m.id,
    type: m.type,
    x: m.x,
    y: m.y,
    width: m.width,
    height: m.height,
    zIndex: m.zIndex,
    visible: m.visible !== false,
  }
}

export const useWorkspace = defineStore('lab-workspace', () => {
  const modules = ref<ModuleInstance[]>([])
  /** 已脱离画布、在桌面上独立显示的卡片 */
  const detachedModules = ref<DetachedModule[]>([])
  const snapToGrid = ref(true)
  const snapConfig = ref<SnapConfig>({ ...DEFAULT_SNAP_CONFIG })
  /** 模块之间的比例关系（吸附命中后建立，拖动/缩放时维持） */
  const relations = ref<SnapRelation[]>([])
  const nextZIndex = ref(10)

  const sortedModules = computed(() => [...modules.value].sort((a, b) => a.zIndex - b.zIndex))
  const isEmpty = computed(
    () => modules.value.length === 0 && detachedModules.value.length === 0,
  )
  const hasRelations = computed(() => relations.value.length > 0)

  // ---------- 持久化 ----------
  let saveTimer: ReturnType<typeof setTimeout> | null = null
  function scheduleSave(): void {
    if (saveTimer) clearTimeout(saveTimer)
    saveTimer = setTimeout(flushSave, SAVE_DEBOUNCE)
  }

  /** 组装当前布局快照（本地缓存与后端落盘共用同一份数据） */
  function buildSnapshot(): WorkspaceSnapshot {
    return {
      version: SNAPSHOT_VERSION,
      modules: modules.value,
      detachedModules: detachedModules.value,
      relations: relations.value,
      snapToGrid: snapToGrid.value,
      snapConfig: snapConfig.value,
      updatedAt: Date.now(),
    }
  }

  /** 写本地缓存（同步、立即可用）：浏览器预览 / 后端不可用时的兜底 */
  function writeLocal(snapshot: WorkspaceSnapshot = buildSnapshot()): void {
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(snapshot))
    } catch {
      /* 存储失败静默忽略 */
    }
  }

  /**
   * 显式落盘。
   *
   * 双写：localStorage（同步兜底）+ appDataDir/layout.json（多窗口共享的唯一真相源）。
   * 后端写盘失败不影响交互，本地缓存仍然有效，下次启动会补写。
   */
  function flushSave(): void {
    // 显式落盘要取消排队中的防抖写入，否则跨窗口同步后旧状态可能晚到覆盖新状态
    if (saveTimer) {
      clearTimeout(saveTimer)
      saveTimer = null
    }
    const snapshot = buildSnapshot()
    writeLocal(snapshot)
    void saveWidgetLayout((snapshot.detachedModules ?? []).map(toLayoutWidget)).catch(() => {})
  }

  /** 读取本地缓存快照；解析失败或版本过新返回 null */
  function readLocalSnapshot(): WorkspaceSnapshot | null {
    try {
      const raw = localStorage.getItem(STORAGE_KEY)
      if (!raw) return null
      const snap = JSON.parse(raw) as WorkspaceSnapshot
      if (!snap || snap.version > SNAPSHOT_VERSION || !Array.isArray(snap.modules)) return null
      return snap
    } catch {
      /* 解析失败：保持空布局 */
      return null
    }
  }

  function load(): void {
    const snap = readLocalSnapshot()
    if (!snap) return
    // v1 快照没有 detachedModules，按空数组迁移；拒绝未来版本以免字段不兼容
    // 所有模块现在都是桌面独立悬浮窗：旧快照里仍在画布上的模块迁移为悬浮窗，
    // 画布本身不再承载任何区块。
    const detached = (snap.detachedModules ?? []).filter(
      (m) => m && m.id && getModuleDef(m.type),
    )
    const seen = new Set(detached.map((m) => m.id))
    for (const m of snap.modules ?? []) {
      if (!m || !m.id || !getModuleDef(m.type) || seen.has(m.id)) continue
      detached.push({
        id: m.id,
        type: m.type,
        x: m.geometry.x + 160,
        y: m.geometry.y + 120,
        width: m.geometry.width,
        height: m.geometry.height,
        zIndex: m.zIndex,
        visible: true,
      })
      seen.add(m.id)
    }
    detachedModules.value = detached.map((m) => ({ ...m, visible: m.visible !== false }))
    modules.value = []
    relations.value = []
    snapToGrid.value = snap.snapToGrid !== false
    snapConfig.value = { ...DEFAULT_SNAP_CONFIG, ...(snap.snapConfig ?? {}) }
    let maxZ = 10
    for (const m of detachedModules.value) if (m.zIndex > maxZ) maxZ = m.zIndex
    nextZIndex.value = maxZ + 10
  }

  /** 把布局文件条目应用到 store（过滤掉已下线的模块类型） */
  function applyLayoutWidgets(widgets: LayoutWidget[]): void {
    const list = widgets.filter((w) => w && w.id && getModuleDef(w.type as ModuleType))
    detachedModules.value = list.map((w) => ({
      id: w.id,
      type: w.type as ModuleType,
      x: w.x,
      y: w.y,
      width: w.width,
      height: w.height,
      zIndex: w.zIndex,
      visible: w.visible !== false,
    }))
    let maxZ = 10
    for (const m of detachedModules.value) if (m.zIndex > maxZ) maxZ = m.zIndex
    nextZIndex.value = maxZ + 10
    // 同步回本地缓存：管理器窗口 / 小组件窗口可能随后才创建，只认本地缓存
    writeLocal()
  }

  /**
   * 从后端 layout.json 恢复桌面小组件布局。
   *
   * 新旧判定：后端文件与本地缓存各带 updatedAt，取较新者为准。
   *  - 后端更新 → 用后端布局（多窗口共享、跨版本留存的那份）；
   *  - 本地更新 → 说明上次落盘失败过，以本地为准并补写后端。
   *
   * 必须在恢复悬浮窗窗口**之前**调用，否则窗口会按旧位置打开。
   */
  async function loadFromBackend(): Promise<void> {
    const file = await loadWidgetLayout()
    const local = readLocalSnapshot()
    const localAt = local?.updatedAt ?? 0
    const fileAt = file?.updatedAt ?? 0
    if (file && fileAt >= localAt) {
      applyLayoutWidgets(file.widgets)
      return
    }
    if (localAt > fileAt) {
      // 本地更新：补写后端（顺带修复上次写盘失败）
      flushSave()
    }
  }

  // ---------- 模块生命周期 ----------
  function addModule(type: ModuleType, x: number, y: number): string {
    const def = getModuleDef(type)
    if (!def) return ''
    const id = genId(type)
    const geom = alignToGrid({
      x: Math.max(0, x),
      y: Math.max(0, y),
      width: def.defaultSize.width,
      height: def.defaultSize.height,
    })
    modules.value.push({ id, type, geometry: geom, zIndex: nextZIndex.value++ })
    scheduleSave()
    return id
  }

  function removeModule(id: string): void {
    modules.value = modules.value.filter((m) => m.id !== id)
    detachedModules.value = detachedModules.value.filter((m) => m.id !== id)
    // 移除与该模块相关的关系
    relations.value = relations.value.filter((r) => r.a !== id && r.b !== id)
    scheduleSave()
  }

  // ---------- 卡片脱离 / 收回桌面 ----------
  /** 把画布上的一张卡片移到桌面独立显示；返回脱离记录供调用方创建窗口 */
  function detachModule(id: string, x: number, y: number): DetachedModule | null {
    const idx = modules.value.findIndex((m) => m.id === id)
    if (idx < 0) return null
    const [m] = modules.value.splice(idx, 1)
    const detached: DetachedModule = {
      id: m.id,
      type: m.type,
      x: Math.round(x),
      y: Math.round(y),
      width: m.geometry.width,
      height: m.geometry.height,
      zIndex: m.zIndex,
    }
    detachedModules.value.push(detached)
    // 跨窗口无法实时维持磁吸约束，解除该模块的关系（其余模块关系保留）
    relations.value = relations.value.filter((r) => r.a !== id && r.b !== id)
    scheduleSave()
    return detached
  }

  /** 从投放层创建的新桌面模块：跨窗口事件同步到工作台自己的 store */
  function addDetachedModule(d: DetachedModule): void {
    if (
      detachedModules.value.some((m) => m.id === d.id) ||
      modules.value.some((m) => m.id === d.id)
    ) {
      return
    }
    detachedModules.value.push({ ...d, visible: d.visible !== false })
    scheduleSave()
  }

  /** 设置悬浮窗显示/隐藏；关闭窗口只改状态，不删除模块 */
  function setModuleVisible(id: string, visible: boolean): void {
    const d = detachedModules.value.find((m) => m.id === id)
    if (!d) return
    d.visible = visible
    scheduleSave()
  }

  /** 批量显示/隐藏全部悬浮窗 */
  function setAllModulesVisible(visible: boolean): void {
    for (const d of detachedModules.value) d.visible = visible
    scheduleSave()
  }

  /** 批量写回悬浮窗位置与尺寸（贴合排列会同时统一大小） */
  function updateModulePositions(
    positions: Array<{
      id: string
      x: number
      y: number
      width?: number
      height?: number
    }>,
  ): void {
    for (const p of positions) {
      const d = detachedModules.value.find((m) => m.id === p.id)
      if (!d) continue
      d.x = Math.round(p.x)
      d.y = Math.round(p.y)
      if (typeof p.width === 'number' && Number.isFinite(p.width)) {
        d.width = Math.max(220, Math.round(p.width))
      }
      if (typeof p.height === 'number' && Number.isFinite(p.height)) {
        d.height = Math.max(160, Math.round(p.height))
      }
    }
    scheduleSave()
  }

  /** 把桌面卡片收回画布；返回其原屏幕几何供调用方关闭窗口 */
  function reattachModule(id: string): DetachedModule | null {
    const idx = detachedModules.value.findIndex((m) => m.id === id)
    if (idx < 0) return null
    const [d] = detachedModules.value.splice(idx, 1)
    const count = modules.value.length
    const col = count % 3
    const row = Math.floor(count / 3)
    const spot = alignToGrid({
      x: 24 + col * 340,
      y: 24 + row * 260,
      width: d.width,
      height: d.height,
    })
    modules.value.push({
      id: d.id,
      type: d.type,
      geometry: { x: spot.x, y: spot.y, width: d.width, height: d.height },
      zIndex: nextZIndex.value++,
    })
    scheduleSave()
    return d
  }

  /** 一键恢复原界面时，把所有桌面卡片收回到画布，避免下次打开工作台又弹出孤立的卡片窗口 */
  function reattachAll(): void {
    if (detachedModules.value.length === 0) return
    for (const d of [...detachedModules.value]) reattachModule(d.id)
  }

  /** 桌面卡片窗口拖动 / 缩放后回写几何（防抖持久化） */
  function updateDetachedGeometry(
    id: string,
    geom: { x?: number; y?: number; width?: number; height?: number },
  ): void {
    const d = detachedModules.value.find((m) => m.id === id)
    if (!d) return
    if (typeof geom.x === 'number' && Number.isFinite(geom.x)) d.x = Math.round(geom.x)
    if (typeof geom.y === 'number' && Number.isFinite(geom.y)) d.y = Math.round(geom.y)
    if (typeof geom.width === 'number' && Number.isFinite(geom.width)) {
      d.width = Math.max(220, Math.round(geom.width))
    }
    if (typeof geom.height === 'number' && Number.isFinite(geom.height)) {
      d.height = Math.max(160, Math.round(geom.height))
    }
    scheduleSave()
  }

  function clearAll(): void {
    modules.value = []
    detachedModules.value = []
    relations.value = []
    nextZIndex.value = 10
    scheduleSave()
  }

  /** 恢复默认布局：一组常见模块（按画布宽度自动分列） */
  function resetToDefault(canvasWidth = 1000): void {
    modules.value = []
    detachedModules.value = []
    relations.value = []
    nextZIndex.value = 10
    const defaults: ModuleType[] = ['now-playing', 'controls', 'lyrics', 'visualizer', 'queue']
    const gap = 24
    const colWidth = 360
    const rowHeight = 300
    const columns = Math.max(
      1,
      Math.min(defaults.length, Math.floor((canvasWidth - gap) / colWidth)),
    )
    defaults.forEach((type, index) => {
      const x = gap + (index % columns) * colWidth
      const y = gap + Math.floor(index / columns) * rowHeight
      addModule(type, x, y)
    })
    scheduleSave()
  }

  // ---------- 网格对齐 ----------
  function align(value: number): number {
    return snapToGrid.value ? Math.round(value / GRID_SIZE) * GRID_SIZE : Math.round(value)
  }
  function alignToGrid(g: ModuleGeometry): ModuleGeometry {
    return {
      x: align(g.x),
      y: align(g.y),
      width: Math.max(1, align(g.width)),
      height: Math.max(1, align(g.height)),
    }
  }

  // ---------- 关系查询 ----------
  function relationsOf(id: string): SnapRelation[] {
    return relations.value.filter((r) => r.a === id || r.b === id)
  }
  /** 与某模块存在关系的其它模块 id */
  function partnersOf(id: string): string[] {
    return relationsOf(id)
      .map((r) => (r.a === id ? r.b : r.a))
      .filter((x) => x !== id)
  }

  /** 建立 / 更新一条关系（无向，同类型同对方只保留一条） */
  function linkRelation(rel: SnapRelation): void {
    const idx = relations.value.findIndex((r) => r.id === rel.id)
    if (idx >= 0) relations.value[idx] = rel
    else relations.value.push(rel)
  }

  /** 解除两个模块之间的全部关系 */
  function unlink(a: string, b: string): void {
    relations.value = relations.value.filter(
      (r) => !((r.a === a && r.b === b) || (r.a === b && r.b === a)),
    )
    scheduleSave()
  }

  /** 清空所有关系 */
  function clearRelations(): void {
    relations.value = []
    scheduleSave()
  }

  // ---------- 比例约束求解 ----------
  /**
   * 依据关系约束，从「已知方」推导「求解方」的几何。
   *
   * 求解结果只调整位置（edge / gap）或尺寸（sameWidth / sameHeight），
   * 绝不同时改动两者 —— 保证吸附后不会形变。
   */
  function solveFromRelation(
    rel: SnapRelation,
    knownId: string,
    known: ModuleGeometry,
    solved: ModuleGeometry,
  ): ModuleGeometry {
    const knownIsA = rel.a === knownId
    const out = { ...solved }

    switch (rel.kind) {
      case 'edge': {
        const aEdge = rel.details.aEdge
        const bEdge = rel.details.bEdge
        if (!aEdge || !bEdge) break
        // 已知方的锚点值 → 求出求解方锚点落在同一位置时的位置
        const knownEdge = knownIsA ? aEdge : bEdge
        const solvedEdge = knownIsA ? bEdge : aEdge
        const next = solveAnchor(solved, solvedEdge, anchorValue(known, knownEdge))
        out.x = next.x
        out.y = next.y
        break
      }
      case 'gap': {
        const aEdge = rel.details.aEdge
        const bEdge = rel.details.bEdge
        const gap = rel.details.gap ?? DEFAULT_SNAP_CONFIG.gapSize
        if (!aEdge || !bEdge) break
        // 语义：value(b[bEdge]) - value(a[aEdge]) === gap
        if (knownIsA) {
          const next = solveAnchor(solved, bEdge, anchorValue(known, aEdge) + gap)
          out.x = next.x
          out.y = next.y
        } else {
          const next = solveAnchor(solved, aEdge, anchorValue(known, bEdge) - gap)
          out.x = next.x
          out.y = next.y
        }
        break
      }
      case 'sameWidth': {
        const ratio = rel.details.ratio ?? 1
        out.width = Math.max(1, Math.round(known.width * ratio))
        break
      }
      case 'sameHeight': {
        const ratio = rel.details.ratio ?? 1
        out.height = Math.max(1, Math.round(known.height * ratio))
        break
      }
    }
    return out
  }

  /**
   * 沿关系链求解所有受影响的模块几何（纯函数，不写回 store）。
   *
   * 采用 BFS + 访问标记，避免环形关系导致死循环；
   * 每个模块只被求解一次，保证结果确定（不依赖遍历顺序）。
   */
  function solvePropagation(changes: Map<string, ModuleGeometry>): Map<string, ModuleGeometry> {
    const visited = new Set<string>()
    const queue: string[] = [...changes.keys()]
    const result = new Map<string, ModuleGeometry>(changes)

    while (queue.length > 0) {
      const currentId = queue.shift()!
      if (visited.has(currentId)) continue
      visited.add(currentId)

      const current = result.get(currentId) ?? modules.value.find((m) => m.id === currentId)?.geometry
      if (!current) continue
      result.set(currentId, current)

      for (const rel of relationsOf(currentId)) {
        const otherId = rel.a === currentId ? rel.b : rel.a
        if (visited.has(otherId)) continue
        const otherModule = modules.value.find((m) => m.id === otherId)
        if (!otherModule) continue

        const otherGeom = result.get(otherId) ?? otherModule.geometry
        const solvedGeom = solveFromRelation(rel, currentId, current, otherGeom)

        const changed =
          solvedGeom.x !== otherGeom.x ||
          solvedGeom.y !== otherGeom.y ||
          solvedGeom.width !== otherGeom.width ||
          solvedGeom.height !== otherGeom.height
        if (!changed) continue

        result.set(otherId, solvedGeom)
        queue.push(otherId)
      }
    }

    return result
  }

  /**
   * 传播约束：已知方变化后，把关系链上的其它模块一并更新并写回。
   */
  function propagate(changes: Map<string, ModuleGeometry>): void {
    const solved = solvePropagation(changes)
    for (const [id, geom] of solved) {
      const m = modules.value.find((item) => item.id === id)
      if (m) m.geometry = geom
    }
  }

  /**
   * 拖拽预览：计算关联模块跟随移动的位移（不写回 store）。
   * 与落定时的 propagate 使用同一套求解逻辑，保证「所见即所得」。
   */
  function previewOffsets(
    id: string,
    geom: ModuleGeometry,
  ): Record<string, { dx: number; dy: number }> {
    const changes = new Map<string, ModuleGeometry>()
    changes.set(id, geom)
    const solved = solvePropagation(changes)
    const out: Record<string, { dx: number; dy: number }> = {}
    for (const [pid, g] of solved) {
      if (pid === id) continue
      const m = modules.value.find((item) => item.id === pid)
      if (!m) continue
      out[pid] = { dx: g.x - m.geometry.x, dy: g.y - m.geometry.y }
    }
    return out
  }

  // ---------- 移动 ----------
  /**
   * 移动模块。若目标位置靠近其它模块，触发磁吸对齐（只做位移，不改尺寸）。
   *
   * @param id 被拖动的模块
   * @param rawX/rawY 未吸附的原始坐标
   * @param applySnap 是否启用磁吸（拖动中的落定为 false，位置已在 UI 层算好）
   */
  function moveModule(
    id: string,
    rawX: number,
    rawY: number,
    applySnap = true,
  ): {
    dx: number
    dy: number
    snapped: boolean
    guides: { axis: 'x' | 'y'; position: number; start: number; end: number; kind: string }[]
  } {
    const m = modules.value.find((item) => item.id === id)
    if (!m) return { dx: 0, dy: 0, snapped: false, guides: [] }

    const startGeom = { ...m.geometry }
    let x = Math.max(0, rawX)
    let y = Math.max(0, rawY)

    // ---- 磁吸求解 ----
    let snapResult = null
    if (applySnap && snapConfig.value.enabled) {
      const rect: Rect = { x, y, width: m.geometry.width, height: m.geometry.height }
      const targets = modules.value
        .filter((other) => other.id !== id)
        .map((other) => ({ id: other.id, rect: { ...other.geometry } }))
      snapResult = computeSnap(rect, id, targets, snapConfig.value)
      if (snapResult.snapped) {
        x = Math.max(0, x + snapResult.dx)
        y = Math.max(0, y + snapResult.dy)
      }
    }

    const dx = x - startGeom.x
    const dy = y - startGeom.y
    const nextGeom = { ...startGeom, x, y }

    // ---- 传播：相关模块跟随移动，维持比例关系 ----
    const changes = new Map<string, ModuleGeometry>()
    changes.set(id, nextGeom)
    propagate(changes)

    scheduleSave()

    return {
      dx,
      dy,
      snapped: snapResult?.snapped ?? false,
      guides: snapResult?.guides ?? [],
    }
  }

  /**
   * 落定一次拖拽：把本次吸附命中的关系固化下来。
   * 之后拖动这些模块时关系会持续生效。
   */
  function commitSnapRelations(id: string): void {
    const m = modules.value.find((item) => item.id === id)
    if (!m || !snapConfig.value.enabled) return
    const rect: Rect = { ...m.geometry }
    const targets = modules.value
      .filter((other) => other.id !== id)
      .map((other) => ({ id: other.id, rect: { ...other.geometry } }))
    const result = computeSnap(rect, id, targets, snapConfig.value)
    if (!result.snapped) return
    const newRels = relationsFromSnap(id, result, snapConfig.value)
    for (const rel of newRels) linkRelation(rel)
    scheduleSave()
  }

  // ---------- 缩放 ----------
  function resizeModule(
    id: string,
    handle: ResizeHandle,
    x: number,
    y: number,
    width: number,
    height: number,
  ): void {
    const m = modules.value.find((item) => item.id === id)
    if (!m) return
    const def = getModuleDef(m.type)
    const minW = def?.minSize.width ?? 200
    const minH = def?.minSize.height ?? 150
    let nx = m.geometry.x
    let ny = m.geometry.y
    let nw = Math.max(minW, align(width))
    let nh = Math.max(minH, align(height))
    if (handle.includes('w')) nx = Math.max(0, align(x))
    if (handle.includes('n')) ny = Math.max(0, align(y))

    const nextGeom = { x: nx, y: ny, width: nw, height: nh }

    // ---- 传播：等宽/等高关系随缩放同步，维持比例 ----
    const changes = new Map<string, ModuleGeometry>()
    changes.set(id, nextGeom)
    propagate(changes)

    scheduleSave()
  }

  function bringToFront(id: string): void {
    const m = modules.value.find((item) => item.id === id)
    if (!m) return
    m.zIndex = nextZIndex.value++
    scheduleSave()
  }

  function toggleSnap(): void {
    snapToGrid.value = !snapToGrid.value
    scheduleSave()
  }

  /** 更新吸附配置（触发距离等） */
  function updateSnapConfig(patch: Partial<SnapConfig>): void {
    snapConfig.value = { ...snapConfig.value, ...patch }
    scheduleSave()
  }

  load()

  return {
    modules,
    detachedModules,
    relations,
    snapToGrid,
    snapConfig,
    sortedModules,
    isEmpty,
    hasRelations,
    addModule,
    removeModule,
    detachModule,
    addDetachedModule,
    setModuleVisible,
    setAllModulesVisible,
    updateModulePositions,
    reattachModule,
    reattachAll,
    updateDetachedGeometry,
    clearAll,
    resetToDefault,
    moveModule,
    commitSnapRelations,
    resizeModule,
    bringToFront,
    toggleSnap,
    updateSnapConfig,
    relationsOf,
    partnersOf,
    unlink,
    clearRelations,
    linkRelation,
    previewOffsets,
    relationId,
    flushSave,
    loadFromBackend,
  }
})
