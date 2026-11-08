<script setup lang="ts">
/**
 * Android 顶部主导航页签
 *
 * 桌面用左侧栏承载曲库分类（全部歌曲 / 最近播放 / 收藏 / 艺术家 / 专辑 / 分轨 / 歌单），
 * 移动端侧栏隐藏后改由本组件以横向页签呈现：
 *  - 数据与顺序来自 useNavGroups，与桌面侧栏同源，不重复维护清单；
 *  - 当前页签自动滚到可视区中间，用户点一次就能看到前后相邻项，无需手动拖动。
 */
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { RouterLink, useRoute } from 'vue-router'

import { useNavGroups } from '../../composables/useNavGroups'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'

const route = useRoute()
const { sections } = useNavGroups()

/** 顶部页签只承载曲库分类；设置等底部项由顶栏齿轮进入 */
const items = computed(() =>
  sections.value
    .filter((section) => section.group === 'library')
    .flatMap((section) => section.items),
)

const navRef = ref<HTMLElement | null>(null)

function isCurrent(name: string): boolean {
  const parent = route.meta.parent
  return route.name === name || (typeof parent === 'string' && parent === name)
}

/** 把当前页签滚到横向滚动条的中间 */
function centerCurrent(): void {
  void nextTick(() => {
    navRef.value
      ?.querySelector<HTMLElement>('.mobile-nav__item--current')
      ?.scrollIntoView({ block: 'nearest', inline: 'center', behavior: 'smooth' })
  })
}

onMounted(centerCurrent)
watch(() => route.name, centerCurrent)
</script>

<template>
  <nav ref="navRef" class="mobile-nav" :aria-label="t('sidebar.mainNav')">
    <RouterLink
      v-for="item in items"
      :key="item.name"
      class="mobile-nav__item"
      :class="{ 'mobile-nav__item--current': isCurrent(item.name) }"
      :aria-current="isCurrent(item.name) ? 'page' : undefined"
      :to="item.path"
    >
      <Icon :name="item.icon" :size="16" />
      <span>{{ item.label }}</span>
    </RouterLink>
  </nav>
</template>

<style scoped>
.mobile-nav {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  gap: var(--space-2);
  padding: var(--space-2) var(--space-3);
  overflow-x: auto;
  overflow-y: hidden;
  background-color: var(--color-bg-sidebar);
  border-bottom: 1px solid var(--color-border-subtle);
  scrollbar-width: none;
  -webkit-overflow-scrolling: touch;
  /* 横向翻页更顺手：每屏吸附到一个页签 */
  scroll-snap-type: x proximity;
  /* 避让底部系统手势条（横屏或带手势条设备） */
  padding-bottom: env(safe-area-inset-bottom, 0px);
}

.mobile-nav::-webkit-scrollbar {
  display: none;
}

.mobile-nav__item {
  display: inline-flex;
  align-items: center;
  gap: var(--space-1);
  flex: 0 0 auto;
  min-height: 36px;
  padding: 0 var(--space-3);
  font-size: var(--font-size-xs);
  line-height: 1;
  color: var(--color-text-secondary);
  text-decoration: none;
  white-space: nowrap;
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-full);
  transition: var(--transition-colors);
  /* 与容器 scroll-snap 配合，整项作为吸附单元 */
  scroll-snap-align: start;
}

.mobile-nav__item:active {
  background-color: var(--color-bg-hover);
}

.mobile-nav__item--current {
  color: var(--color-brand);
  background-color: var(--color-bg-selected);
  border-color: var(--color-brand);
}

@media (prefers-reduced-motion: reduce) {
  .mobile-nav__item {
    transition: none;
  }
}
</style>
