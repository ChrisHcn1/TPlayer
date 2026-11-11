<script setup lang="ts">
/**
 * 标题栏（TitleBar）
 *
 * 规格（DESIGN §4.3）：
 *   - 高 --size-titlebar-h，背景 --color-bg-sidebar，底部 1px --color-border-subtle
 *   - 左：Logo（--size-icon-lg）+ 品牌名 "TPlayer"
 *   - 中：全局搜索（320 × 28）+ Ctrl K 快捷键提示
 *   - 右：主题切换、设置入口、窗口控制（最小化 / 最大化 / 关闭）
 *   - 非 Tauri 环境：窗口控制整体不渲染（不占位、不引起右侧控件位移）
 *
 * 图标（§3.7）：图标集 M1 接入。本轮所有按钮保留与 SideBar 一致的"图标位"占位，
 * 不使用 emoji、unicode 符号或图片图标；每个按钮的尺寸由自身 CSS 类给定，
 * M1 换成 <svg> 时按钮尺寸不变，不产生布局跳动（§3.9.5）。
 *
 * 拖拽区（§4.3）：整条标题栏为拖拽区（main.css 的 .u-drag-region），
 * 其中的可交互元素所在容器必须显式标记 .u-no-drag，否则按钮点击会被窗口拖拽吞掉。
 *
 * 引用 token：--size-titlebar-h · --size-icon-* · --space-1/2/3 · --radius-sm
 *   --color-bg-sidebar/-input/-hover · --color-text-secondary/-tertiary/-primary/-disabled
 *   --color-border-subtle/-border · --color-brand · --color-danger · --color-on-brand
 *   --color-focus-ring · --font-size-sm/-2xs · --font-weight-semibold · --transition-colors
 */
import { computed, ref, watch } from 'vue'
import { RouterLink, useRoute } from 'vue-router'
import { storeToRefs } from 'pinia'

import { useCommandPalette } from '../../composables/useCommandPalette'
import { useTheme } from '../../composables/useTheme'
import { router } from '../../router'
import { resolveNavLabel } from '../../i18n/nav'
import { t } from '../../i18n'
import { isTauriRuntime } from '../../services/ipc'
import { windowService } from '../../services/window'
import { useLibraryStore } from '../../stores/library'
import SearchBox from '../common/SearchBox.vue'
import Icon from '../common/Icon.vue'
import { PLATFORM_CAPS } from '../../utils/platform'
import {
  formatUsage,
  groupSuggestions,
  isSlashCommandInput,
  suggestSlashCommands,
  type SlashCommand,
} from '../../utils/commandCatalog'
import { runSlashCommand } from '../../utils/slashCommandRuntime'

const caps = PLATFORM_CAPS
/** Android 使用单排大触摸区顶栏；桌面保留完整搜索框与窗口控制 */
const isMobile = !caps.desktopLayout

const { open: openCommandPalette } = useCommandPalette()
const { theme, toggleTheme } = useTheme()
const route = useRoute()

/** 当前页面标题（Android 顶栏随路由变化） */
const pageTitle = computed(() => resolveNavLabel(String(route.meta.titleKey ?? 'nav.songs')))

/** 是否已在曲库主页：主页不再显示「返回主页」，避免出现两个同语义入口 */
const isHomeRoute = computed(() => route.name === 'songs')

function goHome(): void {
  void router.push('/songs')
}

function goSearch(): void {
  void router.push('/search')
}

/**
 * 曲库后台补解析指示器（「后台解析 128/540」）。
 *
 * 扫描（快速占位入库）结束后，后台线程继续解析占位条目：
 * 本地做深度解析（元数据 + CUE 分轨 + SACD 虚拟分轨），网络只读文件头。
 * 解析结果**增量**推给前端——用户看到数字在涨的同时，列表里的条目也在
 * 逐批变成完整曲目（本地分轨在对应批次到达时即刻出现）。
 */
const libraryStore = useLibraryStore()
const { backfillLabel } = storeToRefs(libraryStore)

/** 主题切换按钮图标：深色显示月亮（点击切浅色），浅色显示太阳（点击切深色）。
 *  主界面只保留这一枚主题图标（原 SideBar 也有一枚，已去重）。 */
const themeIcon = computed(() => (theme.value === 'dark' ? 'moon' : 'sun'))
const themeLabel = computed(() =>
  theme.value === 'dark' ? t('settings.themeToLight') : t('settings.themeToDark'),
)

