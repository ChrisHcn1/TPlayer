<script setup lang="ts">
/**
 * 侧栏导航（布局组件）
 * DESIGN 依据：§1.1 主导航项清单（曲库组 → 工具组 → 底部固定组）、§4.2 SideBar / NavItem 规格。
 *
 * 数据来源：路由表 meta —— nav（分组）+ titleKey（文案键）+ icon（§3.7 语义图标名）。
 * 菜单项不在本组件硬编码：新增视图只要在路由表声明 meta.nav / meta.titleKey / meta.icon
 * 即自动出现在对应分组（§1.4）；文案一律经 i18n/nav 解析，组件内不出现导航文案字面量。
 *
 * 引用 token（全部取自 assets/styles/theme.css 语义层，组件内不写死色值）：
 *   尺寸 --size-icon-md · --space-1/2/3 · --radius-sm · --radius-full · --line-height-sm
 *   色彩 --color-bg-sidebar/-hover/-active/-selected · --color-text-secondary/-primary
 *        · --color-text-tertiary · --color-text-disabled · --color-brand · --color-border-subtle
 *   其他 --font-size-base · --font-size-2xs · --font-weight-medium · --transition-colors · --shadow-focus
 *
 * M0 未接入项（代码内已标注，不留"可点击但不生效"的假入口）：
 *  1) 图标：§3.7 图标集（icon-{语义}.svg 雪碧）M1 接入，本轮按 §4.2 保留 20px 图标位，
 *     以稳定行高与文本对齐（§3.9.5 防布局跳动）；不使用图片图标与 emoji（§3.7 禁止）。
 *  2) 折叠：折叠状态由布局外壳统一持有（composables/useLayout.ts，§2.3 折叠三原则 1），
 *     本组件只"读取状态 + 触发切换"，不自行维护折叠标志；折叠把手位于侧栏右缘垂直居中；
 *     窗口高度 < 560px 时底部组转图标行属 M1。
 */
import { computed, ref } from 'vue'
import { RouterLink, useRoute } from 'vue-router'

import { useLayout } from '../../composables/useLayout'
import { useNavGroups } from '../../composables/useNavGroups'
import { resolveNavLabel } from '../../i18n/nav'
import { t } from '../../i18n'
import { PLATFORM_CAPS as caps } from '../../utils/platform'
import { useSettingsStore } from '../../stores/settings'
import Icon from '../common/Icon.vue'
import MobileNavTabs from './MobileNavTabs.vue'

/**
 * 导航项由路由 meta 驱动生成，与 Android 顶部页签共用 useNavGroups，
 * 组件内不维护导航项清单（§1.4）。
 */
const { scrollSections: scrollGroups, bottomItems } = useNavGroups()

const route = useRoute()

/**
 * 低频浏览项（流派 / 分轨专辑）：收进「更多浏览」二级展开，降低一级导航密度。
 * 仅桌面侧栏折叠；Android 顶部页签（MobileNavTabs）不受影响。
 * 展开后点击 = 2 步，满足「路径不超过 2 步」；当前路由命中折叠项时自动展开并高亮。
 */
const FOLDED_NAV_NAMES: ReadonlySet<string> = new Set(['genres', 'cue'])
const moreOpen = ref(false)

/** 每组拆出主项与折叠项（只有含折叠项的组渲染「更多浏览」开关） */
const sections = computed(() =>
  scrollGroups.value.map((section) => ({
    ...section,
    items: section.items.filter((item) => !FOLDED_NAV_NAMES.has(item.name)),
    folded: section.items.filter((item) => FOLDED_NAV_NAMES.has(item.name)),
  })),
)
const foldActive = computed(() => FOLDED_NAV_NAMES.has(String(route.name)))
const showFolded = computed(() => moreOpen.value || foldActive.value)
// 折叠状态与切换方法均来自布局外壳（§2.3 折叠三原则 1）：本组件不持有折叠标志
const { isSidebarCollapsed, toggleSidebar, layoutTier } = useLayout()
// 窄档（<760px）外壳列宽已是 64px 图标条，但折叠业务状态未必为 true；
// 若仍渲染文字标签会竖排溢出到内容区。视觉折叠 = 显式折叠 或 窄档。
const visuallyCollapsed = computed(() => isSidebarCollapsed.value || layoutTier.value === 'narrow')
// 导航皮肤：默认经典（侧栏原列表）；黑胶封套皮肤下曲库分组改用竖向封套卡
const settingsStore = useSettingsStore()

/** 当前项判定：命中自身，或命中其二级详情（详情路由的 meta.parent 指向本项，§1.4） */
function isCurrent(name: string): boolean {
  const parent = route.meta.parent
  return route.name === name || (typeof parent === 'string' && parent === name)
}

/**
 * 折叠把手文案（§2.3 折叠三原则 1：状态由外壳统一持有）
 * 文案随状态切换：展开态显示"折叠"，折叠态显示"展开"，用于 aria-label / title。
 */
