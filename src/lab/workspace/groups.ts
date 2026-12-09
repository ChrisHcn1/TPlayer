/**
 * 桌面小组件的贴合分组（纯函数）
 *
 * 贴合后的多个组件会合并成**一个**窗口：组长窗口内部用绝对定位渲染所有成员，
 * 成员不再各自拥有渲染进程。因此分组不能再依赖「有哪些窗口」，
 * 只能依赖布局里的组件矩形 —— 这也是重启后能原样恢复合并窗口的前提。
 *
 * 判定规则与后端 `is_docked` 一致：相邻边距离 ≈ 0（容差 6），且交叉轴有重叠。
 */
import { areDocked } from './docking'
import type { DockRect } from './docking'
import { getModuleDef } from './registry'

export interface GroupWidget extends DockRect {
  id: string
  /** 模块类型：合并窗口创建时需要用组长类型拼 URL */
  type: string
}

export interface WidgetGroup {
  /** 组长 id：组内最靠左上角的成员（x 最小，其次 y 最小，再按 id 保证确定性） */
  leader: string
  /** 全组成员 id（含组长） */
  members: string[]
}

/** 一组组件合并后占用的窗口矩形 + 需要渲染的成员 */
export interface MergedGroupWindow {
  /** 窗口 id 即组长 id */
  id: string
  moduleType: string
  x: number
  y: number
  width: number
  height: number
  members: string[]
}

export interface DesktopWindowSpec {
  id: string
  moduleType: string
  x: number
  y: number
  width: number
  height: number
}

/**
 * 把组件矩形夹到注册表的最小尺寸。
 * 合并窗口只负责容纳成员，绝不因为贴靠统一尺寸或历史布局而把某个组件压到内容高度以下；
 * 否则 .panel / .panel__body 的 overflow 会把超出的内容裁掉，看起来像内容被 WebView 吞掉。
 */
export function clampWidgetRect<T extends DockRect & { type: string }>(widget: T): T {
  const def = getModuleDef(widget.type as Parameters<typeof getModuleDef>[0])
  if (!def) return widget
  return {
    ...widget,
    width: Math.max(widget.width, def.minSize.width),
    height: Math.max(widget.height, def.minSize.height),
  }
}

/** 按贴合关系把组件划分成组（含单成员组） */
export function computeWidgetGroups(widgets: GroupWidget[]): WidgetGroup[] {
  const n = widgets.length
  const parent = Array.from({ length: n }, (_, i) => i)

  function find(i: number): number {
    let root = i
    while (parent[root] !== root) root = parent[root]
    while (parent[i] !== root) {
      const next = parent[i]
      parent[i] = root
      i = next
    }
    return root
  }

  for (let i = 0; i < n; i++) {
    for (let j = i + 1; j < n; j++) {
      if (areDocked(widgets[i], widgets[j])) {
        const ri = find(i)
        const rj = find(j)
        if (ri !== rj) parent[rj] = ri
      }
    }
  }

  const buckets = new Map<number, number[]>()
  for (let i = 0; i < n; i++) {
    const root = find(i)
    const list = buckets.get(root)
    if (list) list.push(i)
    else buckets.set(root, [i])
  }

  const groups: WidgetGroup[] = []
  for (const indexes of buckets.values()) {
    const leaderIndex = indexes.reduce((best, cur) => {
      const a = widgets[best]
      const b = widgets[cur]
      if (a.x !== b.x) return b.x < a.x ? cur : best
      if (a.y !== b.y) return b.y < a.y ? cur : best
      return b.id < a.id ? cur : best
    }, indexes[0])
    groups.push({
      leader: widgets[leaderIndex].id,
      members: indexes.map((i) => widgets[i].id),
    })
  }
  return groups
}

/** 找到某组件所在的组（无匹配返回 undefined） */
export function groupOf(groups: WidgetGroup[], id: string): WidgetGroup | undefined {
  return groups.find((g) => g.members.includes(id))
}

/**
 * 归一化合并窗口内部布局：夹取最小尺寸后重新排布，保证成员之间不重叠。
 * 直接夹取尺寸而不重排会让后一个面板被前一个盖住，表现为内容“被吞掉”。
 */
export function normalizeGroupRects<T extends DockRect & { type: string; id: string }>(
  members: T[],
): T[] {
  if (members.length === 0) return []
  const clamped = members.map((m) => clampWidgetRect(m))
  const sorted = [...clamped].sort((a, b) => (a.y !== b.y ? a.y - b.y : a.x - b.x))
  const rows: T[][] = []
  for (const m of sorted) {
    const row = rows[rows.length - 1]
    if (row && Math.abs(row[0].y - m.y) <= 6) row.push(m)
    else rows.push([m])
  }
  const result: T[] = []
  let y = 0
  for (const row of rows) {
    const byX = [...row].sort((a, b) => a.x - b.x)
    let x = 0
    let rowHeight = 0
    for (const m of byX) {
      result.push({ ...m, x, y })
      x += m.width
      rowHeight = Math.max(rowHeight, m.height)
    }
    y += rowHeight
  }
  return result
}

/** 一组的包围盒 + 组长类型 */
export function mergedGroupWindow(
  group: WidgetGroup,
  widgets: GroupWidget[],
): MergedGroupWindow | null {
  const rawMembers = group.members
    .map((id) => widgets.find((w) => w.id === id))
    .filter((w): w is GroupWidget => Boolean(w))
  if (rawMembers.length === 0) return null
  // 窗口位置保留贴合组的原始屏幕坐标原点，避免被内部重排清零
  const originX = Math.min(...rawMembers.map((m) => m.x))
  const originY = Math.min(...rawMembers.map((m) => m.y))
  const laidOut = normalizeGroupRects(rawMembers)
  if (laidOut.length === 0) return null
  const members = laidOut
  const right = Math.max(...members.map((m) => m.x + m.width))
  const bottom = Math.max(...members.map((m) => m.y + m.height))
  const leader = members.find((m) => m.id === group.leader) ?? members[0]
  return {
    id: leader.id,
    moduleType: leader.type,
    x: originX,
    y: originY,
    width: right,
    height: bottom,
    members: members.map((m) => m.id),
  }
}

/**
 * 由组件矩形推导「期望的窗口清单」。
 *
 * 一组贴合组件只对应一个窗口（组长窗口），因此窗口数量通常远少于组件数量 ——
 * 这正是降低内存的关键：每减少一个窗口就少一个 WebView2 渲染进程。
 */
export function buildDesiredWindows(widgets: GroupWidget[]): DesktopWindowSpec[] {
  return computeWidgetGroups(widgets)
    .map((group) => mergedGroupWindow(group, widgets))
    .filter((w): w is MergedGroupWindow => Boolean(w))
    .map(({ id, moduleType, x, y, width, height }) => ({
      id,
      moduleType,
      x: Math.round(x),
      y: Math.round(y),
      width: Math.round(width),
      height: Math.round(height),
    }))
}
