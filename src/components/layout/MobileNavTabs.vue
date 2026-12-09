<script setup lang="ts">
/**
 * 曲库导航页签（移动端顶部 / 桌面左侧栏共用）
 *
 * 视觉皮肤由设置 settings.skin 控制：
 *  - classic（默认）：经典胶囊（图标 + 文字的 pill），与原始界面一致；
 *  - vinyl：黑胶封套风（方形/条状封套 + 唱片从唱片侧开口探出，选中抽出）。
 *
 * orientation="row"    → 移动端顶部横向页签（侧栏隐藏后承载曲库分类）；
 * orientation="column" → 桌面左侧栏竖向封套卡（曲库分类落在左侧，与顶栏二选一），
 *                       折叠（64px 图标轨）时退化为「小唱片图标」。
 *
 * 数据与顺序来自 useNavGroups，与桌面侧栏同源，不重复维护清单。
 * 配色全部走 theme.css 语义 token，浅色主题下为浅封套 + 深色唱片 + 彩色中心标。
 */
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { RouterLink, useRoute } from 'vue-router'

import { useNavGroups } from '../../composables/useNavGroups'
import { useLayout } from '../../composables/useLayout'
import { useSettingsStore } from '../../stores/settings'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'

const props = withDefaults(
  defineProps<{
    /** row = 移动端顶部横向页签；column = 桌面左侧竖向封套卡 */
    orientation?: 'row' | 'column'
  }>(),
  { orientation: 'row' },
)

const route = useRoute()
const { sections } = useNavGroups()
const { isSidebarCollapsed } = useLayout()
const settingsStore = useSettingsStore()

const isVinyl = computed(() => settingsStore.skin === 'vinyl')
const isColumn = computed(() => props.orientation === 'column')
const collapsed = computed(() => isColumn.value && isSidebarCollapsed.value)

/** 顶部/左侧页签只承载曲库分类；设置等底部项由侧栏或顶栏齿轮进入 */
const items = computed(() =>
  sections.value
    .filter((section) => section.group === 'library')
    .flatMap((section) => section.items),
)

/**
 * 每个封套后唱片的中心标签配色（语义固定，位置变化也不串色）。
 * 只引用 theme.css 的语义 token，组件内不写死任何色值。
 */
const TAB_ACCENTS: Record<string, string> = {
  songs: 'var(--color-tab-1)',
  recent: 'var(--color-tab-2)',
  favorites: 'var(--color-tab-3)',
  artists: 'var(--color-tab-4)',
  albums: 'var(--color-tab-5)',
  cue: 'var(--color-tab-6)',
  playlists: 'var(--color-tab-7)',
}

/** 把配色以 CSS 变量注入，唱片中心标签统一消费 --tab-accent */
function tabStyle(name: string): Record<string, string> {
  return { '--tab-accent': TAB_ACCENTS[name] ?? 'var(--color-tab-1)' }
}

const navRef = ref<HTMLElement | null>(null)

function isCurrent(name: string): boolean {
  const parent = route.meta.parent
  return route.name === name || (typeof parent === 'string' && parent === name)
}

/** 把当前页签滚到可视区中间（横向=inline，竖向=block） */
function centerCurrent(): void {
  void nextTick(() => {
    const el = navRef.value?.querySelector<HTMLElement>('.mobile-nav__item--current')
    if (!el) return
    el.scrollIntoView({
      block: isColumn.value ? 'center' : 'nearest',
      inline: isColumn.value ? 'nearest' : 'center',
      behavior: 'smooth',
    })
  })
}

onMounted(centerCurrent)
watch(() => route.name, centerCurrent)
</script>

<template>
  <nav
    ref="navRef"
    class="mobile-nav"
    :class="[
      `mobile-nav--${orientation}`,
      isVinyl ? 'mobile-nav--vinyl' : 'mobile-nav--classic',
      collapsed ? 'mobile-nav--collapsed' : '',
    ]"
    :aria-label="t('sidebar.mainNav')"
  >
    <RouterLink
      v-for="item in items"
      :key="item.name"
      class="mobile-nav__item"
      :class="{ 'mobile-nav__item--current': isCurrent(item.name) }"
      :style="isVinyl ? tabStyle(item.name) : {}"
      :aria-current="isCurrent(item.name) ? 'page' : undefined"
      :title="item.label"
      :to="item.path"
    >
      <!-- 黑胶封套：封套后藏黑胶圆盘，唱片侧开口透出，选中抽出一半 -->
      <template v-if="isVinyl">
        <span class="mobile-nav__vinyl" aria-hidden="true">
          <Icon class="mobile-nav__vinyl-icon" :name="item.icon" :size="isColumn && !collapsed ? 13 : 15" />
        </span>
        <span class="mobile-nav__face">
          <Icon class="mobile-nav__icon" :name="item.icon" :size="isColumn && !collapsed ? 16 : 15" />
          <span class="mobile-nav__label">{{ item.label }}</span>
        </span>
      </template>
      <!-- 经典胶囊：图标 + 文字 -->
      <template v-else>
        <Icon :name="item.icon" :size="16" />
        <span>{{ item.label }}</span>
      </template>
    </RouterLink>
  </nav>
