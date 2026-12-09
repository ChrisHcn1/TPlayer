/**
 * 桌面组件贴靠计算回归测试
 *
 * 覆盖三条用户可见契约：
 *  1. 拖动靠近其它组件（48px 内或轻微重叠）就磁性贴边，不留缝；
 *  2. 左右贴合统一高度、上下贴合统一宽度；
 *  3. 贴合判定与后端一致，「贴合排列」按统一尺寸整齐平铺。
 */
import { describe, expect, it } from 'vitest'

import {
  areDocked,
  computeDock,
  computeUniformLayout,
  DEFAULT_DOCK_OPTIONS,
} from './docking'

const OPTIONS = DEFAULT_DOCK_OPTIONS

describe('桌面组件贴靠计算', () => {
  it('默认靠近即吸附，且贴合后不留缝', () => {
    expect(DEFAULT_DOCK_OPTIONS.threshold).toBe(48)
    expect(DEFAULT_DOCK_OPTIONS.gap).toBe(0)

    const other = { id: 'a', x: 100, y: 100, width: 300, height: 200 }
    // 右侧还有 30px 空隙 → 磁性贴边到 400
    const near = computeDock(
      { x: 430, y: 100, width: 300, height: 200 },
      [other],
      DEFAULT_DOCK_OPTIONS,
    )
    expect(near.snapped).toBe(true)
    expect(near.x).toBe(400)

    // 空隙 60px（超过阈值，且没有重叠）→ 不贴
    const far = computeDock(
      { x: 460, y: 100, width: 300, height: 200 },
      [other],
      DEFAULT_DOCK_OPTIONS,
    )
    expect(far.snapped).toBe(false)
    expect(far.x).toBe(460)
  })

  it('靠近左侧组件时贴到它右边，并统一高度与顶边', () => {
    const other = { id: 'a', x: 100, y: 100, width: 300, height: 200 }
    const rect = { x: 430, y: 120, width: 320, height: 200 }
    const out = computeDock(rect, [other], OPTIONS)
    expect(out.snapped).toBe(true)
    expect(out.anchorId).toBe('a')
    // 贴边：x = a 的右边（无缝隙）
    expect(out.x).toBe(400)
    // 左右贴合只统一高度，宽度保持不变
    expect(out.width).toBe(320)
    expect(out.height).toBe(200)
    // 顶边与 a 对齐
    expect(out.y).toBe(100)
  })

  it('已经轻微压住目标也会吸附对齐', () => {
    const other = { id: 'a', x: 100, y: 100, width: 300, height: 200 }
    // 左侧压住目标 20px
    const out = computeDock(
      { x: 390, y: 120, width: 300, height: 200 },
      [other],
      OPTIONS,
    )
    expect(out.snapped).toBe(true)
    expect(out.x).toBe(400)
    expect(out.y).toBe(100)
  })

  it('左右贴合统一高度，上下贴合统一宽度', () => {
    const other = { id: 'a', x: 100, y: 100, width: 300, height: 180 }

    const beside = computeDock(
      { x: 120, y: 310, width: 240, height: 260 },
      [other],
      OPTIONS,
    )
    expect(beside.snapped).toBe(true)
    // 下方贴合 → 宽度与 a 一致，高度保持自身
    expect(beside.width).toBe(300)
    expect(beside.height).toBe(260)
    expect(beside.x).toBe(100)
    expect(beside.y).toBe(280)

    const side = computeDock(
      { x: 420, y: 140, width: 260, height: 240 },
      [other],
      OPTIONS,
    )
    expect(side.snapped).toBe(true)
    // 右侧贴合 → 高度与 a 一致，宽度保持自身
    expect(side.height).toBe(180)
    expect(side.width).toBe(260)
    expect(side.y).toBe(100)
    expect(side.x).toBe(400)
  })

  it('靠近下方组件时贴到它下面，并统一宽度', () => {
    const other = { id: 'b', x: 200, y: 400, width: 300, height: 260 }
    const rect = { x: 220, y: 690, width: 320, height: 200 }
    const out = computeDock(rect, [other], OPTIONS)
    expect(out.snapped).toBe(true)
    expect(out.anchorId).toBe('b')
    expect(out.y).toBe(660)
    expect(out.x).toBe(200)
    expect(out.width).toBe(300)
    expect(out.height).toBe(200)
  })

  it('距离过远时不触发贴靠', () => {
    const other = { id: 'c', x: 0, y: 0, width: 300, height: 200 }
    const rect = { x: 900, y: 700, width: 300, height: 200 }
    const out = computeDock(rect, [other], DEFAULT_DOCK_OPTIONS)
    expect(out.snapped).toBe(false)
    expect(out.anchorId).toBeNull()
    expect(out.x).toBe(rect.x)
    expect(out.y).toBe(rect.y)
  })

  it('多个候选时选择最贴近的一个', () => {
    const near = { id: 'near', x: 0, y: 0, width: 300, height: 200 }
    const far = { id: 'far', x: 0, y: 400, width: 320, height: 200 }
    // near 的右边缘落点 300，far 的落点 320，当前位置 300 → 贴 near
    const rect = { x: 300, y: 60, width: 300, height: 200 }
    const out = computeDock(rect, [near, far], OPTIONS)
    expect(out.anchorId).toBe('near')
    expect(out.x).toBe(300)
  })

  it('贴合判定：边缘相接且另一轴重叠才算贴合', () => {
    const a = { x: 0, y: 0, width: 300, height: 200 }
    const docked = { x: 300, y: 40, width: 300, height: 200 }
    const far = { x: 400, y: 40, width: 300, height: 200 }
    expect(areDocked(a, docked)).toBe(true)
    expect(areDocked(a, far)).toBe(false)
  })

  it('贴合排列：统一尺寸后整齐平铺', () => {
    const items = [
      { id: 'a', x: 0, y: 0, width: 300, height: 200 },
      { id: 'b', x: 0, y: 0, width: 320, height: 260 },
      { id: 'c', x: 0, y: 0, width: 300, height: 200 },
    ]
    const layout = computeUniformLayout(items, {
      gap: 8,
      columns: 2,
      originX: 24,
      originY: 24,
      matchSize: true,
    })
    expect(layout).toHaveLength(3)
    // 统一为最大尺寸
    expect(layout[0].width).toBe(320)
    expect(layout[0].height).toBe(260)
    // 两列平铺，第三行换行
    expect(layout[0].x).toBe(24)
    expect(layout[0].y).toBe(24)
    expect(layout[1].x).toBe(352)
    expect(layout[1].y).toBe(24)
    expect(layout[2].x).toBe(24)
    expect(layout[2].y).toBe(292)
  })
})