const collapseActionLabel = computed(() =>
  resolveNavLabel(isSidebarCollapsed.value ? 'nav.expand' : 'nav.collapse'),
)
const collapseHint = computed(() =>
  resolveNavLabel(isSidebarCollapsed.value ? 'nav.expand-hint' : 'nav.collapse-hint'),
)
</script>

<template>
  <nav
    class="sidebar"
    :class="{ 'sidebar--collapsed': visuallyCollapsed }"
    :aria-label="t('sidebar.mainNav')"
  >
    <!--
      折叠把手：骑在侧栏与内容区的分隔线上（垂直居中的小圆钮），
      不占底部导航位；状态仍由外壳统一持有（§2.3）。
    -->
    <button
      type="button"
      class="sidebar__collapse-handle"
      :aria-label="collapseActionLabel"
      :title="collapseHint"
      :aria-expanded="!isSidebarCollapsed"
      @click="toggleSidebar"
    >
      <Icon
        :name="isSidebarCollapsed ? 'chevron-right' : 'chevron-left'"
        :size="15"
      />
    </button>

    <!-- 曲库组 / 工具组：内容超出时仅本区域滚动，底部固定组不随滚动位移（§2.3） -->
    <div class="sidebar__scroll u-scroll">
      <section v-for="section in sections" :key="section.group" class="sidebar__group">
        <h2 class="sidebar__group-title">{{ section.label }}</h2>
        <!-- 桌面端「曲库」分组用黑胶封套卡呈现（仅黑胶皮肤；默认经典走下方原列表） -->
        <MobileNavTabs
          v-if="section.group === 'library' && caps.desktopLayout && settingsStore.skin === 'vinyl'"
          orientation="column"
        />
        <template v-else>
          <ul class="sidebar__list">
            <li v-for="item in section.items" :key="item.name">
              <RouterLink
                class="sidebar__item"
                :class="{ 'sidebar__item--current': isCurrent(item.name) }"
                :aria-current="isCurrent(item.name) ? 'page' : undefined"
                :to="item.path"
              >
                <Icon class="sidebar__icon" :name="item.icon" :size="20" />
                <span class="sidebar__label">{{ item.label }}</span>
              </RouterLink>
            </li>
          </ul>
          <!-- 低频浏览项折叠：「更多浏览」开关（当前路由命中折叠项时自动展开） -->
          <template v-if="section.folded.length">
            <button
              type="button"
              class="sidebar__more"
              :aria-expanded="showFolded"
              @click="moreOpen = !moreOpen"
            >
              <Icon
                class="sidebar__more-chevron"
                :name="showFolded ? 'chevron-down' : 'chevron-right'"
                :size="14"
              />
              <span>{{ resolveNavLabel('nav.moreBrowse') }}</span>
            </button>
            <ul v-if="showFolded" class="sidebar__list">
              <li v-for="item in section.folded" :key="item.name">
                <RouterLink
                  class="sidebar__item"
                  :class="{ 'sidebar__item--current': isCurrent(item.name) }"
                  :aria-current="isCurrent(item.name) ? 'page' : undefined"
                  :to="item.path"
                >
                  <Icon class="sidebar__icon" :name="item.icon" :size="20" />
                  <span class="sidebar__label">{{ item.label }}</span>
                </RouterLink>
              </li>
            </ul>
          </template>
        </template>
      </section>
    </div>

    <!--
      底部固定组（§1.1 第 9 项 + §4.2）：设置项来自路由 nav=bottom，另加折叠按钮；
      折叠按钮固定在底部，与设置同级（§2.3 折叠三原则 1）。
      主题切换按钮已移除：并入播放条月亮图标统一入口（月亮图标合并）。
    -->
    <div class="sidebar__footer">
      <RouterLink
        v-for="item in bottomItems"
        :key="item.name"
        class="sidebar__item"
        :class="{ 'sidebar__item--current': isCurrent(item.name) }"
        :aria-current="isCurrent(item.name) ? 'page' : undefined"
        :to="item.path"
      >
        <Icon class="sidebar__icon" :name="item.icon" :size="20" />
        <span class="sidebar__label">{{ item.label }}</span>
      </RouterLink>
    </div>
  </nav>
</template>

<style scoped>
.sidebar {
  position: relative;
  display: flex;
  flex-direction: column;
  height: 100%;
  min-width: 0;
  padding: var(--space-3) var(--space-2);
  background-color: var(--color-bg-sidebar);
  /* 封面皮肤：右上角极淡主色染（--color-cover-wash 默认透明） */
  background-image: radial-gradient(
    130% 70% at 90% 0%,
    var(--color-cover-wash, transparent),
    transparent 62%
  );
  /* 与内容区的分隔线由布局壳（App.vue 的 .app-shell__sidebar）绘制，此处不重复画线 */
}

/* 折叠把手：骑在右侧分隔线上的小圆钮，垂直居中 */
.sidebar__collapse-handle {
  position: absolute;
  top: 50%;
  right: -13px;
  z-index: 10;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  padding: 0;
  color: var(--color-text-tertiary);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-full);
  box-shadow: var(--shadow-elevation-2);
  cursor: pointer;
  transform: translateY(-50%);
  transition: color 0.15s ease, border-color 0.15s ease, transform 0.15s ease;
}