/** 窗口控制是否渲染：仅桌面 Tauri 环境渲染；浏览器调试与 Android 均不渲染
 *  （Android 无桌面窗口管理概念，相关按钮无意义且会挤压标题栏） */
const hasWindowControls = computed(() => isTauriRuntime() && caps.windowControls)

/** 顶部输入框内容：桌面端所有页面常驻，既可搜索也可输入 / 命令 */
const searchText = ref('')
const isSearchFocused = ref(false)

/** 命令模式：分组建议 + 键盘选中项；`/` 开头即出现，不与搜索互相干扰 */
const commandSuggestions = computed(() => suggestSlashCommands(searchText.value))
const commandGroups = computed(() => groupSuggestions(commandSuggestions.value))
const showCommandHint = computed(
  () => isSearchFocused.value && isSlashCommandInput(searchText.value),
)
const activeSuggestion = ref(-1)

watch(searchText, () => {
  activeSuggestion.value = -1
})

function handleSearchQuery(query: string): void {
  const selected =
    showCommandHint.value && activeSuggestion.value >= 0
      ? commandSuggestions.value[activeSuggestion.value]
      : undefined
  if (selected) {
    applySuggestion(selected)
    return
  }
  const result = runSlashCommand(query)
  if (result === 'executed') {
    clearSearch()
    return
  }
  // 浏览态、参数错误、未知命令：保留输入内容，方便直接改写
  if (result !== 'not-command') return
  const keyword = query.trim()
  if (keyword.length === 0) return
  void router.push({ name: 'search', query: { q: keyword } })
}

function applySuggestion(cmd: SlashCommand): void {
  if (cmd.arg.kind === 'none') {
    runSlashCommand(cmd.command)
    clearSearch()
    return
  }
  // 带参命令回填前缀，等待补全参数，不立即执行
  searchText.value = `${cmd.command} `
  activeSuggestion.value = -1
}

function moveSuggestion(delta: number): void {
  if (!showCommandHint.value || commandSuggestions.value.length === 0) return
  const total = commandSuggestions.value.length
  const next = activeSuggestion.value + delta
  activeSuggestion.value = next < 0 ? total - 1 : next >= total ? 0 : next
}

function completeSuggestion(): void {
  if (!showCommandHint.value) return
  const cmd = commandSuggestions.value[Math.max(0, activeSuggestion.value)]
  if (!cmd) return
  searchText.value = cmd.arg.kind === 'none' ? cmd.command : `${cmd.command} `
  activeSuggestion.value = -1
}

function onTab(event: KeyboardEvent): void {
  if (!showCommandHint.value || commandSuggestions.value.length === 0) return
  event.preventDefault()
  completeSuggestion()
}

function isSuggestionActive(cmd: SlashCommand): boolean {
  return commandSuggestions.value[activeSuggestion.value]?.command === cmd.command
}

function clearSearch(): void {
  searchText.value = ''
  isSearchFocused.value = false
  activeSuggestion.value = -1
}

/** 焦点离开整个搜索区才收起建议（点击建议项用 mousedown.prevent 保住输入框焦点） */
function onSearchFocusOut(event: FocusEvent): void {
  const next = event.relatedTarget as Node | null
  const container = event.currentTarget as HTMLElement | null
  if (container && next && container.contains(next)) return
  isSearchFocused.value = false
}

/** Ctrl K 徽标是命令浮层的唯一点击入口；打开前清掉命令输入，避免浮层叠在一起 */
function openPalette(): void {
  clearSearch()
  openCommandPalette()
}

/**
 * 无边框窗口拖拽（§4.3）：WebView2 不识别 CSS app-region，
 * 左键按下标题栏空白处时调用 Tauri startDragging；
 * 落在按钮/链接/输入框/标记 .u-no-drag 的容器上不触发。
 */
function handleDragMouseDown(event: MouseEvent) {
  if (!caps.windowControls || event.button !== 0) return
  const target = event.target as HTMLElement | null
  if (target?.closest('.u-no-drag, button, a, input, [role="button"]')) return
  void windowService.startDragging()
}

