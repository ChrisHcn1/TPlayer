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
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLyricsStore } from '../../stores/lyrics'
import { useLabStore } from '../../stores/lab'
import { useLayout } from '../../composables/useLayout'
import { useNavGroups } from '../../composables/useNavGroups'
import { useAmberUi } from '../../composables/useAmberUi'
import { usePenpotUi } from '../../composables/usePenpotUi'
import { carAutoDriveEnabled, isCarDevice } from '../../services/androidEnv'
import { useTheme } from '../../composables/useTheme'
import { useTrackCover } from '../../composables/useTrackCover'
import { resolveNavLabel } from '../../i18n/nav'
import { t } from '../../i18n'
import { BACK_PRIORITY, registerBackHandler } from '../../services/androidBack'
import Icon from '../common/Icon.vue'
import ShellViewHost from '../layout/ShellViewHost.vue'
import RightPanel from '../layout/RightPanel.vue'
import TouchNowPlaying from './TouchNowPlaying.vue'
import TouchNowPlayingAmber from './TouchNowPlayingAmber.vue'
import TouchHomeAmber from './TouchHomeAmber.vue'
import TouchSidePanel from './TouchSidePanel.vue'
import TouchMoreSheet from './TouchMoreSheet.vue'
import TouchDrivingMode from './TouchDrivingMode.vue'
import defaultCover from '../../assets/default-cover.svg'

const FEATURE_ID = 'touch-ui'

/** 底纹层（皮肤配色实验）：由 App.vue 传入，保持与原外壳一致的表现 */
const props = withDefaults(defineProps<{ backdrop?: boolean }>(), { backdrop: false })

const route = useRoute()
const router = useRouter()
const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const lab = useLabStore()
const lyricsStore = useLyricsStore()
const { snapshot } = storeToRefs(playerStore)
const { lyrics: shellLyrics } = storeToRefs(lyricsStore)
const { isPanelOpen, closePanel, closeNowPlaying } = useLayout()
const { sections } = useNavGroups()
// 琥珀金界面（amber-ui）：开启时 4 tab 导航 / 主页卡片 / 卡片式播放页；关闭时全部走原分支
const amberOn = useAmberUi()
// 多主题界面（penpot-ui）：移动端复用 4 tab 导航，但采用品牌色胶囊高亮的选中态
const penpotOn = usePenpotUi()
/** 4 tab（库/发现/搜索/设置）变体：琥珀金与多主题共用导航骨架，样式分支不同 */
const fourTabNav = computed(() => amberOn.value || penpotOn.value)
const { toggleTheme } = useTheme()
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)

const playerOpen = ref(false)
const moreOpen = ref(false)
/** 驾驶模式：车机/手机通用的大按钮覆盖层，返回键优先退出 */
const drivingOpen = ref(false)

/**
 * 全屏覆盖层（封面播放页 / 驾驶模式）打开后，把底层内容整树 visibility:hidden。
 * 这些子树被完全遮住但仍会随 250ms 进度事件重排重绘（曲库列表 / 右侧栏 /
 * 迷你条），在弱 GPU 车机 WebView 上是封面模式界面无响应的主要来源之一。
 * 延迟到入场动画播完再遮挡，避免滑入期间底层闪黑；关闭时立即恢复。
 */
const shellOccluded = ref(false)
let occludeTimer: ReturnType<typeof setTimeout> | null = null
watch([playerOpen, drivingOpen], ([player, driving]) => {
  if (occludeTimer !== null) {
    clearTimeout(occludeTimer)
    occludeTimer = null
  }
  if (player || driving) {
    occludeTimer = setTimeout(() => {
      occludeTimer = null
      shellOccluded.value = true
    }, 300)
  } else {
    shellOccluded.value = false
  }
})

/**
 * 返回键按视觉 z 序分层：驾驶模式 z-index 420，必须比面板 / 封面放大层先关闭，
 * 否则物理返回会连续关掉看不见的下层，表现为「点了没反应 / 回不了首页」。
 */
