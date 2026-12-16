<script setup lang="ts">
/**
 * ui-pro · 现代布局壳（独立组件，不替换 App.vue）
 *
 * 设计差异：
 * - 标题栏更扁平，标题与搜索并行，用户头像/菜单更现代；
 * - 侧栏采用圆润卡片式导航，活跃项有品牌色背景与发光；
 * - 内容区毛玻璃底纹，列表卡片更有层级；
 * - 播放条使用 ModernPlayerBar（大封面 + 品牌色传输）；
 * - 全部布局状态仍由 useLayout / useTheme 等现有 composables 统一持有，
 *   本文件只做“状态 → 视图”的映射，不引入新业务逻辑。
 *
 * 可回滚性：本文件为全新文件，不修改任何现有代码。要启用，只需在
 * App.vue 的 v-if 分支中加入本组件；要回滚，删除 v-if 分支即可。
 */
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'

import { router } from '../router'
import { useSkinsStore } from '../stores/skins'
import { usePlayerStore } from '../stores/player'
import { useTheme } from '../composables/useTheme'
import { useLayout } from '../composables/useLayout'
import { PLATFORM_CAPS } from '../utils/platform'
import { useTrackCover } from '../composables/useTrackCover'
import { useCoverTheme } from '../composables/useCoverTheme'
import { initI18n, t } from '../i18n'

import SideBar from '../components/layout/SideBar.vue'
import RightPanel from '../components/layout/RightPanel.vue'
import MobileNavTabs from '../components/layout/MobileNavTabs.vue'
import ShellViewHost from '../components/layout/ShellViewHost.vue'
import ModernPlayerBar from './ModernPlayerBar.vue'
import Icon from '../components/common/Icon.vue'

const caps = PLATFORM_CAPS
const playerStore = usePlayerStore()
const { theme, applyTheme } = useTheme()
const {
  isSidebarCollapsed,
  isPanelOpen,
  layoutTier,
  observeLayoutTier,
  disposeLayoutTier,
  toggleSidebar,
  togglePanelTab,
  toggleDesktopLyrics,
} = useLayout()
const route = useRoute()
const appShellRef = ref<HTMLElement | null>(null)
const contentRef = ref<HTMLElement | null>(null)

const { coverUrl: currentCoverUrl } = useTrackCover(() => playerStore.snapshot.trackId)
useCoverTheme(() => currentCoverUrl.value)

const skinsStoreForBackdrop = useSkinsStore()
const skinBackdropOn = computed(() => skinsStoreForBackdrop.backdropActive)

// 令牌（amber / penpot / pro）统一由 App.vue 的 activeUiTheme watch 成对注入，
// 本外壳只负责渲染，不重复注入，避免多套样式互相覆盖。

const showMobileNav = computed(
  () => !caps.desktopLayout && String(route.meta.nav ?? '') === 'library',
)

/** 五区网格列宽（与 App.vue 同源，取值自 theme.css token） */
const shellColumns = computed(() => ({
  '--app-shell-sidebar-col':
    isSidebarCollapsed.value || layoutTier.value === 'narrow'
      ? 'var(--size-sidebar-collapsed)'
      : 'var(--size-sidebar-w)',
  '--app-shell-panel-col':
    layoutTier.value === 'narrow'
      ? '0px'
      : isPanelOpen.value || layoutTier.value === 'wide'
        ? 'var(--size-panel-w)'
        : '0px',
}))

onMounted(() => {
  observeLayoutTier(appShellRef.value)
  applyTheme(theme.value)
  void initI18n()
})

onUnmounted(() => {
  disposeLayoutTier()
})

watch(
  () => route.fullPath,
  () => {
    if (contentRef.value !== null) contentRef.value.scrollTop = 0
  },
)
</script>

