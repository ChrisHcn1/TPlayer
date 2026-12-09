/**
 * 模块库 → 画布 的拖拽逻辑（Pointer Events）
 *
 * 场景：从左侧模块库把功能卡片拖到画布上放置。
 * 画布内模块自身的拖动 / 缩放由 ModuleCard.vue 负责（走磁吸引擎）。
 */
import { ref } from 'vue'
import type { ModuleType } from './types'

export interface LibraryDragPayload {
  type: ModuleType
  /** 指针相对卡片左上角的偏移，放置时保持抓取位置 */
  grabX: number
  grabY: number
}

/** 模块库 → 画布 的拖拽状态（由 WorkspaceView 持有） */
export const libraryDrag = ref<{
  active: boolean
  type: ModuleType | null
  clientX: number
  clientY: number
  grabX: number
  grabY: number
}>({ active: false, type: null, clientX: 0, clientY: 0, grabX: 0, grabY: 0 })

let dragCleanup: (() => void) | null = null

/** 刚完成一次有效拖拽（抑制随后的 click 以免重复添加模块） */
let justDragged = false
export function wasLibraryDragged(): boolean {
  return justDragged
}

/** 从模块库开始拖拽 */
export function startLibraryDrag(
  payload: LibraryDragPayload,
  e: PointerEvent,
  onDrop: (type: ModuleType, clientX: number, clientY: number, grabX: number, grabY: number) => void,
): void {
  cancelLibraryDrag()
  justDragged = false
  let moved = false
  const startClientX = e.clientX
  const startClientY = e.clientY
  libraryDrag.value = {
    active: true,
    type: payload.type,
    clientX: e.clientX,
    clientY: e.clientY,
    grabX: payload.grabX,
    grabY: payload.grabY,
  }

  const onMove = (ev: PointerEvent) => {
    if (Math.abs(ev.clientX - startClientX) > 4 || Math.abs(ev.clientY - startClientY) > 4) {
      moved = true
    }
    libraryDrag.value.clientX = ev.clientX
    libraryDrag.value.clientY = ev.clientY
  }
  const onUp = (ev: PointerEvent) => {
    const { type, grabX, grabY } = libraryDrag.value
    cancelLibraryDrag()
    if (!moved || !type) return
    justDragged = true
    // 短暂窗口后清除标志，让下一次正常 click 生效
    setTimeout(() => {
      justDragged = false
    }, 0)
    onDrop(type, ev.clientX, ev.clientY, grabX, grabY)
  }
  window.addEventListener('pointermove', onMove)
  window.addEventListener('pointerup', onUp, { once: true })
  window.addEventListener('pointercancel', onUp, { once: true })
  dragCleanup = () => {
    window.removeEventListener('pointermove', onMove)
    window.removeEventListener('pointerup', onUp)
    window.removeEventListener('pointercancel', onUp)
  }
}

export function cancelLibraryDrag(): void {
  dragCleanup?.()
  dragCleanup = null
  libraryDrag.value = { active: false, type: null, clientX: 0, clientY: 0, grabX: 0, grabY: 0 }
}