</template>

<style scoped>
.mobile-nav {
  /* 尺寸 / 抽出量（仅黑胶皮肤使用） */
  --sleeve: 60px;
  --sleeve-overlap: -12px;
  --vinyl-peek-idle: 16px;
  --vinyl-peek-active: 34px;
  /* 竖向（左侧栏）专用 */
  --vinyl-size-col: 44px;
  --vinyl-x-col: 40px;
  --vinyl-peek-idle-col: 14px;
  --vinyl-peek-active-col: 30px;

  display: flex;
  flex: 0 0 auto;
  position: relative;
  scrollbar-width: none;
  -webkit-overflow-scrolling: touch;
}

.mobile-nav::-webkit-scrollbar {
  display: none;
}

/* ============ 布局（row=横向顶栏 / column=竖向封套卡） ============ */
.mobile-nav--row {
  align-items: flex-end;
  /* 顶部留出「抽出量」高度，唱片上移时仍落在容器内 */
  padding: var(--vinyl-peek-active) var(--space-3) 0;
  overflow-x: auto;
  overflow-y: hidden;
  background-color: var(--color-bg-sidebar);
  border-bottom: 1px solid var(--color-border-subtle);
  scroll-snap-type: x proximity;
  /* 避让底部系统手势条（横屏或带手势条设备） */
  padding-bottom: env(safe-area-inset-bottom, 0px);
}

.mobile-nav--column {
  flex-direction: column;
  align-items: stretch;
  padding: 0 var(--space-1);
  overflow-y: auto;
  overflow-x: hidden;
  gap: var(--space-2);
  scroll-snap-type: y proximity;
}

.mobile-nav--row .mobile-nav__item {
  width: var(--sleeve);
  height: var(--sleeve);
  margin-left: var(--sleeve-overlap);
}

.mobile-nav--row .mobile-nav__item:first-child {
  margin-left: 0;
}

.mobile-nav--column .mobile-nav__item {
  width: 100%;
  height: 52px;
  margin-left: 0;
}

/* 单项通用基底 */
.mobile-nav__item {
  position: relative;
  flex: 0 0 auto;
  text-decoration: none;
  border-radius: var(--radius-sm);
  z-index: 1;
  transition:
    transform var(--duration-fast) var(--ease-standard),
    box-shadow var(--duration-fast) var(--ease-standard),
    filter var(--duration-fast) var(--ease-standard),
    background-color var(--duration-fast) var(--ease-standard),
    color var(--duration-fast) var(--ease-standard),
    border-color var(--duration-fast) var(--ease-standard);
}

/* ============ 经典皮肤：胶囊 ============ */
.mobile-nav--classic {
  align-items: center;
  gap: var(--space-2);
}

.mobile-nav--classic .mobile-nav__item {
  display: inline-flex;
  align-items: center;
  gap: var(--space-1);
  min-height: 36px;
  padding: 0 var(--space-3);
  font-size: var(--font-size-xs);
  line-height: 1;
  color: var(--color-text-secondary);
  white-space: nowrap;
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-full);
  scroll-snap-align: start;
}

.mobile-nav--classic .mobile-nav__item:active {
  background-color: var(--color-bg-hover);
}

.mobile-nav--classic .mobile-nav__item--current {
  color: var(--color-brand);
  background-color: var(--color-bg-selected);
  border-color: var(--color-brand);
}

/* ============ 黑胶皮肤：封套卡 ============ */
.mobile-nav--vinyl .mobile-nav__item {
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  box-shadow: var(--shadow-elevation-1);
  filter: brightness(0.98);
}

.mobile-nav--vinyl .mobile-nav__item:hover {
  filter: brightness(1.03);
}

.mobile-nav--vinyl .mobile-nav__item:active {
  filter: brightness(0.95);
}

.mobile-nav--vinyl .mobile-nav__item:focus-visible {
  outline: 2px solid var(--color-focus-ring);
  outline-offset: 2px;
}

