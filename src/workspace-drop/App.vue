<script setup lang="ts">
/**
 * 全屏透明投放层
 *
 * 用户从模块库拖出模块时，这个窗口覆盖主显示器并接管指针事件；
 * 松手位置直接换算成屏幕逻辑坐标，创建独立桌面卡片窗口。
 * 整个屏幕都是放置区域，不再受工作台画布边界限制。
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { getCurrentWindow } from '@tauri-apps/api/window'

import { callCommand } from '../services/ipc'
import { getModuleDef } from '../lab/workspace/registry'
import { t } from '../i18n'
import Icon from '../components/common/Icon.vue'
import type { ModuleType } from '../lab/workspace/types'

const params = new URLSearchParams(window.location.search)
const type = (params.get('type') ?? '') as ModuleType
const offsetX = Number(params.get('offsetX') ?? 0) || 0
const offsetY = Number(params.get('offsetY') ?? 0) || 0

const def = computed(() => getModuleDef(type))
const pointerX = ref(0)
const pointerY = ref(0)
const hasPointer = ref(false)
let closing = false

async function closeOverlay(): Promise<void> {
  if (closing) return
  closing = true
  try {
    await callCommand('workspace_drop_overlay_close')
  } catch {
    /* 窗口可能已经关闭 */
  }
}

async function drop(e: PointerEvent): Promise<void> {
  if (closing) return
  const dpr = window.devicePixelRatio || 1
  let originX = window.screenX || 0
  let originY = window.screenY || 0
  try {
    const pos = await getCurrentWindow().outerPosition()
    originX = pos.x / dpr
    originY = pos.y / dpr
  } catch {
    /* 读不到窗口原点时退回 screenX/Y */
  }

  const size = def.value?.defaultSize ?? { width: 360, height: 260 }
  const id = `${type || 'module'}-${Date.now().toString(36)}-${Math.random()
    .toString(36)
    .slice(2, 6)}`
  // Tauri v2：结构体形参名是 payload，字段必须嵌套在 payload 键下
  await callCommand('workspace_widget_drop', {
    payload: {
      id,
      moduleType: type,
      x: Math.round(originX + e.clientX - offsetX),
      y: Math.round(originY + e.clientY - offsetY),
      width: size.width,
      height: size.height,
    },
  })
  await closeOverlay()
}

function onMove(e: PointerEvent): void {
  pointerX.value = e.clientX
  pointerY.value = e.clientY
  hasPointer.value = true
}

function onUp(e: PointerEvent): void {
  void drop(e).catch(() => {
    void closeOverlay()
  })
}

function onCancel(): void {
  void closeOverlay()
}

function onKeyDown(e: KeyboardEvent): void {
  if (e.key === 'Escape') void closeOverlay()
}

onMounted(() => {
  window.addEventListener('pointermove', onMove)
  window.addEventListener('pointerup', onUp)
  window.addEventListener('pointercancel', onCancel)
  window.addEventListener('keydown', onKeyDown)
  window.addEventListener('blur', onCancel)
})

onBeforeUnmount(() => {
  window.removeEventListener('pointermove', onMove)
  window.removeEventListener('pointerup', onUp)
  window.removeEventListener('pointercancel', onCancel)
  window.removeEventListener('keydown', onKeyDown)
  window.removeEventListener('blur', onCancel)
})
</script>

<template>
  <div class="drop-layer">
    <div
      v-if="hasPointer && def"
      class="drop-ghost"
      :style="{
        left: pointerX - offsetX + 'px',
        top: pointerY - offsetY + 'px',
      }"
    >
      <Icon :name="def.icon" :size="18" />
      <span class="drop-ghost__name">{{ t(def.nameKey) }}</span>
      <span class="drop-ghost__badge">{{ t('lab.workspace.desktopWidget') }}</span>
    </div>
  </div>
</template>

<style scoped>
.drop-layer {
  position: fixed;
  inset: 0;
  cursor: grabbing;
}
.drop-ghost {
  position: absolute;
  display: flex;
  align-items: center;
  gap: 8px;
  max-width: 260px;
  padding: 10px 14px;
  border: 1px solid var(--color-brand, #7a95ff);
  border-radius: 10px;
  background: var(--color-bg-elevated, rgba(30, 34, 44, 0.92));
  color: var(--color-brand, #7a95ff);
  box-shadow: 0 12px 36px rgba(0, 0, 0, 0.45);
  pointer-events: none;
  white-space: nowrap;
}
.drop-ghost__name {
  font-size: 12px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
}
.drop-ghost__badge {
  flex-shrink: 0;
  font-size: 9px;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.15));
}
</style>