const disposeDrivingBackHandler = registerBackHandler(() => {
  if (!drivingOpen.value) return false
  drivingOpen.value = false
  return true
}, BACK_PRIORITY.drivingOverlay)

const disposeShellBackHandler = registerBackHandler(() => {
  if (playerOpen.value) {
    playerOpen.value = false
    return true
  }
  if (moreOpen.value) {
    moreOpen.value = false
    return true
  }
  return false
}, BACK_PRIORITY.shellOverlay)

/**
 * 平板 / 大屏分屏：宽度足够时右侧常驻「正在播放」栏，左侧继续浏览曲库。
 * 用 matchMedia 而非窗口宽度缓存，系统分屏、折叠屏展开、旋转都会实时切换。
 */
// 车机 WebView 常见 CSS 宽度 800px 左右，900px 会让右侧封面歌词栏整体不渲染。
// 与下方 CSS 的 @media 阈值保持一致（720px 起分屏）。
const SPLIT_WIDTH = 720
const SPLIT_QUERY = `(min-width: ${SPLIT_WIDTH}px)`
// 部分车机 WebView 的 matchMedia 不随旋转/分屏更新，甚至直接不可用；
// 初值用 innerWidth 兜底，后续 resize 再校正，确保右侧封面栏不会因为
// 查询失效而整列不渲染。
const isWide = ref(
  typeof window !== 'undefined' && typeof window.innerWidth === 'number'
    ? window.innerWidth >= SPLIT_WIDTH
    : false,
)
let splitMedia: MediaQueryList | null = null
function syncWide(): void {
  const mediaMatches = splitMedia?.matches === true
  const widthMatches =
    typeof window !== 'undefined' &&
    typeof window.innerWidth === 'number' &&
    window.innerWidth >= SPLIT_WIDTH
  isWide.value = mediaMatches || widthMatches
}
function onSplitChange(): void {
  syncWide()
}
onMounted(() => {
  if (typeof window === 'undefined') return
  if (typeof window.matchMedia === 'function') {
    splitMedia = window.matchMedia(SPLIT_QUERY)
    splitMedia.addEventListener?.('change', onSplitChange)
  }
  syncWide()
  window.addEventListener('resize', syncWide)
})
onUnmounted(() => {
  disposeDrivingBackHandler()
  disposeShellBackHandler()
  if (occludeTimer !== null) {
    clearTimeout(occludeTimer)
    occludeTimer = null
  }
  splitMedia?.removeEventListener?.('change', onSplitChange)
  splitMedia = null
  if (typeof window !== 'undefined') window.removeEventListener('resize', syncWide)
})

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const hasTrack = computed(() => Boolean(track.value))
const isPlaying = computed(() => snapshot.value.status === 'playing')

/**
 * 车机：本次会话首个曲目就位时自动进入驾驶模式（设置里可关闭）。
 * 车机触屏布局下主界面仍可正常操作，自动进入只是将交互面收敛到大按钮，
 * 用户退出后本会话不再打断。
 */
let carDriveOffered = false
watch(
  [isCarDevice, hasTrack],
  ([car, ready]) => {
    if (!car || !ready || carDriveOffered || !carAutoDriveEnabled()) return
    carDriveOffered = true
    openDriving()
  },
)
const progressRatio = computed(() => {
  const d = snapshot.value.durationMs
  return d > 0 ? Math.min(1, snapshot.value.positionMs / d) : 0
})