/* 黑胶圆盘：同心纹 + 中心彩色标签（= 该页签配色）。黑胶本就深色，浅色主题下为深唱片，符合直觉 */
.mobile-nav--vinyl .mobile-nav__vinyl {
  position: absolute;
  left: 50%;
  top: calc(-1 * var(--vinyl-peek-idle));
  width: var(--sleeve);
  height: var(--sleeve);
  transform: translateX(-50%);
  border-radius: 50%;
  background:
    repeating-radial-gradient(
      circle at center,
      rgba(255, 255, 255, 0.06) 0 1px,
      transparent 1px 3px
    ),
    radial-gradient(
      circle at center,
      var(--tab-accent) 0 28%,
      #1b1c22 29% 34%,
      #0c0d11 35% 100%
    );
  /* 细高光环：保证深色唱片在深色主题下也有轮廓 */
  box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.12), 0 2px 6px rgba(0, 0, 0, 0.45);
  /* 藏在封套之下：封套正面盖住盘体，只露上缘一截（与相邻封套堆叠） */
  z-index: -1;
  transition: top var(--duration-base) var(--ease-standard);
}

/* 封套正面：不透明，盖住盘体、承载图标与文字 */
.mobile-nav--vinyl .mobile-nav__face {
  position: relative;
  z-index: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 3px;
  width: 100%;
  height: 100%;
  padding: 12px 4px 4px;
  text-align: center;
  border-radius: var(--radius-sm);
  background-color: var(--color-bg-elevated);
  color: var(--color-text-primary);
  /* 唱片侧开口：顶部居中的半圆形镂空，透出封套后的黑胶（唱片从此处抽出） */
  -webkit-mask: radial-gradient(
    circle 9px at 50% 0,
    transparent 0 calc(9px - 0.5px),
    #000 7px
  );
  mask: radial-gradient(
    circle 9px at 50% 0,
    transparent 0 calc(9px - 0.5px),
    #000 7px
  );
}

/* 竖向：内容左对齐（图标 + 文字一行），开口对齐到图标上方（唱片侧） */
.mobile-nav--vinyl.mobile-nav--column .mobile-nav__face {
  flex-direction: row;
  justify-content: flex-start;
  gap: 8px;
  padding: 0 12px;
  text-align: left;
  -webkit-mask: radial-gradient(
    circle 9px at var(--vinyl-x-col) 0,
    transparent 0 calc(9px - 0.5px),
    #000 7px
  );
  mask: radial-gradient(
    circle 9px at var(--vinyl-x-col) 0,
    transparent 0 calc(9px - 0.5px),
    #000 7px
  );
}

.mobile-nav--vinyl .mobile-nav__icon {
  flex: 0 0 auto;
}

/* 唱片中心标签上的图标（图片黑胶）：深色图标压在彩色标签上，透过封套开口可见 */
.mobile-nav--vinyl .mobile-nav__vinyl-icon {
  position: absolute;
  left: 50%;
  top: 50%;
  transform: translate(-50%, -50%);
  color: var(--color-bg-base);
}

.mobile-nav--vinyl .mobile-nav__label {
  font-size: 11px;
  font-weight: 600;
  line-height: 1.15;
  color: var(--color-text-primary);
  overflow: hidden;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
}

