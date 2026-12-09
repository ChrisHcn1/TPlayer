/**
 * 磁吸对齐引擎回归测试
 *
 * 覆盖需求里的四个硬约束：
 *  1. 靠近设定距离内触发吸附（阈值可配置、边界明确）；
 *  2. 吸附只做平移 —— 尺寸绝不改变（「不因吸附而发生形变」）；
 *  3. 吸附后建立对齐 / 等宽 / 等高 / 等间距关系，供后续维持比例；
 *  4. 每轴独立择优，可同时命中 X 与 Y 对齐。
 */
import { describe, expect, it } from 'vitest'

import {
  DEFAULT_SNAP_CONFIG,
  anchorValue,
  anchorsOf,
  computeSnap,
  relationId,
  relationsFromSnap,
  solveAnchor,
  type Rect,
  type SnapConfig,
} from './snapping'

function cfg(patch: Partial<SnapConfig> = {}): SnapConfig {
  return { ...DEFAULT_SNAP_CONFIG, ...patch }
}

const target = { id: 'b', rect: { x: 100, y: 0, width: 120, height: 100 } }

describe('磁吸引擎 —— 锚点与求解', () => {
  it('锚点值与矩形几何一致', () => {
    const rect: Rect = { x: 10, y: 20, width: 100, height: 50 }
    expect(anchorValue(rect, 'left')).toBe(10)
    expect(anchorValue(rect, 'right')).toBe(110)
    expect(anchorValue(rect, 'centerX')).toBe(60)
    expect(anchorValue(rect, 'top')).toBe(20)
    expect(anchorValue(rect, 'bottom')).toBe(70)
    expect(anchorValue(rect, 'centerY')).toBe(45)
  })

  it('一个矩形暴露 4 条边 + 2 条中心线', () => {
    const kinds = anchorsOf({ x: 0, y: 0, width: 10, height: 10 }, 'm').map((a) => a.kind)
    expect(kinds.sort()).toEqual(['bottom', 'centerX', 'centerY', 'left', 'right', 'top'])
  })

  it('solveAnchor 只改位置，不改尺寸', () => {
    const rect: Rect = { x: 0, y: 0, width: 100, height: 50 }
    const solved = solveAnchor(rect, 'right', 200)
    expect(solved.x).toBe(100)
    expect(solved.width).toBe(100)
    expect(solved.height).toBe(50)
    const solved2 = solveAnchor(rect, 'bottom', 300)
    expect(solved2.y).toBe(250)
    expect(solved2.width).toBe(100)
  })

  it('关系 id 与方向无关，且不同类型不冲突', () => {
    expect(relationId('a', 'b', 'edge')).toBe(relationId('b', 'a', 'edge'))
    expect(relationId('a', 'b', 'edge')).not.toBe(relationId('a', 'b', 'gap'))
  })
})