<template>
  <div
    ref="appShellRef"
    class="pro-shell"
    :data-layout="layoutTier"
    :class="{
      'pro-shell--mobile': !caps.desktopLayout,
      'pro-shell--narrow': layoutTier === 'narrow',
      'pro-shell--wide': layoutTier === 'wide',
    }"
    :style="shellColumns"
  >
    <!-- 窗口底纹层（复用现有 skins 状态） -->
    <div v-if="skinBackdropOn" class="pro-backdrop" aria-hidden="true" />

    <header class="pro-shell__titlebar" :class="{ 'u-drag-region': caps.windowControls }">
      <div class="pro-titlebar__inner">
        <button
          type="button"
          class="pro-titlebar__menu"
          :aria-label="t('common.menu')"
          @click="toggleSidebar"
        >
          <Icon name="menu" :size="20" />
        </button>
        <div class="pro-titlebar__brand">
          <Icon name="music-note" :size="18" class="pro-titlebar__brand-icon" />
          <span class="pro-titlebar__brand-text">TPlayer</span>
        </div>
        <div class="pro-titlebar__spacer" />
        <div class="pro-titlebar__actions">
          <button
            type="button"
            class="pro-titlebar__btn"
            :aria-label="t('player.queuePanel')"
            @click="togglePanelTab('queue')"
          >
            <Icon name="queue" :size="18" />
          </button>
          <button
            type="button"
            class="pro-titlebar__btn"
            :aria-label="t('player.desktopLyrics')"
            @click="toggleDesktopLyrics"
          >
            <Icon name="captions" :size="18" />
          </button>
          <button
            type="button"
            class="pro-titlebar__btn"
            :aria-label="t('common.settings')"
            @click="void router.push('/settings')"
          >
            <Icon name="settings" :size="18" />
          </button>
        </div>
      </div>
    </header>

    <aside class="pro-shell__sidebar">
      <div class="pro-sidebar__inner">
        <SideBar />
      </div>
    </aside>

    <main class="pro-shell__content">
      <MobileNavTabs v-if="showMobileNav" />
      <div ref="contentRef" class="pro-shell__content-scroll u-scroll" data-scroll-root>
        <div class="pro-shell__view-pad">
          <ShellViewHost />
        </div>
      </div>
    </main>

    <aside
      class="pro-shell__panel"
      :class="{ 'pro-shell__panel--mobile': !caps.desktopLayout }"
      v-show="(caps.desktopLayout && layoutTier !== 'narrow') || isPanelOpen"
    >
      <RightPanel />
    </aside>

    <footer class="pro-shell__player">
      <ModernPlayerBar />
    </footer>
  </div>

</template>

<style scoped>
.pro-shell {
  display: grid;
  grid-template-columns:
    var(--app-shell-sidebar-col, var(--size-sidebar-w))
    minmax(0, 1fr)
    var(--app-shell-panel-col, 0px);
  grid-template-rows:
    var(--size-titlebar-h)
    minmax(0, 1fr)
    var(--pro-playerbar-h, var(--size-playerbar-h));
  grid-template-areas:
    'titlebar titlebar titlebar'
    'sidebar content panel'
    'player player player';
  height: 100vh;
  overflow: hidden;
  color: var(--pro-text-primary, var(--color-text-primary));
  background: var(--pro-bg-base, var(--color-bg-base));
}

.pro-shell__titlebar {
  grid-area: titlebar;
  min-width: 0;
  display: flex;
  align-items: center;
  height: var(--size-titlebar-h);
  padding: 0 var(--space-5);
  background: var(--pro-bg-surface, var(--color-bg-surface));
  border-bottom: 1px solid var(--pro-border, var(--color-border-subtle));
}

.pro-titlebar__inner {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  width: 100%;
}

.pro-titlebar__menu {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--pro-btn-h-sm, 40px);
  height: var(--pro-btn-h-sm, 40px);
  color: var(--pro-text-secondary, var(--color-text-secondary));
  background: transparent;
  border: none;
  border-radius: var(--pro-radius-md, var(--radius-md));
  cursor: pointer;
  flex: 0 0 auto;
}

.pro-titlebar__menu:hover {
  color: var(--pro-text-primary, var(--color-text-primary));
  background: var(--pro-bg-hover, var(--color-bg-hover));
}

.pro-titlebar__brand {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex: 0 0 auto;
}

.pro-titlebar__brand-icon {
  color: var(--pro-brand, var(--color-brand));
}