.sidebar__collapse-handle:hover {
  color: var(--color-brand);
  border-color: var(--color-brand);
}

.sidebar__collapse-handle:focus-visible {
  outline: none;
  box-shadow: var(--shadow-focus);
}

.sidebar__scroll {
  flex: 1 1 auto;
  min-height: 0;
  /* 滚动槽位常驻：长列表滚动时文本不横向跳动（§3.9.2） */
  scrollbar-gutter: stable;
}

.sidebar__group + .sidebar__group {
  margin-top: var(--space-2);
  padding-top: var(--space-2);
  border-top: 1px solid var(--color-border-subtle);
}

.sidebar__group-title {
  padding: 0 var(--space-3);
  font-size: var(--font-size-2xs);
  font-weight: var(--font-weight-medium);
  line-height: var(--line-height-2xs);
  color: var(--color-text-tertiary);
}

.sidebar__list {
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  margin-top: var(--space-1);
}

/* 「更多浏览」折叠开关：比导航项更轻量（无图标位、次级文字色），不与一级项混淆 */
.sidebar__more {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  width: 100%;
  padding: var(--space-1) var(--space-3);
  font-size: var(--font-size-xs);
  line-height: var(--line-height-sm);
  color: var(--color-text-tertiary);
  text-align: left;
  background-color: transparent;
  border: 0;
  border-radius: var(--radius-sm);
  cursor: pointer;
  transition: var(--transition-colors);
}

.sidebar__more:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.sidebar__more:focus-visible {
  outline: none;
  box-shadow: var(--shadow-focus);
}

.sidebar__more-chevron {
  flex: 0 0 auto;
}

.sidebar__footer {
  flex: 0 0 auto;
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  margin-top: var(--space-2);
  padding-top: var(--space-2);
  border-top: 1px solid var(--color-border-subtle);
}

.sidebar__item {
  position: relative;
  display: flex;
  align-items: center;
  gap: var(--space-2);
  /* 行盒高取 --line-height-sm（20px，与图标等高）：项高 = 20 + --space-2 × 2 = 36px（§4.2） */
  padding: var(--space-2) var(--space-3);
  font-size: var(--font-size-base);
  line-height: var(--line-height-sm);
  color: var(--color-text-secondary);
  text-align: left;
  text-decoration: none;
  background-color: transparent;
  border: 0;
  border-radius: var(--radius-sm);
  transition: var(--transition-colors);
}

.sidebar__item:not(:disabled):hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.sidebar__item:not(:disabled):active {
  background-color: var(--color-bg-active);
}

.sidebar__item:focus-visible {
  /* 键盘焦点环统一走 --shadow-focus；不删除 :focus-visible 本身，键盘可达性红线（§6.2） */
  outline: none;
  box-shadow: var(--shadow-focus);
}

/* 当前项（含二级详情页对父项的高亮，§1.4）：选中背景 + 品牌色文本 + 左侧 3px 指示条（§4.2） */
.sidebar__item--current,
.sidebar__item--current:not(:disabled):hover {
  color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.sidebar__item--current::before {
  content: '';
  position: absolute;
  inset: 0 auto 0 0;
  /* 3px 为 §4.2 / §3.9.6 规定的指示条宽度，theme.css 未提供对应 token */
  width: 3px;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}

.sidebar__item:disabled {
  /* 禁用态：文字色由 main.css 的 button:disabled 统一给出，此处只补光标与背景（§4.2） */
  background-color: transparent;
  cursor: not-allowed;
}

/* 图标位：§3.7 图标集（icon-{语义}.svg）M1 接入，本轮仅占位以稳定行高与文本对齐（§3.9.5） */
.sidebar__icon {
  flex: 0 0 auto;
  width: var(--size-icon-md);
  height: var(--size-icon-md);
}

.sidebar__label {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* --------------------------------------------------------------------------
   折叠态（§2.3 / §4.2）：列宽由外壳切至 --size-sidebar-collapsed（64px），
   本组件只负责"仅保留图标位与无障碍标签"
   -------------------------------------------------------------------------- */
.sidebar--collapsed .sidebar__item {
  justify-content: center;
  padding-inline: var(--space-2);
}

.sidebar--collapsed .sidebar__label,
.sidebar--collapsed .sidebar__group-title,
.sidebar--collapsed .sidebar__more span {
  /* 视觉隐藏而非 display:none —— 屏幕阅读器仍能读出项名与分组名（§6.4） */
  position: absolute;
  width: 1px;
  height: 1px;
  margin: -1px;
  padding: 0;
  overflow: hidden;
  clip-path: inset(50%);
  white-space: nowrap;
  border: 0;
}

/* 折叠态：「更多浏览」只留箭头居中，与导航项图标位对齐 */
.sidebar--collapsed .sidebar__more {
  justify-content: center;
  padding-inline: var(--space-2);
}
</style>
