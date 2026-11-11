<script setup lang="ts">
/**
 * 实验室·触屏交互外壳（仅移动端生效）
 *
 * 定位：与 App.vue 原 `.app-shell` **并列的可选替代外壳**，不是对原界面的改造。
 * 交互方式按手机/平板触屏习惯重做：
 *  - 顶部：轻量页头（返回首页 / 大标题 / 搜索 / 主题），不再是横向滚动胶囊页签；
 *  - 主体：RouterView + KeepAlive，原样承载**全部路由与视图**，功能零删减；
 *  - 底部：悬浮迷你播放条（点按或上滑展开全屏播放页）+ 常驻底部导航；
 *  - 「更多」底部抽屉集中全部页面 / 设置页签 / 对比开关入口；
 *  - 平板（≥720px）：底部导航变左侧导航栏，迷你播放条贴内容区底部。
 *
 * 根节点保留 `.app-shell` class：lab-backdrop.css 以全局选择器
 * `html[data-backdrop] .app-shell` 命中它，皮肤配色 / 壁纸实验功能不受影响。
 * Toast / Dialog / ContextMenu / 封面放大层 / 悬浮歌词等全局浮层由 App.vue
 * 放在两个外壳分支之外统一渲染，切壳不会丢任何能力。
 */
import { computed, defineComponent, h, onMounted, onUnmounted, ref } from 'vue'
import { RouterView, useRoute, useRouter, type RouteMeta } from 'vue-router'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLabStore } from '../../stores/lab'
import { useLayout } from '../../composables/useLayout'
import { useNavGroups } from '../../composables/useNavGroups'
import { useTheme } from '../../composables/useTheme'
import { useTrackCover } from '../../composables/useTrackCover'
import { resolveNavLabel } from '../../i18n/nav'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'
import RightPanel from '../layout/RightPanel.vue'
import TouchNowPlaying from './TouchNowPlaying.vue'
import TouchSidePanel from './TouchSidePanel.vue'
import TouchMoreSheet from './TouchMoreSheet.vue'
import defaultCover from '../../assets/default-cover.svg'

const FEATURE_ID = 'touch-ui'

/** 底纹层（皮肤配色实验）：由 App.vue 传入，保持与原外壳一致的表现 */
const props = withDefaults(defineProps<{ backdrop?: boolean }>(), { backdrop: false })

const route = useRoute()
const router = useRouter()
const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const lab = useLabStore()
const { snapshot } = storeToRefs(playerStore)
const { isPanelOpen, closePanel } = useLayout()
const { sections } = useNavGroups()
const { toggleTheme } = useTheme()
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)

const playerOpen = ref(false)
const moreOpen = ref(false)

/**
 * 平板 / 大屏分屏：宽度足够时右侧常驻「正在播放」栏，左侧继续浏览曲库。
 * 用 matchMedia 而非窗口宽度缓存，系统分屏、折叠屏展开、旋转都会实时切换。
 */
const SPLIT_QUERY = '(min-width: 900px)'
const isWide = ref(false)
let splitMedia: MediaQueryList | null = null
function onSplitChange(event: MediaQueryListEvent): void {
  isWide.value = event.matches
}
onMounted(() => {
  if (typeof window === 'undefined' || !window.matchMedia) return
  splitMedia = window.matchMedia(SPLIT_QUERY)
  isWide.value = splitMedia.matches
  splitMedia.addEventListener('change', onSplitChange)
})
onUnmounted(() => {
  splitMedia?.removeEventListener('change', onSplitChange)
  splitMedia = null
})

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const hasTrack = computed(() => Boolean(track.value))
const isPlaying = computed(() => snapshot.value.status === 'playing')
const progressRatio = computed(() => {
  const d = snapshot.value.durationMs
  return d > 0 ? Math.min(1, snapshot.value.positionMs / d) : 0
})

/** 页头标题：优先路由 meta.titleKey，详情页回落分组标题 */
const pageTitle = computed(() => {
  const key = route.meta.titleKey
  if (typeof key === 'string' && key) return resolveNavLabel(key)
  return resolveNavLabel('nav.songs')
})

/** 曲库分类快捷条：与桌面侧栏 / 原顶部页签同源，顺序由路由表决定 */
const quickItems = computed(
  () => sections.value.find((s) => s.group === 'library')?.items ?? [],
)
const showQuickBar = computed(() => isLibraryActive.value && !isSearchActive.value)

const isHome = computed(() => route.name === 'songs')
const isSearchActive = computed(() => route.path.startsWith('/search'))
const isLibraryActive = computed(() => String(route.meta.nav ?? '') === 'library')
const isSettingsActive = computed(() => route.path.startsWith('/settings'))

