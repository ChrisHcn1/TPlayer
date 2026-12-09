<script setup lang="ts">
/**
 * 左侧 64px 极窄图标轨（琥珀金外壳·AmberShell）
 *
 * 替代默认侧栏的 icon-only 导航：只渲染图标，hover / 键盘聚焦时在右侧浮出
 * tooltip 文字；激活项（当前路由或其二级详情父项）用金色胶囊高亮。
 * 数据与默认侧栏同源（useNavGroups：路由 meta 驱动），曲库 / 工具组在上可滚动，
 * 底部固定组（设置等）钉在轨底，不随滚动位移。
 */
import { computed, ref } from 'vue'
import { RouterLink, useRoute } from 'vue-router'

import { useNavGroups, type NavItem } from '../../composables/useNavGroups'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'

const route = useRoute()
const { scrollSections, bottomItems } = useNavGroups()

/** 可滚动区（曲库 / 工具组）拍平成单一图标列 */
const scrollItems = computed<NavItem[]>(() =>
  scrollSections.value.flatMap((section) => section.items),
)

/** 当前项判定：命中自身，或命中其二级详情（详情路由 meta.parent 指向本项） */
function isCurrent(name: string): boolean {
  const parent = route.meta.parent
  return route.name === name || (typeof parent === 'string' && parent === name)
}

/* ---- tooltip：fixed 定位渲染在轨根，避免被滚动容器裁剪 ---- */
const tip = ref<{ label: string; x: number; y: number } | null>(null)

function showTip(event: MouseEvent | FocusEvent, label: string): void {
  const el = event.currentTarget
  if (!(el instanceof HTMLElement)) return
  const rect = el.getBoundingClientRect()
  tip.value = { label, x: rect.right + 10, y: rect.top + rect.height / 2 }
}

function hideTip(): void {
  tip.value = null
}
</script>

<template>
  <nav class="amber-rail" :aria-label="t('sidebar.mainNav')">
    <div class="amber-rail__scroll u-scroll">
      <RouterLink
        v-for="item in scrollItems"
        :key="item.name"
        class="amber-rail__item"
        :class="{ 'amber-rail__item--active': isCurrent(item.name) }"
        :aria-label="item.label"
        :aria-current="isCurrent(item.name) ? 'page' : undefined"
        :to="item.path"
        @mouseenter="showTip($event, item.label)"
        @mouseleave="hideTip"
        @focus="showTip($event, item.label)"
        @blur="hideTip"
      >
        <Icon :name="item.icon" :size="20" />
      </RouterLink>
    </div>

    <div class="amber-rail__footer">
      <RouterLink
        v-for="item in bottomItems"
        :key="item.name"
        class="amber-rail__item"
        :class="{ 'amber-rail__item--active': isCurrent(item.name) }"
        :aria-label="item.label"
        :aria-current="isCurrent(item.name) ? 'page' : undefined"
        :to="item.path"
        @mouseenter="showTip($event, item.label)"
        @mouseleave="hideTip"
        @focus="showTip($event, item.label)"
        @blur="hideTip"
      >
        <Icon :name="item.icon" :size="20" />
      </RouterLink>
    </div>

    <Transition name="amber-tip">
      <div
        v-if="tip"
        class="amber-rail__tip"
        :style="{ left: `${tip.x}px`, top: `${tip.y}px` }"
        aria-hidden="true"
      >
        {{ tip.label }}
      </div>
    </Transition>
  </nav>
</template>

<style scoped>
.amber-rail {
  position: relative;
  display: flex;
  flex-direction: column;
  height: 100%;
  min-width: 0;
  min-height: 0;
  padding: var(--space-2) var(--space-1);
  background-color: var(--color-bg-sidebar);
  border-right: 1px solid var(--color-border-subtle);
}

.amber-rail__scroll {
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-1);
  overflow-y: auto;
  overflow-x: hidden;
  scrollbar-width: none;
}

.amber-rail__scroll::-webkit-scrollbar {
  display: none;
}

.amber-rail__footer {
  flex: 0 0 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-1);
  padding-top: var(--space-2);
  margin-top: var(--space-1);
  border-top: 1px solid var(--color-border-subtle);
}

/* 金色胶囊：激活项以 brand 系 token 呈现（琥珀金界面开启时即琥珀金） */
.amber-rail__item {
  position: relative;
  display: flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 44px;
  height: 44px;
  color: var(--color-text-tertiary);
  border-radius: var(--radius-full);
  transition: var(--transition-colors);
}

.amber-rail__item:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.amber-rail__item--active {
  color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.amber-rail__item:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}

.amber-rail__tip {
  position: fixed;
  z-index: var(--z-tooltip);
  padding: 3px var(--space-2);
  font-size: var(--font-size-xs);
  line-height: var(--line-height-xs);
  color: var(--color-text-primary);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  box-shadow: var(--shadow-elevation-2);
  white-space: nowrap;
  pointer-events: none;
  transform: translateY(-50%);
}

.amber-tip-enter-active,
.amber-tip-leave-active {
  transition: var(--transition-opacity);
}

.amber-tip-enter-from,
.amber-tip-leave-to {
  opacity: 0;
}
</style>
