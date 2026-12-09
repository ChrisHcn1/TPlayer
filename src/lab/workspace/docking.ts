/**
 * 桌面组件的贴靠计算（纯函数）
 *
 * 目标：
 *  1. 拖动组件靠近另一个组件时自动贴靠（边缘对齐），不再留随机缝隙；
 *  2. 贴靠时匹配统一尺寸（左右贴合等高，上下贴合等宽）；
 *  3. 提供「贴合排列」：所有组件统一尺寸后整齐平铺。
 *
 * 坐标系统一为逻辑像素（CSS px），与后端返回的窗口矩形一致。
 */
export interface DockRect {
  x: number
  y: number
  width: number
  height: number
}

export interface DockTarget extends DockRect {
  id: string
}

export interface DockOptions {
  /** 触发贴靠的距离阈值（逻辑像素） */
  threshold: number
  /** 贴靠后相邻组件之间保留的缝 */
  gap: number
  /** 贴靠时是否匹配对方的尺寸 */
  matchSize: boolean
}

export interface DockOutcome extends DockRect {
  /** 是否发生了贴靠 */
  snapped: boolean
  /** 贴靠到的锚点组件 id */
  anchorId: string | null
}

export interface UniformLayoutOptions {
  /** 相邻组件之间的缝 */
  gap: number
  /** 每行放几个 */
  columns: number
  /** 起始坐标 */
  originX: number
  originY: number
  /** 是否统一尺寸 */
  matchSize: boolean
}

export const DEFAULT_DOCK_OPTIONS: DockOptions = {
  threshold: 48,
  // 贴边即贴合：不留缝，多个窗口视觉上拼成一个组件
  gap: 0,
  matchSize: true,
}

/**
 * 计算拖动后的贴靠结果。
 *
 * 规格（用户可见契约）：
 *  - 靠近就吸附：拖到目标附近（threshold 内）或已经轻微压住目标时，直接贴边；
 *  - 左右贴合 → 高度一致；上下贴合 → 宽度一致，交叉轴完全对齐；
 *  - gap 默认 0，贴合后不留缝，多个窗口拼成一个整体。
 *
 * 与「把窗口精确拖到某个吸附位」不同，这里用**边缘距离**判定：
 * 只要被拖动窗口与目标的相邻边足够近（允许负值 = 已经轻微重叠），就吸附，
 * 用户不需要对准落点。
 */
export function computeDock(
  rect: DockRect,
  others: DockTarget[],
  options: DockOptions = DEFAULT_DOCK_OPTIONS,
): DockOutcome {
  const { threshold, gap, matchSize } = options
  const results: Array<DockOutcome & { score: number }> = []
  const centerX = rect.x + rect.width / 2
  const centerY = rect.y + rect.height / 2

  for (const other of others) {
    const otherRight = other.x + other.width
    const otherBottom = other.y + other.height
    const otherCenterX = other.x + other.width / 2
    const otherCenterY = other.y + other.height / 2
    // 允许的压住深度：轻微重叠也算「靠近」，最多压住较小边长的 60%
    const overlapX = Math.min(rect.width, other.width) * 0.6
    const overlapY = Math.min(rect.height, other.height) * 0.6

    // ---- 左右贴合：贴到目标左 / 右侧，高度统一 ----
    const verticalContact =
      overlap(rect.y, rect.height, other.y, other.height) > 0 ||
      Math.abs(rect.y - other.y) <= threshold
    if (verticalContact) {
      const dockedHeight = matchSize ? other.height : rect.height
      const left = centerX <= otherCenterX
      const targetX = left ? other.x - gap - rect.width : otherRight + gap
      // 相邻边距离：正数 = 已压住目标，负数 = 中间还有空隙
      const distance = left ? rect.x - targetX : targetX - rect.x
      if (distance <= overlapX && distance >= -threshold) {
        results.push({
          x: targetX,
          y: other.y,
          width: rect.width,
          height: dockedHeight,
          snapped: true,
          anchorId: other.id,
          score: Math.abs(distance),
        })
      }
    }

    // ---- 上下贴合：贴到目标上 / 下方，宽度统一 ----
    const horizontalContact =
      overlap(rect.x, rect.width, other.x, other.width) > 0 ||
      Math.abs(rect.x - other.x) <= threshold
    if (horizontalContact) {
      const dockedWidth = matchSize ? other.width : rect.width
      const above = centerY <= otherCenterY
      const targetY = above ? other.y - gap - rect.height : otherBottom + gap
      const distance = above ? rect.y - targetY : targetY - rect.y
      if (distance <= overlapY && distance >= -threshold) {
        results.push({
          x: other.x,
          y: targetY,
          width: dockedWidth,
          height: rect.height,
          snapped: true,
          anchorId: other.id,
          score: Math.abs(distance),
        })
      }
    }
  }

  if (results.length === 0) return { ...rect, snapped: false, anchorId: null }
  results.sort((a, b) => a.score - b.score)
  const best = results[0]
  return {
    x: best.x,
    y: best.y,
    width: best.width,
    height: best.height,
    snapped: true,
    anchorId: best.anchorId,
  }
}

/** 两个区间在某一轴上的重叠长度 */
export function overlap(aStart: number, aLen: number, bStart: number, bLen: number): number {
  const start = Math.max(aStart, bStart)
  const end = Math.min(aStart + aLen, bStart + bLen)
  return Math.max(0, end - start)
}

/**
 * 判断两个组件是否贴靠在一起：相邻边距离 ≈ gap，且另一轴存在重叠。
 * 与后端 `is_docked` 保持同一套规则，前端据此判断「已贴合」。
 */
export function areDocked(
  a: DockRect,
  b: DockRect,
  gap = 0,
  tolerance = 6,
): boolean {
  const aRight = a.x + a.width
  const aBottom = a.y + a.height
  const bRight = b.x + b.width
  const bBottom = b.y + b.height
  const vertical = overlap(a.y, a.height, b.y, b.height) > 0
  const horizontal = overlap(a.x, a.width, b.x, b.width) > 0
  return (
    (Math.abs(aRight + gap - b.x) <= tolerance && vertical) ||
    (Math.abs(bRight + gap - a.x) <= tolerance && vertical) ||
    (Math.abs(aBottom + gap - b.y) <= tolerance && horizontal) ||
    (Math.abs(bBottom + gap - a.y) <= tolerance && horizontal)
  )
}

/**
 * 「贴合排列」：所有组件统一尺寸后整齐平铺。
 *
 * 统一尺寸取全体最大值，保证每个组件的框一样大，视觉上成组。
 */
export function computeUniformLayout(
  items: DockTarget[],
  options: UniformLayoutOptions,
): DockTarget[] {
  if (items.length === 0) return []
  const { gap, columns, originX, originY, matchSize } = options
  const cols = Math.max(1, columns)
  const width = matchSize ? Math.max(...items.map((i) => i.width)) : 0
  const height = matchSize ? Math.max(...items.map((i) => i.height)) : 0
  return items.map((item, index) => ({
    id: item.id,
    x: originX + (index % cols) * ((matchSize ? width : item.width) + gap),
    y: originY + Math.floor(index / cols) * ((matchSize ? height : item.height) + gap),
    width: matchSize ? width : item.width,
    height: matchSize ? height : item.height,
  }))
}
