/**
 * 模块化工作台 — 磁吸对齐引擎
 *
 * 职责：给定拖动中的模块矩形与画布上其它模块，算出「应该吸附到哪儿」。
 *
 * 设计要点：
 *  - **吸附只做平移，绝不改变尺寸**：吸附是纯位移修正（dx/dy），
 *    不会拉伸或压缩任何模块，因此「吸附不形变」是结构性保证而非事后修正。
 *  - **命中三条轴线**：每个模块暴露 4 条边 + 2 条中心线，共 6 个锚点。
 *    拖动模块的某个锚点靠近另一个模块的某个锚点即产生候选吸附。
 *  - **每轴独立择优**：X 轴与 Y 轴各自挑一个最优候选，
 *    因此可以同时命中「左边对齐 + 顶边对齐」（角对角吸附）。
 *  - **触发距离可配置**：threshold 越大越容易吸上，越小越精确。
 *  - **比例关系（proportional）**：吸附后记录 relation（对齐 / 同宽 / 同高 /
 *    等间距），供 store 在后续拖动与缩放时维持这些比例关系。
 */

/** 模块矩形（画布坐标系） */
export interface Rect {
  x: number
  y: number
  width: number
  height: number
}

/** 锚点类型：左右边、上下边、水平/垂直中心线 */
export type AnchorKind = 'left' | 'right' | 'top' | 'bottom' | 'centerX' | 'centerY'

/** 单个锚点 */
export interface Anchor {
  kind: AnchorKind
  /** 锚点坐标（x 或 y） */
  value: number
  /** 该锚点所属模块 id */
  ownerId: string
}

/**
 * 吸附后建立的比例关系类型：
 *  - edge:      两模块的某组锚点对齐（x 或 y 方向）
 *  - sameWidth: 两模块等宽
 *  - sameHeight:两模块等高
 *  - gap:       两模块保持固定间距
 */
export type SnapRelationKind = 'edge' | 'sameWidth' | 'sameHeight' | 'gap'

/** 一条比例关系 */
export interface SnapRelation {
  /** 关系 id（两个模块 id 排序后拼接，保证无向关系唯一） */
  id: string
  /** 关系类型 */
  kind: SnapRelationKind
  /** 参与关系的两个模块 id */
  a: string
  b: string
  /** 关系细节（a / b 语义以本字段的 a、b 为准） */
  details: {
    /**
     * a 侧锚点：
     *  - edge 关系：a 的哪条锚点与 b 的 bEdge 对齐
     *  - gap 关系：a 的哪条边（right / bottom）
     */
    aEdge?: AnchorKind
    /**
     * b 侧锚点：
     *  - edge 关系：b 的哪条锚点与 a 的 aEdge 对齐
     *  - gap 关系：b 的哪条边（left / top）
     */
    bEdge?: AnchorKind
    /** gap 关系的期望间距（px）：value(b[bEdge]) - value(a[aEdge]) === gap */
    gap?: number
    /** 尺寸比例（sameWidth / sameHeight），1 表示完全相等 */
    ratio?: number
  }
}

/** 吸附候选 */
export interface SnapCandidate {
  /** 吸附类型 */
  kind: SnapRelationKind
  /** 目标模块 id */
  targetId: string
  /** 该候选作用的轴；null = 不产生位移（仅建立同尺寸关系） */
  axis: 'x' | 'y' | null
  /** 需要施加的位移修正（x 轴分量） */
  dx: number
  /** 需要施加的位移修正（y 轴分量） */
  dy: number
  /** 参与对齐的锚点（用于画参考线） */
  anchorA: Anchor
  anchorB: Anchor
  /** 命中距离（|位移修正|，越小越精确） */
  distance: number
  /** 关系细节 */
  details: SnapRelation['details']
}

/** 吸附计算结果 */
export interface SnapResult {
  /** 是否命中吸附 */
  snapped: boolean
  /** 最终应施加的位移 */
  dx: number
  dy: number
  /** 最主要的命中候选 */
  candidate: SnapCandidate | null
  /** 所有命中候选（用于建立关系 / 画多条参考线） */
  candidates: SnapCandidate[]
  /** 参考线（画布坐标） */
  guides: SnapGuide[]
}

/** 参考线 */
export interface SnapGuide {
  axis: 'x' | 'y'
  /** 线的位置 */
  position: number
  /** 线的起止（用于画覆盖整段的线） */
  start: number
  end: number
  /** 参考线类型 */
  kind: 'edge' | 'center' | 'gap'
}