/** 双击标题栏空白处：最大化 / 还原（Windows 惯例） */
function handleDragDoubleClick(event: MouseEvent) {
  if (!caps.windowControls) return
  const target = event.target as HTMLElement | null
  if (target?.closest('.u-no-drag, button, a, input, [role="button"]')) return
  void windowService.toggleMaximize()
}
</script>

<template>
  <header
    class="title-bar"
    :class="{ 'title-bar--mobile': isMobile, 'u-drag-region': caps.windowControls }"
    role="banner"
    @mousedown="handleDragMouseDown"
    @dblclick="handleDragDoubleClick"
  >
    <!-- Android：单排大触摸区，只保留「返回主页 + 搜索 / 主题 / 设置」。
         系统状态栏避让由外壳的 --app-inset-top 提供，避免与系统图标争热区。 -->
    <template v-if="isMobile">
      <div class="title-bar__mobile-left">
        <!-- 已在主页时不显示「返回主页」，改回品牌标识，避免两个同语义入口 -->
        <button
          v-if="!isHomeRoute"
          type="button"
          class="title-bar__home"
          :aria-label="t('android.ui.home')"
          :title="t('android.ui.homeHint')"
          @click="goHome"
        >
          <Icon name="back" :size="20" />
          <span>{{ t('android.ui.home') }}</span>
        </button>
        <img v-else src="/logo.svg" alt="TPlayer" class="title-bar__mobile-logo" />
        <span class="title-bar__mobile-title">{{ pageTitle }}</span>
      </div>
      <div class="title-bar__mobile-actions">
        <button
          type="button"
          class="title-bar__mobile-btn"
          :aria-label="t('common.search')"
          :title="t('common.search')"
          @click="goSearch"
        >
          <Icon name="search" :size="18" />
        </button>
        <button
          type="button"
          class="title-bar__mobile-btn"
          :aria-label="themeLabel"
          :title="themeLabel"
          @click="toggleTheme()"
        >
          <Icon :name="themeIcon" :size="18" />
        </button>
        <RouterLink
          class="title-bar__mobile-btn"
          to="/settings"
          :aria-label="resolveNavLabel('nav.settings')"
          :title="resolveNavLabel('nav.settings')"
        >
          <Icon name="settings" :size="18" />
        </RouterLink>
      </div>
    </template>

    <template v-else>
    <!-- 左：Logo + 品牌名 -->
    <div class="title-bar__left">
      <img src="/logo.svg" alt="TPlayer" class="title-bar__logo" />
      <span class="title-bar__brand">TPlayer</span>
      <!-- 后台补解析进度：仅在后台解析阶段出现，不占常驻位（避免布局跳动） -->
      <span
        v-if="backfillLabel"
        class="title-bar__backfill"
        role="status"
        aria-live="polite"
      >{{ backfillLabel }}</span>
    </div>

    <!-- 中：全局搜索 + 斜杠命令（可交互区域，需排除窗口拖拽）。
         输入框在所有桌面页面常驻；点击/聚焦不再抢占式唤起命令浮层，否则无法键入 /tools。
         Ctrl K 徽标保留为命令浮层的点击入口，Ctrl+K 全局快捷键不变。 -->
    <div
      class="title-bar__center u-no-drag"
      @focusin="isSearchFocused = true"
      @focusout="onSearchFocusOut"
      @keydown.esc="clearSearch"
      @keydown.up.prevent="moveSuggestion(-1)"
      @keydown.down.prevent="moveSuggestion(1)"
      @keydown.tab="onTab"
    >
      <div class="title-bar__search-wrap">
        <SearchBox
          v-model="searchText"
          variant="titlebar"
          :placeholder="t('commands.searchPlaceholder')"
          @submit="handleSearchQuery"
        />
        <div
          v-if="showCommandHint"
          class="title-bar__command-hint"
          role="listbox"
          :aria-label="t('commands.hintLabel')"
        >
          <template v-for="group in commandGroups" :key="group.id">
            <p class="title-bar__command-group" role="presentation">
              {{ t(group.labelKey) }}
            </p>
            <button
              v-for="cmd in group.items"
              :key="cmd.command"
              type="button"
              class="title-bar__command-item"
              :class="{ 'title-bar__command-item--active': isSuggestionActive(cmd) }"
              role="option"
              :aria-selected="isSuggestionActive(cmd)"
              :aria-label="t('commands.openCommand', { command: cmd.command, page: t(cmd.labelKey) })"
              @mousedown.prevent
              @click="applySuggestion(cmd)"
            >
              <code class="title-bar__command-code">{{ formatUsage(cmd) }}</code>
              <span class="title-bar__command-label">{{ t(cmd.labelKey) }}</span>
            </button>
          </template>
          <p v-if="commandSuggestions.length === 0" class="title-bar__command-empty">
            {{ t('commands.hintNoMatch') }}
          </p>
        </div>
      </div>
      <button
        v-if="caps.globalShortcuts"
        type="button"
        class="title-bar__shortcut"
        :aria-label="t('player.globalSearchHint')"
        :title="t('player.globalSearchHint')"
        @click="openPalette()"
      >Ctrl K</button>
    </div>

    <!-- 右：主题切换 + 设置 + 窗口控制（可交互区域，需排除窗口拖拽）。
         主题切换按 §4.3 固定在标题栏，全应用仅此一枚主题图标。 -->
    <div class="title-bar__right u-no-drag">
      <button
        type="button"
        class="title-bar__btn"
        :aria-label="themeLabel"
        :title="themeLabel"
        @click="toggleTheme()"
      >
        <Icon :name="themeIcon" :size="16" />
      </button>

      <RouterLink class="title-bar__btn" to="/settings" :aria-label="resolveNavLabel('nav.settings')" :title="resolveNavLabel('nav.settings')">
        <Icon name="settings" :size="16" />
      </RouterLink>

      <template v-if="hasWindowControls">
        <button
          type="button"
          class="title-bar__btn title-bar__btn--window"
          :aria-label="t('player.minimize')"
          :title="t('player.minimize')"
          @click="windowService.minimize()"
        >
          <Icon name="minus" :size="16" />
        </button>
        <button
          type="button"
          class="title-bar__btn title-bar__btn--window"
          :aria-label="t('player.maximize')"
          :title="t('player.maximize')"
          @click="windowService.toggleMaximize()"
        >
          <Icon name="square" :size="14" />
        </button>
        <button
          type="button"
          class="title-bar__btn title-bar__btn--window title-bar__btn--close"
          :aria-label="t('player.close')"
          :title="t('player.close')"
          @click="windowService.close()"
        >
          <Icon name="close" :size="16" />
        </button>
      </template>
    </div>
    </template>
  </header>