// 窄屏兜底歌词：右侧栏只在宽屏存在，迷你播放条补一行当前歌词；
// 同时在这里主动触发 load，避免窄屏时歌词从未被请求。
watch(
  () => snapshot.value.trackId,
  (id) => {
    if (id) void lyricsStore.load(id)
  },
  { immediate: true },
)
const currentLyricLine = computed(() => {
  const data = shellLyrics.value
  const lines = data?.lines ?? []
  if (lines.length === 0) return ''
  const index = lyricsStore.currentLineIndexAt(snapshot.value.positionMs, snapshot.value.durationMs)
  return lines[index >= 0 ? index : 0]?.text ?? ''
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
const isDiscoverActive = computed(() => route.path.startsWith('/albums'))
const isSettingsActive = computed(() => route.path.startsWith('/settings'))

/** 一次性收掉全部浮层：返回首页 / 关闭实验外壳时必须清干净，避免隐形覆盖层吃掉点击 */
function closeOverlays(): void {
  drivingOpen.value = false
  playerOpen.value = false
  moreOpen.value = false
  closePanel()
  closeNowPlaying()
}

function goHome(): void {
  closeOverlays()
  if (!isHome.value) {
    void router.push('/songs')
  } else if (route.query.format !== undefined) {
    // 已在曲库却残留 ?format=dsd 等筛选参数（A-01）：清掉才算真正回到全库
    const query = { ...route.query }
    delete query.format
    void router.replace({ path: '/songs', query })
  }
}
function goSearch(): void {
  closeOverlays()
  void router.push('/search')
}
/** 琥珀金界面「发现」页签：专辑网格 */
function goDiscover(): void {
  closeOverlays()
  void router.push('/albums')
}
function goSettings(): void {
  closeOverlays()
  void router.push('/settings')
}

/** 各浮层互斥：避免驾驶模式 / 播放页 / 抽屉叠在一起产生无响应假象 */
function openPlayer(): void {
  drivingOpen.value = false
  moreOpen.value = false
  closeNowPlaying()
  playerOpen.value = true
}
function openMore(): void {
  drivingOpen.value = false
  playerOpen.value = false
  moreOpen.value = true
}
function openDriving(): void {
  playerOpen.value = false
  moreOpen.value = false
  closePanel()
  closeNowPlaying()
  drivingOpen.value = true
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
  closeOverlays()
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
  <div
    class="app-shell touch-shell"
    :class="{
      'touch-shell--backdrop': props.backdrop,
      'touch-shell--occluded': shellOccluded,
      'touch-shell--car': isCarDevice,
      'touch-shell--penpot': penpotOn && !amberOn,
    }"
  >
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
        <!-- 琥珀金界面：「更多」从底栏移到页头（4 tab 导航不含更多入口） -->
        <button
          v-if="fourTabNav"
          type="button"
          class="touch-shell__header-btn"
          :aria-label="t('lab.touchUi.navMore')"
          @click="openMore()"
        >
          <Icon name="more-horizontal" :size="20" />
        </button>
        <button
          type="button"
          class="touch-shell__header-btn"
          :aria-label="t('lab.touchUi.drivingMode')"
          :title="t('lab.touchUi.drivingMode')"
          @click="openDriving()"
        >
          <Icon name="disc" :size="20" />
        </button>
        <button type="button" class="touch-shell__header-btn" :aria-label="t('lab.touchUi.themeToggle')" @click="toggleTheme()">
          <Icon name="sun" :size="20" />
        </button>
      </div>
    </header>

    <!-- 内容区：全部原路由 / 视图原样复用 -->
    <main class="touch-shell__content">
      <!-- 琥珀金界面：主页卡片网格（替代横向快捷条，分类一步直达） -->
      <TouchHomeAmber v-if="amberOn && isHome" />
      <!-- 曲库分类快捷条：常用分类一步直达，不必每次打开「更多」抽屉
           （琥珀金界面下主页由卡片网格承载，快捷条仅其余曲库页显示） -->
      <div v-if="showQuickBar && !(amberOn && isHome)" class="touch-shell__quick u-scroll" role="navigation" :aria-label="t('lab.touchUi.librarySection')">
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
        <div class="touch-shell__pad" :class="{ 'touch-shell__pad--mini': hasTrack }">
          <!-- 各外壳共用的内容宿主：RouterView + 常驻 KeepAlive -->
          <ShellViewHost />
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
        <img class="touch-shell__mini-cover" :src="coverUrl ?? defaultCover" :alt="track?.title ?? ''" loading="lazy" decoding="async" />
        <span class="touch-shell__mini-text">
          <span class="touch-shell__mini-title">{{ track?.title }}</span>
          <span class="touch-shell__mini-artist">{{ (track?.artists ?? []).join(' / ') }}</span>
          <span v-if="!isWide && currentLyricLine" class="touch-shell__mini-lyric">
            {{ currentLyricLine }}
          </span>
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
        <!-- 琥珀金界面：4 tab 后无 FAB，迷你条补金色播放/暂停键承接主按钮职能 -->
        <button
          v-if="fourTabNav"
          type="button"
          class="touch-shell__mini-btn touch-shell__mini-btn--play"
          :aria-label="isPlaying ? t('lab.touchUi.miniPause') : t('lab.touchUi.miniPlay')"
          @click.stop="onFabClick()"
        >
          <Icon :name="isPlaying ? 'pause' : 'play'" :size="22" />
        </button>
      </div>
    </main>

    <!-- 平板宽屏：右侧常驻「正在播放」栏，与左侧曲库列表形成双栏分屏 -->
    <aside v-if="isWide" class="touch-shell__side" :aria-label="t('lab.touchUi.sideTitle')">
      <TouchSidePanel @expand="openPlayer()" />
    </aside>

    <!-- 底部导航：拇指区常驻，全部 ≥48px 热区；琥珀金界面为 4 tab（库/发现/搜索/设置） -->
    <nav
      class="touch-shell__nav"
      :class="{ 'touch-shell__nav--amber': amberOn, 'touch-shell__nav--penpot': penpotOn && !amberOn }"
      :aria-label="t('lab.touchUi.tabletNavLabel')"
    >
      <template v-if="fourTabNav">
        <button
          type="button"
          class="touch-shell__nav-item"
          :class="{ 'touch-shell__nav-item--active': isLibraryActive && !isSearchActive && !isDiscoverActive }"
          :aria-current="isLibraryActive && !isSearchActive && !isDiscoverActive ? 'page' : undefined"
          @click="goHome"
        >
          <Icon name="music-note" :size="22" />
          <span>{{ t('lab.touchUi.tabLibrary') }}</span>
        </button>
        <button
          type="button"
          class="touch-shell__nav-item"
          :class="{ 'touch-shell__nav-item--active': isDiscoverActive }"
          :aria-current="isDiscoverActive ? 'page' : undefined"
          @click="goDiscover"
        >
          <Icon name="disc" :size="22" />
          <span>{{ t('nav.discover') }}</span>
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
          class="touch-shell__nav-item"
          :class="{ 'touch-shell__nav-item--active': isSettingsActive }"
          :aria-current="isSettingsActive ? 'page' : undefined"
          @click="goSettings"
        >
          <Icon name="settings" :size="22" />
          <span>{{ resolveNavLabel('nav.settings') }}</span>
        </button>
      </template>
      <template v-else>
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
      </template>
    </nav>

    <!-- 右面板（歌词/队列/曲目信息）：复用原组件，改为全屏覆盖层 -->
    <Transition name="touch-panel">
      <aside v-if="isPanelOpen" class="touch-shell__panel" :aria-label="resolveNavLabel('nav.panel-label')">
        <RightPanel />
      </aside>
    </Transition>

    <!-- 全屏播放页：琥珀金界面为卡片式播放页，关闭开关回到原播放页 -->
    <TouchNowPlayingAmber v-if="amberOn" :open="playerOpen" @close="playerOpen = false" />
    <TouchNowPlaying v-else :open="playerOpen" @close="playerOpen = false" />
    <TouchDrivingMode :open="drivingOpen" @close="drivingOpen = false" @home="goHome()" />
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
  /* 车机 / 行驶中触控：分类按钮同样保证 44px 最小热区 */
  min-height: 44px;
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
  padding-bottom: var(--space-3);
}
/* 仅迷你播放条存在时再为它留出空间，避免无曲目/全屏播放页底部留白 */
.touch-shell__pad--mini {
  padding-bottom: calc(var(--space-6) + 76px);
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
  box-shadow: var(--shadow-elevation-3);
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

.touch-shell__mini-lyric {
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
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

/* 琥珀金界面：迷你条金色播放/暂停键（4 tab 后的主按钮） */
.touch-shell__mini-btn--play {
  color: var(--color-on-brand);
  background-color: var(--color-brand-solid);
}

.touch-shell__mini-btn--play:active {
  background-color: var(--color-brand-active);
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

/* 琥珀金界面：4 tab（无 FAB / 更多） */
.touch-shell__nav--amber {
  grid-template-columns: repeat(4, 1fr);
}

/* 多主题界面（penpot）：4 tab + 胶囊高亮。penpot 的 radius 体系已随令牌注入，
   这里只补导航结构差异：选中项以品牌色胶囊承载，而非仅文字变色。 */
.touch-shell__nav--penpot {
  grid-template-columns: repeat(4, 1fr);
}

.touch-shell__nav--penpot .touch-shell__nav-item--active {
  color: var(--color-brand);
  background-color: var(--color-brand-subtle);
  border-radius: var(--radius-full);
}

.touch-shell__nav--penpot .touch-shell__nav-fab {
  background-color: var(--color-brand-solid);
  color: var(--color-on-brand);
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
  box-shadow: var(--shadow-elevation-2);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

/* ---- 右面板覆盖层 ---- */
.touch-shell__panel {
  position: fixed;
  inset: 0;
  /* 必须高于全屏播放页与功能抽屉（--z-shell-overlay=100），否则从播放页点
     「歌词 / 队列 / 曲目信息」时面板会被播放页盖住；仍低于全屏接管与全局模态框。 */
  z-index: calc(var(--z-shell-overlay, 100) + 10);
  padding-top: var(--app-inset-top, 0px);
  padding-left: var(--app-inset-left, 0px);
  padding-right: var(--app-inset-right, 0px);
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
    padding-bottom: var(--space-4);
  }
  .touch-shell__pad--mini {
    padding-bottom: calc(var(--space-6) + 76px);
  }
}

/* ---- 平板宽屏：左侧导航 / 中间曲库 / 右侧正在播放，形成双栏分屏 ---- */
.touch-shell__side {
  display: none;
}

@media (min-width: 720px) {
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

/* 横屏低高度（手机横屏 / 800×480 车机）：压缩页头与导航，把纵向空间还给内容。
   不设 max-width 上限——800×480 这类宽横屏车机同样属于低高度场景，必须覆盖。 */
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
    width: 44px;
    height: 44px;
    margin-top: 0;
  }

  .touch-shell__mini {
    height: 52px;
  }

  /* 低高度下分类快捷条占据一整行却只承载次要入口；隐藏它，让核心内容区
     首屏即可见（分类仍可从「更多」抽屉进入）。 */
  .touch-shell__quick {
    display: none;
  }

  /* 列表工具条改为单行紧凑排布：压缩上下内边距与换行间距，避免搜索/筛选
     两行叠加把空状态与曲目列表挤出仅剩的内容区。 */
  .touch-shell__content :deep(.list-toolbar) {
    padding-top: var(--space-1);
    padding-bottom: var(--space-1);
    row-gap: var(--space-1);
    min-height: 0;
  }
}

/* ---- 窄屏 / 低分辨率屏（≤480px）：缩小按钮与间距，避免遮挡内容 ---- */
@media (max-width: 480px) {
  .touch-shell__header {
    min-height: 48px;
    padding: var(--space-1) var(--space-2);
    gap: var(--space-1);
  }

  .touch-shell__title {
    font-size: 17px;
  }

  .touch-shell__header-btn {
    width: 40px;
    height: 40px;
  }

  .touch-shell__quick {
    gap: var(--space-1);
    padding: var(--space-1) var(--space-2);
  }

  .touch-shell__quick-item {
    min-height: 40px;
    padding: 0 var(--space-2);
    font-size: 11px;
  }

  .touch-shell__pad {
    padding: var(--space-2);
  }

  .touch-shell__pad--mini {
    padding-bottom: calc(var(--space-4) + 64px);
  }

  .touch-shell__mini {
    height: 56px;
    padding: 0 var(--space-1);
    gap: var(--space-1);
  }

  .touch-shell__mini-cover {
    width: 40px;
    height: 40px;
  }

  .touch-shell__mini-btn {
    width: 40px;
    height: 40px;
  }

  .touch-shell__nav {
    min-height: 56px;
    padding: var(--space-1);
  }

  .touch-shell__nav-item {
    min-height: 48px;
    gap: 1px;
    font-size: 10px;
  }

  .touch-shell__nav-fab {
    width: 46px;
    height: 46px;
  }
}

/* ---- 超窄屏（≤360px）：进一步收紧 ---- */
@media (max-width: 360px) {
  .touch-shell__header {
    min-height: 44px;
  }

  .touch-shell__title {
    font-size: 15px;
  }

  .touch-shell__header-btn {
    width: 36px;
    height: 36px;
  }

  .touch-shell__quick-item {
    min-height: 36px;
    padding: 0 var(--space-1);
    font-size: 10px;
  }

  .touch-shell__mini {
    height: 50px;
  }

  .touch-shell__mini-cover {
    width: 36px;
    height: 36px;
  }

  .touch-shell__mini-btn {
    width: 36px;
    height: 36px;
  }

  .touch-shell__nav {
    min-height: 52px;
  }

  .touch-shell__nav-item {
    min-height: 44px;
    font-size: 9px;
  }

  .touch-shell__nav-fab {
    width: 42px;
    height: 42px;
  }
}

/* ---- 车机形态（androidEnv 识别 UI_MODE_TYPE_CAR/DESK 后加类） ----
   行车视线与颠簸环境要求更大的目标与字号：热区整体上探到 52~72px，
   导航文字与迷你条同步放大；不影响手机 / 平板形态的任何取值。 */
.touch-shell--car .touch-shell__header {
  min-height: 68px;
}

.touch-shell--car .touch-shell__title {
  font-size: 22px;
}

.touch-shell--car .touch-shell__header-btn {
  width: 52px;
  height: 52px;
}

.touch-shell--car .touch-shell__quick-item {
  min-height: 52px;
  font-size: var(--font-size-sm);
}

.touch-shell--car .touch-shell__nav {
  min-height: 76px;
}

.touch-shell--car .touch-shell__nav-item {
  min-height: 68px;
  font-size: var(--font-size-sm);
}

.touch-shell--car .touch-shell__nav-fab {
  width: 62px;
  height: 62px;
}

.touch-shell--car .touch-shell__mini {
  height: 76px;
}

.touch-shell--car .touch-shell__mini-title {
  font-size: var(--font-size-base);
}

.touch-shell--car .touch-shell__mini-btn {
  width: 52px;
  height: 52px;
}

/* ---- 全屏覆盖层打开时遮挡底层内容 ----
   封面播放页 / 驾驶模式完全盖住视口后，被遮住的曲库列表、右侧栏、迷你条
   仍会随 250ms 进度事件重排重绘（paint 不做遮挡剔除）；弱 GPU 车机 WebView
   上这会持续占满渲染线程，表现为封面模式播放时界面严重卡顿、无法操作。
   visibility:hidden 跳过整棵子树的绘制，布局不变，关闭覆盖层即恢复。 */
.touch-shell--occluded .touch-shell__header,
.touch-shell--occluded .touch-shell__content,
.touch-shell--occluded .touch-shell__nav,
.touch-shell--occluded .touch-shell__side,
.touch-shell--occluded .touch-shell__panel {
  visibility: hidden;
}
</style>