/** 非缓存路由的占位：与 App.vue 的 KeepAlive 策略一致 */
const IdlePlaceholder = defineComponent({
  name: 'TouchIdlePlaceholder',
  setup: () => () => h('div', { class: 'touch-shell__idle', 'aria-hidden': 'true' }),
})
function isCacheable(meta: RouteMeta): boolean {
  return meta.keepAlive === true
}

function goHome(): void {
  if (!isHome.value) void router.push('/songs')
}
function goSearch(): void {
  void router.push('/search')
}
function goSettings(): void {
  void router.push('/settings')
}

/** 播放页与「更多」抽屉互斥，避免两层 fixed 覆盖叠在一起 */
function openPlayer(): void {
  moreOpen.value = false
  playerOpen.value = true
}
function openMore(): void {
  playerOpen.value = false
  moreOpen.value = true
}

/** 底部主按钮：真实播放/暂停切换，图标与状态一致；无曲目时展开播放页 */
function onFabClick(): void {
  if (!hasTrack.value) {
    openPlayer()
    return
  }
  void playerStore.toggle()
}

/** 关闭实验开关立即回到原界面（乐观更新由 lab store 完成） */
function backToClassic(): void {
  moreOpen.value = false
  playerOpen.value = false
  closePanel()
  void lab.setEnabled(FEATURE_ID, false)
}

/* 迷你播放条上滑展开：纵向位移占优时触发，横向滑动不误判 */
let touchStartY = 0
let touchStartX = 0
function onMiniTouchStart(event: TouchEvent): void {
  touchStartY = event.touches[0]?.clientY ?? 0
  touchStartX = event.touches[0]?.clientX ?? 0
}
function onMiniTouchEnd(event: TouchEvent): void {
  const dy = (event.changedTouches[0]?.clientY ?? 0) - touchStartY
  const dx = (event.changedTouches[0]?.clientX ?? 0) - touchStartX
  if (dy < -50 && Math.abs(dx) < 60) openPlayer()
}
</script>