.pro-titlebar__brand-text {
  font-size: var(--font-size-lg);
  font-weight: var(--font-weight-bold);
  color: var(--pro-text-primary, var(--color-text-primary));
  letter-spacing: var(--font-letter-spacing-tight);
}

.pro-titlebar__spacer {
  flex: 1 1 auto;
}

.pro-titlebar__actions {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex: 0 0 auto;
}

.pro-titlebar__btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--pro-btn-h-sm, 40px);
  height: var(--pro-btn-h-sm, 40px);
  color: var(--pro-text-secondary, var(--color-text-secondary));
  background: transparent;
  border: none;
  border-radius: var(--pro-radius-md, var(--radius-md));
  cursor: pointer;
}

.pro-titlebar__btn:hover {
  color: var(--pro-text-primary, var(--color-text-primary));
  background: var(--pro-bg-hover, var(--color-bg-hover));
}

.pro-shell__sidebar {
  grid-area: sidebar;
  min-width: 0;
  border-right: 1px solid var(--pro-border, var(--color-border-subtle));
  background: var(--pro-bg-sidebar, var(--color-bg-sidebar));
}

.pro-sidebar__inner {
  height: 100%;
  display: flex;
  flex-direction: column;
}

.pro-shell__content {
  grid-area: content;
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  background: var(--pro-bg-base, var(--color-bg-base));
}

.pro-shell__content-scroll {
  flex: 1 1 auto;
  min-height: 0;
}

.pro-shell__view-pad {
  min-height: 100%;
  padding: var(--space-5) var(--space-6);
}

@media (max-width: 1024px) {
  .pro-shell__view-pad {
    padding: var(--space-4);
  }
}

.pro-shell__panel {
  grid-area: panel;
  min-width: 0;
  overflow: hidden;
  background: var(--pro-bg-surface, var(--color-bg-surface));
}

.pro-shell--narrow .pro-shell__panel {
  position: fixed;
  top: var(--size-titlebar-h);
  right: 0;
  bottom: var(--pro-playerbar-h, var(--size-playerbar-h));
  z-index: var(--z-titlebar, 40);
  width: min(var(--size-panel-w, 320px), calc(100vw - var(--size-sidebar-collapsed, 64px)));
  border-left: 1px solid var(--pro-border, var(--color-border-subtle));
}

.pro-shell__player {
  grid-area: player;
  min-width: 0;
  box-shadow: var(--pro-shadow-1, var(--shadow-elevation-2));
  border-top: 1px solid var(--pro-border, var(--color-border-subtle));
}

/* 移动端适配 */
.pro-shell--mobile {
  grid-template-columns: minmax(0, 1fr);
  grid-template-rows:
    calc(var(--size-titlebar-h) + var(--app-inset-top, 24px))
    minmax(0, 1fr)
    calc(var(--pro-playerbar-h, var(--size-playerbar-h)) + var(--app-inset-bottom, 16px));
  grid-template-areas:
    'titlebar'
    'content'
    'player';
  height: 100%;
  min-height: 100vh;
  padding-left: var(--app-inset-left, 0px);
  padding-right: var(--app-inset-right, 0px);
}

.pro-shell--mobile .pro-shell__titlebar {
  padding-top: var(--app-inset-top, 24px);
}

.pro-shell--mobile .pro-shell__sidebar {
  display: none;
}

.pro-shell--mobile .pro-shell__player {
  padding-bottom: var(--app-inset-bottom, 16px);
  box-shadow: none;
  border-top: 1px solid var(--pro-border, var(--color-border-subtle));
}

.pro-shell--mobile .pro-shell__panel--mobile {
  position: fixed;
  top: calc(var(--size-titlebar-h) + var(--app-inset-top, 24px));
  right: var(--app-inset-right, 0px);
  bottom: var(--app-inset-bottom, 16px);
  left: var(--app-inset-left, 0px);
  z-index: var(--z-titlebar, 40);
  border-left: none;
  box-shadow: var(--pro-shadow-3, var(--shadow-elevation-3));
}

.pro-backdrop {
  position: fixed;
  inset: 0;
  z-index: 1;
  pointer-events: none;
}
</style>