</template>

<style scoped>
.title-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
  height: var(--size-titlebar-h);
  padding: 0 var(--space-2) 0 var(--space-3);
  background-color: var(--color-bg-sidebar);
  /* 封面皮肤：右上角极淡主色染（--color-cover-wash 默认透明） */
  background-image: radial-gradient(
    120% 240% at 88% 0%,
    var(--color-cover-wash, transparent),
    transparent 60%
  );
  border-bottom: 1px solid var(--color-border-subtle);
}

.title-bar__left {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.title-bar__logo {
  width: var(--size-icon-lg);
  height: var(--size-icon-lg);
  flex-shrink: 0;
}

.title-bar__brand {
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-semibold);
  letter-spacing: var(--font-letter-spacing-tight);
  color: var(--color-text-secondary);
  white-space: nowrap;
}

/* 后台补解析指示器：品牌名右侧的小徽标，仅在后台解析阶段渲染 */
.title-bar__backfill {
  flex: 0 0 auto;
  padding: 1px var(--space-2);
  font-size: var(--font-size-2xs);
  line-height: var(--line-height-2xs);
  color: var(--color-brand);
  white-space: nowrap;
  background-color: var(--color-bg-selected);
  border-radius: var(--radius-full);
}

/* 搜索区：宽度按 §4.3 固定 320px，两侧空间不足时允许收缩 */
.title-bar__center {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex: 0 1 320px;
  min-width: 0;
}

.title-bar__search-wrap {
  position: relative;
  flex: 1 1 auto;
  min-width: 0;
}

/* 命令建议浮层：仅在输入框聚焦且内容以 / 开头时出现，绝对定位于输入框下方 */
.title-bar__command-hint {
  position: absolute;
  top: calc(100% + var(--space-1));
  right: 0;
  left: 0;
  z-index: var(--z-dropdown, 30);
  display: flex;
  flex-direction: column;
  gap: 1px;
  max-height: 40vh;
  overflow-y: auto;
  padding: var(--space-1);
  background: var(--color-bg-surface);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  box-shadow: var(--shadow-md, none);
}