<template>
  <!--
    根节点保留 .app-shell：兼容 lab-backdrop.css 的全局选择器。
    刻意不加 .app-shell--mobile —— 本组件作为 App.vue 的子组件，根元素会继承
    父级 scoped 属性；若加上该 class，父级 .app-shell--mobile 的 grid 规则会
    与本外壳的三段式 grid 冲突。下面的 .app-shell.touch-shell 双类选择器
    特异性更高，可稳定压过父级 .app-shell 的规则。
  -->
  <div class="app-shell touch-shell" :class="{ 'touch-shell--backdrop': props.backdrop }">
    <div v-if="props.backdrop" class="app-backdrop" aria-hidden="true" />
    <!-- 顶部轻量页头 -->
    <header class="touch-shell__header">
      <button
        type="button"
        class="touch-shell__header-btn"
        :aria-label="t('lab.touchUi.navHome')"
        @click="goHome"
      >
        <Icon :name="isHome ? 'music-note' : 'back'" :size="22" />
      </button>
      <h1 class="touch-shell__title">{{ pageTitle }}</h1>
      <!-- 搜索已常驻底部拇指导航，页头不再重复放置同一入口 -->
      <div class="touch-shell__header-actions">
        <button type="button" class="touch-shell__header-btn" :aria-label="t('lab.touchUi.themeToggle')" @click="toggleTheme()">
          <Icon name="sun" :size="20" />
        </button>
      </div>
    </header>

    <!-- 内容区：全部原路由 / 视图原样复用 -->
    <main class="touch-shell__content">
      <!-- 曲库分类快捷条：常用分类一步直达，不必每次打开「更多」抽屉 -->
      <div v-if="showQuickBar" class="touch-shell__quick u-scroll" role="navigation" :aria-label="t('lab.touchUi.librarySection')">
        <button
          v-for="item in quickItems"
          :key="item.name"
          type="button"
          class="touch-shell__quick-item"
          :class="{ 'touch-shell__quick-item--active': route.path === item.path }"
          :aria-current="route.path === item.path ? 'page' : undefined"
          @click="router.push(item.path)"
        >
          <Icon :name="item.icon" :size="16" />
          <span>{{ item.label }}</span>
        </button>
      </div>

      <div class="touch-shell__scroll u-scroll">
        <div class="touch-shell__pad">
          <RouterView v-slot="{ Component, route: currentRoute }">
            <KeepAlive :max="12">
              <component
                :is="isCacheable(currentRoute.meta) ? Component : IdlePlaceholder"
                :key="isCacheable(currentRoute.meta) ? `view:${String(currentRoute.name)}` : 'idle'"
              />
            </KeepAlive>
            <component
              v-if="!isCacheable(currentRoute.meta)"
              :is="Component"
              :key="currentRoute.fullPath"
            />
          </RouterView>
        </div>
      </div>

      <!-- 悬浮迷你播放条：置于内容区内、底部导航之上，点按/上滑展开全屏播放页 -->
      <div
        v-if="hasTrack"
        class="touch-shell__mini"
        role="button"
        tabindex="0"
        :aria-label="t('lab.touchUi.openPlayer')"
        @click="openPlayer()"
        @keydown.enter="openPlayer()"
        @keydown.space.prevent="openPlayer()"
        @touchstart.passive="onMiniTouchStart"
        @touchend.passive="onMiniTouchEnd"
      >
        <span class="touch-shell__mini-progress" :style="{ width: `${progressRatio * 100}%` }" aria-hidden="true" />
        <img class="touch-shell__mini-cover" :src="coverUrl ?? defaultCover" :alt="track?.title ?? ''" />
        <span class="touch-shell__mini-text">
          <span class="touch-shell__mini-title">{{ track?.title }}</span>
          <span class="touch-shell__mini-artist">{{ (track?.artists ?? []).join(' / ') }}</span>
        </span>
        <button
          type="button"
          class="touch-shell__mini-btn"
          :aria-label="t('lab.touchUi.miniPrevious')"
          @click.stop="playerStore.previous()"
        >
          <Icon name="previous" :size="22" />
        </button>
        <button
          type="button"
          class="touch-shell__mini-btn"
          :aria-label="t('lab.touchUi.miniNext')"
          @click.stop="playerStore.next()"
        >
          <Icon name="next" :size="22" />
        </button>
      </div>
    </main>

    <!-- 平板宽屏：右侧常驻「正在播放」栏，与左侧曲库列表形成双栏分屏 -->
    <aside v-if="isWide" class="touch-shell__side" :aria-label="t('lab.touchUi.sideTitle')">
      <TouchSidePanel @expand="openPlayer()" />
    </aside>

    <!-- 底部导航：拇指区常驻，全部 ≥48px 热区 -->
    <nav class="touch-shell__nav" :aria-label="t('lab.touchUi.tabletNavLabel')">
      <button
        type="button"
        class="touch-shell__nav-item"
        :class="{ 'touch-shell__nav-item--active': isLibraryActive && !isSearchActive }"
        :aria-current="isLibraryActive && !isSearchActive ? 'page' : undefined"
        @click="goHome"
      >
        <Icon name="music-note" :size="22" />
        <span>{{ t('lab.touchUi.tabLibrary') }}</span>
      </button>
      <button
        type="button"
        class="touch-shell__nav-item"
        :class="{ 'touch-shell__nav-item--active': isSearchActive }"
        :aria-current="isSearchActive ? 'page' : undefined"
        @click="goSearch"
      >
        <Icon name="search" :size="22" />
        <span>{{ t('lab.touchUi.tabSearch') }}</span>
      </button>
      <button
        type="button"
        class="touch-shell__nav-fab"
        :aria-label="isPlaying ? t('lab.touchUi.miniPause') : t('lab.touchUi.miniPlay')"
        @click="onFabClick()"
      >
        <Icon :name="isPlaying ? 'pause' : 'play'" :size="26" />
      </button>
      <button
        type="button"
        class="touch-shell__nav-item"
        :class="{ 'touch-shell__nav-item--active': isSettingsActive }"
        :aria-current="isSettingsActive ? 'page' : undefined"
        @click="goSettings"
      >
        <Icon name="settings" :size="22" />
        <span>{{ resolveNavLabel('nav.settings') }}</span>
      </button>
      <button type="button" class="touch-shell__nav-item" :aria-label="t('lab.touchUi.navMore')" @click="openMore()">
        <Icon name="more-horizontal" :size="22" />
        <span>{{ t('lab.touchUi.navMore') }}</span>
      </button>
    </nav>

    <!-- 右面板（歌词/队列/曲目信息）：复用原组件，改为全屏覆盖层 -->
    <Transition name="touch-panel">
      <aside v-if="isPanelOpen" class="touch-shell__panel" :aria-label="resolveNavLabel('nav.panel-label')">
        <RightPanel />
      </aside>
    </Transition>

    <TouchNowPlaying :open="playerOpen" @close="playerOpen = false" />
    <TouchMoreSheet :open="moreOpen" @close="moreOpen = false" @back-to-classic="backToClassic" />
  </div>