/** 吸附配置 */
export interface SnapConfig {
  /** 是否启用吸附 */
  enabled: boolean
  /** 触发距离（px）：两个锚点距离小于该值即视为可吸附 */
  threshold: number
  /** 是否吸附到中心线 */
  snapCenter: boolean
  /** 是否建立等宽/等高关系 */
  matchSize: boolean
  /** 是否建立等间距关系 */
  uniformGap: boolean
  /** 等间距关系的目标间距（px） */
  gapSize: number
}

export const DEFAULT_SNAP_CONFIG: SnapConfig = {
  enabled: true,
  threshold: 8,
  snapCenter: true,
  matchSize: true,
  uniformGap: true,
  gapSize: 16,
}

/** 锚点所属的轴 */
const ANCHOR_AXIS: Record<AnchorKind, 'x' | 'y'> = {
  left: 'x',
  right: 'x',
  centerX: 'x',
  top: 'y',
  bottom: 'y',
  centerY: 'y',
}

/** 中心线锚点 */
function isCenter(kind: AnchorKind): boolean {
  return kind === 'centerX' || kind === 'centerY'
}

/** 取锚点在矩形上的坐标 */
export function anchorValue(rect: Rect, kind: AnchorKind): number {
  switch (kind) {
    case 'left':
      return rect.x
    case 'right':
      return rect.x + rect.width
    case 'centerX':
      return rect.x + rect.width / 2
    case 'top':
      return rect.y
    case 'bottom':
      return rect.y + rect.height
    case 'centerY':
      return rect.y + rect.height / 2
  }
}

/**
 * 求出使某个锚点落在指定坐标上的矩形位置。
 * 只改位置，不改尺寸 —— 这是「吸附不形变」的第二处结构性保证。
 */
export function solveAnchor(rect: Rect, kind: AnchorKind, value: number): Rect {
  const out = { ...rect }
  switch (kind) {
    case 'left':
      out.x = value
      break
    case 'right':
      out.x = value - rect.width
      break
    case 'centerX':
      out.x = value - rect.width / 2
      break
    case 'top':
      out.y = value
      break
    case 'bottom':
      out.y = value - rect.height
      break
    case 'centerY':
      out.y = value - rect.height / 2
      break
  }
  return out
}

/** 提取一个矩形的全部锚点 */
export function anchorsOf(rect: Rect, ownerId: string): Anchor[] {
  const list: Anchor[] = [
    { kind: 'left', value: rect.x, ownerId },
    { kind: 'right', value: rect.x + rect.width, ownerId },
    { kind: 'top', value: rect.y, ownerId },
    { kind: 'bottom', value: rect.y + rect.height, ownerId },
  ]
  if (rect.width > 0) {
    list.push({ kind: 'centerX', value: rect.x + rect.width / 2, ownerId })
  }
  if (rect.height > 0) {
    list.push({ kind: 'centerY', value: rect.y + rect.height / 2, ownerId })
  }
  return list
}

/**
 * 枚举拖动模块与某个目标模块之间的所有候选吸附。
 *
 * 候选分为四类：
 *  1. 锚点对齐：同轴锚点靠近即产生候选（受 snapCenter 控制中心线参与）
 *  2. 等宽 / 等高：宽度或高度接近时建立同尺寸关系（受 matchSize 控制）
 *  3. 等间距：两条相对边之间保持固定间距（受 uniformGap 控制）
 */
