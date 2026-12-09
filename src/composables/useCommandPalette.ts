/**
 * 全局命令浮层（Ctrl+K / ⌘+K）开关单例（DESIGN §2.4）
 */
import { ref } from 'vue'

const isOpen = ref(false)
/** 打开时预填的查询串；`/help` 用它直接展示全部命令 */
const initialQuery = ref('')
/** 每次打开自增，保证已打开状态下再次 openWith 也能重置查询 */
const openSequence = ref(0)

function open(): void {
  initialQuery.value = ''
  openSequence.value += 1
  isOpen.value = true
}

function openWith(query: string): void {
  initialQuery.value = query
  openSequence.value += 1
  isOpen.value = true
}

function close(): void {
  isOpen.value = false
}

function toggle(): void {
  initialQuery.value = ''
  openSequence.value += 1
  isOpen.value = !isOpen.value
}

export function useCommandPalette() {
  return { isOpen, initialQuery, openSequence, open, openWith, close, toggle }
}