</template>

<style scoped>
/* 双类选择器：特异性高于 App.vue 的 .app-shell/.app-shell--mobile scoped 规则，
   避免父级五区网格覆盖本外壳的三段式布局 */
.app-shell.touch-shell {
  /* 单列三段：页头 / 内容 / 底部导航；避开 Android 系统状态栏与手势条 */
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  grid-template-rows: auto minmax(0, 1fr) auto;
  grid-template-areas: 'header' 'content' 'nav';
  /* 沿用原 .app-shell--mobile 的结论：不用 100dvh —— 部分 Android WebView
     对其计算异常会把外壳高度算成 0，表现为整屏只剩 body 底色（黑屏）。 */
  height: 100%;
  min-height: 100vh;
  padding-top: var(--app-inset-top, 0px);
  padding-bottom: var(--app-inset-bottom, 0px);
  padding-left: var(--app-inset-left, 0px);
  padding-right: var(--app-inset-right, 0px);
  overflow: hidden;
  color: var(--color-text-primary);
  background-color: var(--color-bg-base);
}

/* 皮肤配色 / 壁纸实验开启时：让外壳与各表层半透明，与 lab-backdrop.css
   对原外壳的处理保持一致，避免底纹被实底盖住 */
.touch-shell--backdrop.app-shell.touch-shell {
  background-color: transparent;
}

.touch-shell--backdrop .touch-shell__header,
.touch-shell--backdrop .touch-shell__content,
.touch-shell--backdrop .touch-shell__nav {
  background-color: color-mix(in srgb, var(--color-bg-surface) 88%, transparent);
}

.touch-shell__header {
  grid-area: header;
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-height: 56px;
  padding: var(--space-1) var(--space-3);
  background-color: var(--color-bg-surface);
  border-bottom: 1px solid var(--color-border-subtle);
}