function candidatesBetween(
  dragging: Rect,
  draggingId: string,
  target: Rect,
  targetId: string,
  config: SnapConfig,
): SnapCandidate[] {
  const out: SnapCandidate[] = []
  const dragAnchors = anchorsOf(dragging, draggingId)
  const targetAnchors = anchorsOf(target, targetId)

  // ---- 1：锚点对齐 ----
  for (const a of dragAnchors) {
    for (const b of targetAnchors) {
      if (ANCHOR_AXIS[a.kind] !== ANCHOR_AXIS[b.kind]) continue

      // 中心线只与中心线对齐
      if (isCenter(a.kind) !== isCenter(b.kind)) continue
      if (isCenter(a.kind) && !config.snapCenter) continue

      const axis = ANCHOR_AXIS[a.kind]
      const delta = b.value - a.value
      const distance = Math.abs(delta)
      if (distance > config.threshold) continue

      out.push({
        kind: 'edge',
        targetId,
        axis,
        dx: axis === 'x' ? delta : 0,
        dy: axis === 'y' ? delta : 0,
        anchorA: a,
        anchorB: b,
        distance,
        details: { aEdge: a.kind, bEdge: b.kind },
      })
    }
  }

  // ---- 2：等宽 / 等高（不产生位移，只建立关系） ----
  if (config.matchSize) {
    if (Math.abs(dragging.width - target.width) <= config.threshold) {
      out.push({
        kind: 'sameWidth',
        targetId,
        axis: null,
        dx: 0,
        dy: 0,
        anchorA: { kind: 'left', value: dragging.x, ownerId: draggingId },
        anchorB: { kind: 'left', value: target.x, ownerId: targetId },
        distance: Math.abs(dragging.width - target.width),
        details: { ratio: 1 },
      })
    }
    if (Math.abs(dragging.height - target.height) <= config.threshold) {
      out.push({
        kind: 'sameHeight',
        targetId,
        axis: null,
        dx: 0,
        dy: 0,
        anchorA: { kind: 'top', value: dragging.y, ownerId: draggingId },
        anchorB: { kind: 'top', value: target.y, ownerId: targetId },
        distance: Math.abs(dragging.height - target.height),
        details: { ratio: 1 },
      })
    }
  }

  // ---- 3：等间距 ----
  if (config.uniformGap) {
    const gap = config.gapSize

    // 拖动模块在目标右侧：dragging.left = target.right + gap
    const dxRight = target.x + target.width + gap - dragging.x
    if (Math.abs(dxRight) <= config.threshold) {
      out.push({
        kind: 'gap',
        targetId,
        axis: 'x',
        dx: dxRight,
        dy: 0,
        anchorA: { kind: 'left', value: dragging.x, ownerId: draggingId },
        anchorB: { kind: 'right', value: target.x + target.width, ownerId: targetId },
        distance: Math.abs(dxRight),
        details: { gap },
      })
    }

    // 拖动模块在目标左侧：dragging.right = target.left - gap
    const dxLeft = target.x - gap - (dragging.x + dragging.width)
    if (Math.abs(dxLeft) <= config.threshold) {
      out.push({
        kind: 'gap',
        targetId,
        axis: 'x',
        dx: dxLeft,
        dy: 0,
        anchorA: { kind: 'right', value: dragging.x + dragging.width, ownerId: draggingId },
        anchorB: { kind: 'left', value: target.x, ownerId: targetId },
        distance: Math.abs(dxLeft),
        details: { gap },
      })
    }

    // 拖动模块在目标下方：dragging.top = target.bottom + gap
    const dyBottom = target.y + target.height + gap - dragging.y
    if (Math.abs(dyBottom) <= config.threshold) {
      out.push({
        kind: 'gap',
        targetId,
        axis: 'y',
        dx: 0,
        dy: dyBottom,
        anchorA: { kind: 'top', value: dragging.y, ownerId: draggingId },
        anchorB: { kind: 'bottom', value: target.y + target.height, ownerId: targetId },
        distance: Math.abs(dyBottom),
        details: { gap },
      })
    }

    // 拖动模块在目标上方：dragging.bottom = target.top - gap
    const dyTop = target.y - gap - (dragging.y + dragging.height)
    if (Math.abs(dyTop) <= config.threshold) {
      out.push({
        kind: 'gap',
        targetId,
        axis: 'y',
        dx: 0,
        dy: dyTop,
        anchorA: { kind: 'bottom', value: dragging.y + dragging.height, ownerId: draggingId },
        anchorB: { kind: 'top', value: target.y, ownerId: targetId },
        distance: Math.abs(dyTop),
        details: { gap },
      })
    }
  }

  return out
}

/** 候选种类优先级（数值越小语义越强） */
const KIND_RANK: Record<SnapRelationKind, number> = {
  edge: 0,
  gap: 1,
  sameWidth: 2,
  sameHeight: 3,
}

/** 在指定轴上挑出最优候选：先比位移绝对值，再比语义强度 */
function pickOnAxis(candidates: SnapCandidate[], axis: 'x' | 'y'): SnapCandidate | null {
  let best: SnapCandidate | null = null
  for (const c of candidates) {
    if (c.axis !== axis) continue
    if (!best) {
      best = c
      continue
    }
    const delta = axis === 'x' ? c.dx : c.dy
    const bestDelta = axis === 'x' ? best.dx : best.dy
    const ad = Math.abs(delta)
    const bd = Math.abs(bestDelta)
    if (ad < bd) {
      best = c
    } else if (ad === bd && KIND_RANK[c.kind] < KIND_RANK[best.kind]) {
      best = c
    }
  }
  return best
}

/**
 * 计算拖动模块应当吸附到的位置。
 *
 * @param dragging 拖动中模块的（未吸附）矩形
 * @param draggingId 拖动中模块的 id
 * @param targets 画布上其它模块的矩形
 * @param config 吸附配置
 */
