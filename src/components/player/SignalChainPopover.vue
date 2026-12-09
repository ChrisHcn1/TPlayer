<script setup lang="ts">
/**
 * 播放信号链入口按钮 + 弹出面板（桌面播放条用）
 *
 * 点击 info 图标切换弹出 SignalChainPanel；点击面板外部 / Esc 关闭。
 * 面板本身复用 SignalChainPanel（纯展示，含当前曲目响度详情）。
 */
import { defineAsyncComponent, onBeforeUnmount, ref } from 'vue'

import Icon from '../common/Icon.vue'
const SignalChainPanel = defineAsyncComponent(() => import('./SignalChainPanel.vue'))
import { t } from '../../i18n'

const open = ref(false)
const root = ref<HTMLElement | null>(null)

function onDocumentPointerDown(event: PointerEvent): void {
  if (!open.value) return
  if (root.value?.contains(event.target as Node)) return
  open.value = false
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') open.value = false
}

document.addEventListener('pointerdown', onDocumentPointerDown)
document.addEventListener('keydown', onKeydown)
onBeforeUnmount(() => {
  document.removeEventListener('pointerdown', onDocumentPointerDown)
  document.removeEventListener('keydown', onKeydown)
})
</script>

<template>
  <div ref="root" class="signal-popover">
    <button
      type="button"
      class="side-btn"
      :class="{ 'side-btn--active': open }"
      :aria-label="t('chain.open')"
      :title="t('chain.open')"
      :aria-expanded="open"
      @click="open = !open"
    >
      <Icon name="info" :size="18" />
    </button>
    <div v-if="open" class="signal-popover__panel">
      <div class="signal-popover__head">{{ t('chain.title') }}</div>
      <SignalChainPanel :show-loudness="true" compact />
    </div>
  </div>
</template>

<style scoped>
.signal-popover {
  position: relative;
  flex: 0 0 auto;
}

.signal-popover__panel {
  position: absolute;
  bottom: calc(100% + var(--space-2));
  right: 0;
  width: min(420px, 80vw);
  max-height: 60vh;
  overflow-y: auto;
  padding: var(--space-3);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
  background-color: var(--color-bg-elevated, var(--color-bg-hover));
  box-shadow: var(--shadow-elevation-2);
  z-index: var(--z-dropdown, 30);
  scrollbar-width: thin;
}

.signal-popover__head {
  margin-bottom: var(--space-2);
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
}
</style>