.touch-shell__title {
  flex: 1 1 auto;
  min-width: 0;
  margin: 0;
  font-size: 19px;
  font-weight: var(--font-weight-semibold);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.touch-shell__header-actions {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: var(--space-1);
}

.touch-shell__header-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 44px;
  height: 44px;
  color: var(--color-text-secondary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-shell__header-btn:active {
  background-color: var(--color-bg-active);
}

.touch-shell__content {
  grid-area: content;
  position: relative;
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  background-color: var(--color-bg-surface);
}

/* 曲库分类快捷条：横向滚动、可点区域 ≥40px，scroll-snap 让翻页更顺手 */
.touch-shell__quick {
  flex: 0 0 auto;
  display: flex;
  gap: var(--space-2);
  padding: var(--space-2) var(--space-3);
  overflow-x: auto;
  overflow-y: hidden;
  scroll-snap-type: x proximity;
  scrollbar-width: none;
  border-bottom: 1px solid var(--color-border-subtle);
}

.touch-shell__quick::-webkit-scrollbar {
  display: none;
}

.touch-shell__quick-item {
  display: inline-flex;
  align-items: center;
  gap: var(--space-1);
  flex: 0 0 auto;
  min-height: 40px;
  padding: 0 var(--space-3);
  font: inherit;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  white-space: nowrap;
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-full);
  cursor: pointer;
  scroll-snap-align: start;
  -webkit-tap-highlight-color: transparent;
}

.touch-shell__quick-item--active {
  color: var(--color-brand);
  border-color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.touch-shell__scroll {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
}

/* 留出迷你播放条 + 悬浮边距，避免列表最后一项被遮住 */
.touch-shell__pad {
  padding: var(--space-3);
  padding-bottom: calc(var(--space-6) + 76px);
}

.touch-shell__idle {
  min-height: 0;
}

.touch-shell__mini {
  position: absolute;
  right: var(--space-3);
  bottom: var(--space-3);
  left: var(--space-3);
  display: flex;
  align-items: center;
  gap: var(--space-2);
  height: 64px;
  padding: 0 var(--space-2);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-lg);
  box-shadow: 0 8px 28px rgb(0 0 0 / 32%);
  overflow: hidden;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
  touch-action: pan-y;
}

.touch-shell__mini-progress {
  position: absolute;
  bottom: 0;
  left: 0;
  height: 2px;
  background-color: var(--color-brand);
  transition: width 250ms linear;
  pointer-events: none;
}

.touch-shell__mini-cover {
  flex: 0 0 auto;
  width: 44px;
  height: 44px;
  border-radius: var(--radius-sm);
  object-fit: cover;
}

.touch-shell__mini-text {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.touch-shell__mini-title,
.touch-shell__mini-artist {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.touch-shell__mini-title {
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-primary);
}

.touch-shell__mini-artist {
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.touch-shell__mini-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 44px;
  height: 44px;
  color: var(--color-text-primary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-shell__mini-btn:active {
  background-color: var(--color-bg-active);
}

/* ---- 底部导航 ---- */
.touch-shell__nav {
  grid-area: nav;
  display: grid;
  grid-template-columns: repeat(5, 1fr);
  align-items: center;
  min-height: 64px;
  padding: var(--space-1) var(--space-2);
  background-color: var(--color-bg-elevated);
  border-top: 1px solid var(--color-border-subtle);
}

.touch-shell__nav-item {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 2px;
  min-height: 56px;
  padding: var(--space-1);
  font: inherit;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-md);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.touch-shell__nav-item--active {
  color: var(--color-brand);
}

.touch-shell__nav-item:active {
  background-color: var(--color-bg-active);
}

.touch-shell__nav-fab {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  justify-self: center;
  width: 52px;
  height: 52px;
  margin-top: -18px;
  color: var(--color-bg-base);
  background-color: var(--color-brand);
  border: 0;
  border-radius: var(--radius-full);
  box-shadow: 0 6px 18px rgb(0 0 0 / 28%);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

/* ---- 右面板覆盖层 ---- */
.touch-shell__panel {
  position: fixed;
  inset: 0;
  /* 必须高于全屏播放页与功能抽屉（--z-dropdown=100），否则从播放页点
     「歌词 / 队列 / 曲目信息」时面板会被播放页盖住；仍低于全局模态框。 */
  z-index: calc(var(--z-dropdown, 100) + 10);
  padding-top: var(--app-inset-top, 0px);
  background-color: var(--color-bg-sidebar);
}

.touch-panel-enter-active,
.touch-panel-leave-active {
  transition: opacity 180ms ease;
}

.touch-panel-enter-from,
.touch-panel-leave-to {
  opacity: 0;
}

/* ---- 平板：底部导航改左侧导航栏，迷你条收窄并靠右 ---- */
@media (min-width: 720px) {
  .app-shell.touch-shell {
    grid-template-columns: 84px minmax(0, 1fr);
    grid-template-rows: auto minmax(0, 1fr);
    grid-template-areas:
      'nav header'
      'nav content';
  }

  .touch-shell__nav {
    grid-area: nav;
    display: flex;
    flex-direction: column;
    justify-content: flex-start;
    gap: var(--space-2);
    min-height: 0;
    padding: var(--space-3) var(--space-2);
    border-top: 0;
    border-right: 1px solid var(--color-border-subtle);
  }

  .touch-shell__nav-item {
    flex: 0 0 auto;
    min-height: 64px;
  }

  .touch-shell__nav-fab {
    margin-top: var(--space-2);
  }

  .touch-shell__mini {
    right: var(--space-4);
    left: auto;
    width: min(420px, 46vw);
  }

  .touch-shell__pad {
    padding: var(--space-4);
    padding-bottom: calc(var(--space-6) + 76px);
  }
}

/* ---- 平板宽屏：左侧导航 / 中间曲库 / 右侧正在播放，形成双栏分屏 ---- */
.touch-shell__side {
  display: none;
}

@media (min-width: 900px) {
  .app-shell.touch-shell {
    grid-template-columns: 84px minmax(0, 1fr) minmax(300px, 34%);
    grid-template-rows: auto minmax(0, 1fr);
    grid-template-areas:
      'nav header side'
      'nav content side';
  }

  .touch-shell__side {
    display: flex;
    grid-area: side;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
    border-left: 1px solid var(--color-border-subtle);
    background-color: var(--color-bg-surface);
  }

  /* 右侧已有进度与完整播放控制，迷你条不再叠加第二套 */
  .touch-shell__mini {
    display: none;
  }

  .touch-shell__pad {
    padding-bottom: var(--space-6);
  }
}

/* 横屏手机：压缩页头与导航高度，把纵向空间还给内容 */
@media (orientation: landscape) and (max-height: 520px) {
  .touch-shell__header {
    min-height: 44px;
  }

  .touch-shell__nav {
    min-height: 48px;
  }

  .touch-shell__nav-item {
    flex-direction: row;
    gap: var(--space-1);
    min-height: 44px;
  }

  .touch-shell__nav-fab {
    width: 42px;
    height: 42px;
    margin-top: 0;
  }

  .touch-shell__mini {
    height: 52px;
  }
}
</style>