export function computeSnap(
  dragging: Rect,
  draggingId: string,
  targets: { id: string; rect: Rect }[],
  config: SnapConfig,
): SnapResult {
  const empty: SnapResult = {
    snapped: false,
    dx: 0,
    dy: 0,
    candidate: null,
    candidates: [],
    guides: [],
  }
  if (!config.enabled || targets.length === 0) return empty

  const all: SnapCandidate[] = []
  for (const t of targets) {
    if (t.id === draggingId) continue
    all.push(...candidatesBetween(dragging, draggingId, t.rect, t.id, config))
  }
  if (all.length === 0) return empty

  // ---- 每轴独立择优（可同时命中 X 与 Y 对齐） ----
  const bestX = pickOnAxis(all, 'x')
  const bestY = pickOnAxis(all, 'y')
  const dx = bestX ? bestX.dx : 0
  const dy = bestY ? bestY.dy : 0
  const snapped = bestX !== null || bestY !== null

  // ---- 参考线：只画实际生效的对齐 ----
  const guides: SnapGuide[] = []
  const draggedRect: Rect = { ...dragging, x: dragging.x + dx, y: dragging.y + dy }
  for (const c of [bestX, bestY]) {
    if (!c || !c.axis) continue
    const tRect = targets.find((t) => t.id === c.targetId)?.rect
    if (!tRect) continue
    const position = c.anchorB.value
    guides.push({
      axis: c.axis,
      position,
      start:
        c.axis === 'x'
          ? Math.min(draggedRect.y, tRect.y)
          : Math.min(draggedRect.x, tRect.x),
      end:
        c.axis === 'x'
          ? Math.max(draggedRect.y + draggedRect.height, tRect.y + tRect.height)
          : Math.max(draggedRect.x + draggedRect.width, tRect.x + tRect.width),
      kind: isCenter(c.anchorB.kind) ? 'center' : c.kind === 'gap' ? 'gap' : 'edge',
    })
  }

  return {
    snapped,
    dx,
    dy,
    candidate: bestX ?? bestY,
    candidates: all,
    guides,
  }
}

/** 两条关系合并为唯一 id（无向） */
export function relationId(a: string, b: string, kind: SnapRelationKind): string {
  const [x, y] = a < b ? [a, b] : [b, a]
  return `${kind}:${x}:${y}`
}

/**
 * 把吸附命中转换为「比例关系」列表。
 *
 * 关键：吸附位移**只影响位置**，关系里记录的是比例 / 间距约束，
 * 后续拖动与缩放时由 store 依据这些关系维持不变。
 */
export function relationsFromSnap(
  draggingId: string,
  result: SnapResult,
  config: SnapConfig,
): SnapRelation[] {
  const relations: SnapRelation[] = []
  const seen = new Set<string>()

  const push = (
    kind: SnapRelationKind,
    a: string,
    b: string,
    details: SnapRelation['details'],
  ): void => {
    if (a === b) return
    const id = relationId(a, b, kind)
    if (seen.has(id)) return
    seen.add(id)
    relations.push({ id, kind, a, b, details })
  }

  for (const c of result.candidates) {
    // 边 / 中心对齐：记录两侧锚点，保证后续求解方向明确
    if (c.kind === 'edge') {
      const aEdge = c.anchorA.kind
      const bEdge = c.anchorB.kind
      if (!aEdge || !bEdge) continue
      push('edge', draggingId, c.targetId, { aEdge, bEdge })
    }
    if (c.kind === 'sameWidth' && config.matchSize) {
      push('sameWidth', draggingId, c.targetId, { ratio: 1 })
    }
    if (c.kind === 'sameHeight' && config.matchSize) {
      push('sameHeight', draggingId, c.targetId, { ratio: 1 })
    }
    if (c.kind === 'gap' && config.uniformGap) {
      const gap = c.details.gap ?? config.gapSize
      // 规范化：a 必须是「左 / 上」的一方，b 是「右 / 下」的一方，
      // 语义统一为 value(b[bEdge]) - value(a[aEdge]) === gap
      const aKind = c.anchorA.kind
      if (aKind === 'left') {
        push('gap', c.targetId, draggingId, { aEdge: 'right', bEdge: 'left', gap })
      } else if (aKind === 'right') {
        push('gap', draggingId, c.targetId, { aEdge: 'right', bEdge: 'left', gap })
      } else if (aKind === 'top') {
        push('gap', c.targetId, draggingId, { aEdge: 'bottom', bEdge: 'top', gap })
      } else if (aKind === 'bottom') {
        push('gap', draggingId, c.targetId, { aEdge: 'bottom', bEdge: 'top', gap })
      }
    }
  }

  return relations
}