describe('磁吸引擎 —— 吸附判定', () => {
  it('左边靠近目标左边时按距离对齐', () => {
    const dragging: Rect = { x: 105, y: 300, width: 200, height: 100 }
    const result = computeSnap(dragging, 'a', [target], cfg())
    expect(result.snapped).toBe(true)
    expect(result.dx).toBe(-5)
    expect(result.dy).toBe(0)
  })

  it('超出触发距离不吸附，阈值可配置', () => {
    const dragging: Rect = { x: 109, y: 300, width: 200, height: 100 }
    expect(computeSnap(dragging, 'a', [target], cfg({ threshold: 8 })).snapped).toBe(false)

    const loose = computeSnap(dragging, 'a', [target], cfg({ threshold: 12 }))
    expect(loose.snapped).toBe(true)
    expect(loose.dx).toBe(-9)
  })

  it('关闭磁吸后完全不吸附', () => {
    const dragging: Rect = { x: 105, y: 300, width: 200, height: 100 }
    const result = computeSnap(dragging, 'a', [target], cfg({ enabled: false }))
    expect(result.snapped).toBe(false)
    expect(result.dx).toBe(0)
    expect(result.dy).toBe(0)
  })

  it('中心线可独立开关', () => {
    // 目标：left 100 / right 300 / centerX 200
    // 拖动块：left 154 / right 254 / centerX 204 —— 边距均 > 阈值，仅中心线命中
    const centerTarget = { id: 'b', rect: { x: 100, y: 0, width: 200, height: 100 } }
    const dragging: Rect = { x: 154, y: 300, width: 100, height: 100 }

    const withCenter = computeSnap(dragging, 'a', [centerTarget], cfg({ snapCenter: true }))
    expect(withCenter.snapped).toBe(true)
    expect(withCenter.dx).toBe(-4)

    const withoutCenter = computeSnap(dragging, 'a', [centerTarget], cfg({ snapCenter: false }))
    expect(withoutCenter.snapped).toBe(false)
    expect(withoutCenter.dx).toBe(0)
  })

  it('X / Y 两轴各自择优，可同时命中（角对角对齐）', () => {
    const cornerTarget = { id: 'b', rect: { x: 100, y: 100, width: 200, height: 200 } }
    const dragging: Rect = { x: 104, y: 96, width: 100, height: 100 }
    const result = computeSnap(dragging, 'a', [cornerTarget], cfg())
    expect(result.dx).toBe(-4)
    expect(result.dy).toBe(4)
    expect(result.guides.length).toBe(2)
  })

  it('吸附结果只有位移，不含任何尺寸变化', () => {
    const dragging: Rect = { x: 105, y: 300, width: 200, height: 100 }
    const result = computeSnap(dragging, 'a', [target], cfg())
    expect(Object.keys(result).sort()).toEqual(
      ['candidate', 'candidates', 'dx', 'dy', 'guides', 'snapped'].sort(),
    )
    expect(result.candidates.every((c) => c.dx === 0 || c.dy === 0)).toBe(true)
  })

  it('等间距候选把模块推到目标间距上', () => {
    const gapTarget = { id: 'b', rect: { x: 0, y: 0, width: 100, height: 100 } }
    // 目标右边 100 + 间距 16 = 116，拖动块当前左边 112 → 需要右移 4px
    const dragging: Rect = { x: 112, y: 300, width: 50, height: 50 }
    const result = computeSnap(dragging, 'a', [gapTarget], cfg({ gapSize: 16 }))
    const gap = result.candidates.find((c) => c.kind === 'gap')
    expect(gap).toBeDefined()
    expect(gap!.dx).toBe(4)
    expect(gap!.details.gap).toBe(16)
  })
})

describe('磁吸引擎 —— 关系生成', () => {
  it('边对齐建立 edge 关系，并记录两侧锚点', () => {
    const dragging: Rect = { x: 105, y: 300, width: 200, height: 100 }
    const result = computeSnap(dragging, 'a', [target], cfg())
    const rels = relationsFromSnap('a', result, cfg())
    const edge = rels.find((r) => r.kind === 'edge')
    expect(edge).toBeDefined()
    expect(edge!.a).toBe('a')
    expect(edge!.b).toBe('b')
    expect(edge!.details.aEdge).toBe('left')
    expect(edge!.details.bEdge).toBe('left')
  })

  it('尺寸接近时建立等宽 / 等高关系', () => {
    const sameSize = { id: 'b', rect: { x: 0, y: 0, width: 200, height: 150 } }
    const dragging: Rect = { x: 500, y: 500, width: 200, height: 150 }
    const result = computeSnap(dragging, 'a', [sameSize], cfg())
    const rels = relationsFromSnap('a', result, cfg())
    expect(rels.find((r) => r.kind === 'sameWidth')?.details.ratio).toBe(1)
    expect(rels.find((r) => r.kind === 'sameHeight')?.details.ratio).toBe(1)
    // 尺寸关系本身不产生位移
    expect(result.dx).toBe(0)
    expect(result.dy).toBe(0)
  })

  it('关闭对应开关时不建立对应关系', () => {
    const sameSize = { id: 'b', rect: { x: 0, y: 0, width: 200, height: 150 } }
    const dragging: Rect = { x: 500, y: 500, width: 200, height: 150 }
    const config = cfg({ matchSize: false, uniformGap: false })
    const result = computeSnap(dragging, 'a', [sameSize], config)
    const rels = relationsFromSnap('a', result, config)
    expect(rels.find((r) => r.kind === 'sameWidth')).toBeUndefined()
    expect(rels.find((r) => r.kind === 'sameHeight')).toBeUndefined()
  })

  it('等间距关系规范化为「a 在左/上、b 在右/下」', () => {
    const gapTarget = { id: 'b', rect: { x: 0, y: 0, width: 100, height: 100 } }
    const dragging: Rect = { x: 112, y: 300, width: 50, height: 50 }
    const result = computeSnap(dragging, 'a', [gapTarget], cfg({ gapSize: 16 }))
    const rels = relationsFromSnap('a', result, cfg({ gapSize: 16 }))
    const gap = rels.find((r) => r.kind === 'gap')
    expect(gap).toBeDefined()
    expect(gap!.a).toBe('b')
    expect(gap!.b).toBe('a')
    expect(gap!.details.aEdge).toBe('right')
    expect(gap!.details.bEdge).toBe('left')
    expect(gap!.details.gap).toBe(16)
  })
})