.mobile-nav--vinyl.mobile-nav--column .mobile-nav__label {
  font-size: var(--font-size-base);
  -webkit-line-clamp: 1;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* 唱片定位：横向居中 / 竖向左上（与开口对齐） */
.mobile-nav--vinyl.mobile-nav--column .mobile-nav__vinyl {
  left: var(--vinyl-x-col);
  transform: translateX(-50%);
  width: var(--vinyl-size-col);
  height: var(--vinyl-size-col);
  top: calc(-1 * var(--vinyl-peek-idle-col));
}

/* 选中：同色描边 + 浮起，唱片上移抽出一半露出中心标 */
.mobile-nav--vinyl .mobile-nav__item--current {
  filter: none;
  background-color: color-mix(in srgb, var(--tab-accent) 10%, var(--color-bg-elevated));
  box-shadow:
    0 0 0 2px var(--tab-accent),
    var(--shadow-elevation-2);
}

.mobile-nav--vinyl.mobile-nav--row .mobile-nav__item--current {
  transform: translateY(-4px);
}

.mobile-nav--vinyl.mobile-nav--row .mobile-nav__item--current .mobile-nav__vinyl {
  top: calc(-1 * var(--vinyl-peek-active));
}

.mobile-nav--vinyl.mobile-nav--column .mobile-nav__item--current .mobile-nav__vinyl {
  top: calc(-1 * var(--vinyl-peek-active-col));
}

/* ============ 折叠态：退化为小唱片图标 ============ */
.mobile-nav--collapsed {
  gap: var(--space-2);
}

.mobile-nav--collapsed .mobile-nav__face {
  display: none;
}

.mobile-nav--collapsed .mobile-nav__item {
  height: 44px;
  background-color: transparent;
  border-color: transparent;
  box-shadow: none;
  filter: none;
}

.mobile-nav--collapsed .mobile-nav__item--current {
  background-color: var(--color-bg-selected);
  box-shadow: none;
}

.mobile-nav--collapsed .mobile-nav__vinyl {
  left: 50%;
  top: 50%;
  transform: translate(-50%, -50%);
  width: 38px;
  height: 38px;
  z-index: 0;
  /* 折叠态：彩色唱片（分类色为主）+ 分类图标，一眼可辨 */
  background:
    repeating-radial-gradient(
      circle at center,
      rgba(255, 255, 255, 0.1) 0 1px,
      transparent 1px 3px
    ),
    radial-gradient(
      circle at center,
      var(--tab-accent) 0 60%,
      #0c0d11 61% 100%
    );
}

.mobile-nav--collapsed .mobile-nav__vinyl-icon {
  width: 16px;
  height: 16px;
  color: var(--color-text-primary);
}

/* ============ 展开态（左侧栏）：一枚完整可见的唱片 + 文字 ============ */
.mobile-nav--vinyl.mobile-nav--column .mobile-nav__item {
  display: flex;
  align-items: center;
  height: 56px;
  padding-left: 8px;
  gap: 10px;
}

.mobile-nav--vinyl.mobile-nav--column .mobile-nav__vinyl {
  position: relative;
  left: auto;
  top: auto;
  transform: none;
  flex: 0 0 auto;
  width: 38px;
  height: 38px;
  z-index: 0;
  background:
    repeating-radial-gradient(
      circle at center,
      rgba(255, 255, 255, 0.07) 0 1px,
      transparent 1px 3px
    ),
    radial-gradient(
      circle at center,
      var(--tab-accent) 0 36%,
      #1b1c22 37% 42%,
      #0c0d11 43% 100%
    );
  box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.12), 0 2px 6px rgba(0, 0, 0, 0.45);
}

.mobile-nav--vinyl.mobile-nav--column .mobile-nav__face {
  position: relative;
  z-index: 1;
  flex: 1 1 auto;
  width: auto;
  height: auto;
  flex-direction: row;
  justify-content: flex-start;
  padding: 0 12px 0 0;
  background-color: transparent;
  -webkit-mask: none;
  mask: none;
  text-align: left;
  overflow: hidden;
}

/* 唱片已自带图标，文字区不再重复图标 */
.mobile-nav--vinyl.mobile-nav--column .mobile-nav__face .mobile-nav__icon {
  display: none;
}

/* 选中：仅给唱片一圈同色描边，不再铺满整块底色 */
.mobile-nav--vinyl.mobile-nav--column .mobile-nav__item--current {
  background-color: var(--color-bg-elevated);
  box-shadow: inset 0 0 0 1px var(--tab-accent), var(--shadow-elevation-1);
}

.mobile-nav--vinyl.mobile-nav--column .mobile-nav__item--current .mobile-nav__vinyl {
  top: auto;
  box-shadow:
    0 0 0 2px var(--tab-accent),
    0 2px 8px rgba(0, 0, 0, 0.5);
}

/* ============ 折叠态（左侧栏图标轨）：完整放大的唱片，居中 ============ */
.mobile-nav--collapsed.mobile-nav--column .mobile-nav__item {
  justify-content: center;
  height: 52px;
  padding-left: 0;
  gap: 0;
}

.mobile-nav--collapsed.mobile-nav--column .mobile-nav__vinyl {
  width: 44px;
  height: 44px;
  left: auto;
  top: auto;
  transform: none;
  z-index: 0;
  background:
    repeating-radial-gradient(
      circle at center,
      rgba(255, 255, 255, 0.08) 0 1px,
      transparent 1px 3px
    ),
    radial-gradient(
      circle at center,
      var(--tab-accent) 0 40%,
      #1b1c22 41% 46%,
      #0c0d11 47% 100%
    );
}

.mobile-nav--collapsed.mobile-nav--column .mobile-nav__face {
  display: none;
}

.mobile-nav--collapsed.mobile-nav--column .mobile-nav__item--current {
  background-color: transparent;
  box-shadow: none;
}

.mobile-nav--collapsed.mobile-nav--column .mobile-nav__vinyl-icon {
  width: 18px;
  height: 18px;
}

@media (prefers-reduced-motion: reduce) {
  .mobile-nav__item,
  .mobile-nav__vinyl {
    transition: none;
  }
}
</style>