.title-bar__command-item {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  width: 100%;
  padding: var(--space-2);
  text-align: left;
  color: var(--color-text-primary);
  background: transparent;
  border: none;
  border-radius: var(--radius-sm);
  cursor: pointer;
  transition: var(--transition-colors);
}

.title-bar__command-item:hover {
  background: var(--color-bg-hover);
}

.title-bar__command-item:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}

.title-bar__command-group {
  margin: var(--space-1) 0 0;
  padding: var(--space-1) var(--space-2) 0;
  font-size: var(--font-size-2xs);
  line-height: var(--line-height-2xs);
  color: var(--color-text-tertiary);
  border-top: 1px solid var(--color-border-subtle);
}

.title-bar__command-group:first-child {
  border-top: none;
}

.title-bar__command-item--active {
  background: var(--color-bg-hover);
}

.title-bar__command-code {
  flex: 0 1 auto;
  min-width: 0;
  overflow: hidden;
  font-family: var(--font-family-mono, monospace);
  font-size: var(--font-size-xs);
  color: var(--color-brand);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.title-bar__command-label {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
  text-align: right;
}

.title-bar__command-empty {
  margin: 0;
  padding: var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.title-bar__shortcut {
  flex: 0 0 auto;
  padding: 0;
  font-size: var(--font-size-2xs);
  line-height: var(--line-height-2xs);
  color: var(--color-text-tertiary);
  white-space: nowrap;
  background: transparent;
  border: none;
  cursor: pointer;
  transition: var(--transition-colors);
}

.title-bar__shortcut:hover {
  color: var(--color-text-primary);
}

.title-bar__shortcut:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}

.title-bar__right {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  flex: 0 0 auto;
}

.title-bar__btn {
  display: flex;
  align-items: center;
  justify-content: center;
  /* 尺寸由按钮自身给定：M1 换图标集时保证按钮尺寸不变（§3.9.5） */
  width: 32px;
  height: 28px;
  color: var(--color-text-tertiary);
  background-color: transparent;
  border: none;
  border-radius: var(--radius-sm);
  cursor: pointer;
  transition: var(--transition-colors);
}

.title-bar__btn:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

/* 键盘焦点环内收，避免被标题栏边缘裁切（§6.2 焦点可见） */
.title-bar__btn:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}

/* 窗口控制（§4.3）：各 46px 宽、占满标题栏高度，无圆角，贴合窗口边缘 */
.title-bar__btn--window {
  width: 46px;
  height: var(--size-titlebar-h);
  border-radius: 0;
}

.title-bar__btn--close:hover {
  color: var(--color-on-brand);
  background-color: var(--color-danger);
}

/* 图标位：§3.7 图标集 M1 接入，本轮仅占位（16px 见方） */
.title-bar__icon {
  display: block;
  flex: 0 0 auto;
  width: var(--size-icon-sm);
  height: var(--size-icon-sm);
}

/* ---- Android 顶栏：单排、40px 以上触摸区、不放置桌面搜索框与窗口控制 ---- */
.title-bar--mobile {
  gap: var(--space-2);
  padding: 0 var(--space-2);
}

.title-bar__mobile-left,
.title-bar__mobile-actions {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  min-width: 0;
}

.title-bar__mobile-left {
  flex: 1 1 auto;
}

.title-bar__mobile-actions {
  flex: 0 0 auto;
}

.title-bar__home {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  flex: 0 0 auto;
  min-height: 40px;
  padding: 0 var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-full);
  cursor: pointer;
}

.title-bar__home:active {
  background-color: var(--color-bg-selected);
}

.title-bar__mobile-logo {
  flex: 0 0 auto;
  width: 24px;
  height: 24px;
}

.title-bar__mobile-title {
  min-width: 0;
  overflow: hidden;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.title-bar__mobile-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 40px;
  height: 40px;
  color: var(--color-text-secondary);
  background-color: transparent;
  border: none;
  border-radius: var(--radius-sm);
  cursor: pointer;
  text-decoration: none;
  transition: var(--transition-colors);
}

.title-bar__mobile-btn:active {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.title-bar__mobile-btn:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}

@media (prefers-reduced-motion: reduce) {
  .title-bar__btn,
  .title-bar__mobile-btn,
  .title-bar__shortcut,
  .title-bar__command-item {
    transition: none;
  }
}
</style>
