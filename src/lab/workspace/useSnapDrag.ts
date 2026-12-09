/**
 * 磁吸拖拽会话 —— 模块级共享状态
 *
 * 为什么不用 store 里的 geometry 实时驱动：
 * 拖拽每帧都改 store 会触发整棵组件树重渲染，卡片多时容易掉帧。
 * 这里改为「DOM transform 直改 + store 落定提交」：
 *  - 拖动中：只改 style.transform，零 Vue 更新，天然顺滑；
 *  - 吸附判定：每帧用 computeSnap 实时算，命中即刻出参考线；
 *  - 松手时：把最终坐标一次性写回 store，并固化比例关系。
 */
import { ref } from 'vue'
import type { SnapGuide } from './snapping'

/** 拖拽会话状态（同一时刻只有一个拖拽，全局共享一份） */
export const snapDrag = ref<{
  /** 是否正在拖拽 */
  active: boolean
  /** 被拖动的模块 id */
  moduleId: string | null
  /** 当前是否命中吸附 */
  snapped: boolean
  /** 实时参考线 */
  guides: SnapGuide[]
  /** 被拖动模块的 id → 其关联模块的实时偏移（联动移动预览） */
  partnerOffsets: Record<string, { dx: number; dy: number }>
}>({
  active: false,
  moduleId: null,
  snapped: false,
  guides: [],
  partnerOffsets: {},
})

/** 画布容器 ref（用于查询关联模块的 DOM 以施加联动位移） */
let canvasEl: HTMLElement | null = null
export function registerCanvas(el: HTMLElement | null): void {
  canvasEl = el
}

/** 取画布容器（用于判断卡片是否被拖出画布边界） */
export function getCanvasElement(): HTMLElement | null {
  return canvasEl
}

/** 找到某模块的 DOM 元素 */
export function moduleElement(id: string): HTMLElement | null {
  return canvasEl?.querySelector<HTMLElement>(`[data-module-id="${CSS.escape(id)}"]`) ?? null
}

/** 重置会话 */
export function resetSnapDrag(): void {
  snapDrag.value = {
    active: false,
    moduleId: null,
    snapped: false,
    guides: [],
    partnerOffsets: {},
  }
}

/**
 * 给模块施加临时位移（拖拽预览用，不写 store）。
 */
export function applyTransform(id: string, dx: number, dy: number): void {
  const el = moduleElement(id)
  if (!el) return
  el.style.transform = dx === 0 && dy === 0 ? '' : `translate3d(${dx}px, ${dy}px, 0)`
}

/** 清除某模块的临时位移 */
export function clearTransform(id: string): void {
  const el = moduleElement(id)
  if (el) el.style.transform = ''
}

/** 清除所有临时位移 */
export function clearAllTransforms(ids: string[]): void {
  for (const id of ids) clearTransform(id)
}
