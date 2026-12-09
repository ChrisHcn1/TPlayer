<script setup lang="ts">
/**
 * 实验室·多主题新界面（Penpot）—— 桌面交互外壳
 *
 * 定位：与 App.vue 原 `.app-shell` 五区布局**并列的可选替代外壳**（架构地位同
 * touch/TouchShell.vue），不只是换配色，而是全新交互场景：
 *  - 左侧栏 240px：品牌区（TPlayer + accent 圆点）+ 5 个导航项；
 *  - 内容区：RouterView + KeepAlive 原样承载全部路由与视图，功能零删减；
 *    页面标题与搜索由全局 TitleBar / 各视图自身页头承担，外壳不再重复渲染页头；
 *  - 底部播放条 72px：圆形封面 + 曲名 / 徽标｜上一曲 / 播放暂停 / 下一曲 + 波形进度条｜
 *    歌词 / 队列 / 音量；
 *  - 队列浮层（右滑出 420px）与全屏歌词页（--z-modal 级）为全新交互场景。
 *
 * 根节点保留 `.app-shell` class：lab-backdrop.css 以全局选择器
 * `html[data-backdrop] .app-shell` 命中它，皮肤配色 / 壁纸实验功能不受影响。
 * Toast / Dialog / ContextMenu / CommandPalette 等全局浮层由 App.vue 在外壳之外
 * 统一渲染，本组件刻意不重复渲染。
 */
import { ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { usePlayerStore } from '../../stores/player'
import { useLayout } from '../../composables/useLayout'
import { resolveNavLabel } from '../../i18n/nav'
import { t } from '../../i18n'
import { PLATFORM_CAPS as caps } from '../../utils/platform'
import Icon from '../common/Icon.vue'
import TitleBar from '../layout/TitleBar.vue'
import ShellViewHost from '../layout/ShellViewHost.vue'
import AudioQualityBadge from '../common/AudioQualityBadge.vue'
import VolumeControl from '../player/VolumeControl.vue'
import PenpotWaveSeekBar from './PenpotWaveSeekBar.vue'
import PenpotQueuePanel from './PenpotQueuePanel.vue'
import PenpotLyricsView from './PenpotLyricsView.vue'
import { useNowPlaying } from './useNowPlaying'
import defaultCover from '../../assets/default-cover.svg'

/** 底纹层（皮肤配色实验）：由 App.vue 传入，保持与原外壳一致的表现 */
const props = withDefaults(defineProps<{ backdrop?: boolean }>(), { backdrop: false })

const route = useRoute()
const router = useRouter()
const playerStore = usePlayerStore()
const { closeNowPlaying } = useLayout()
const { snapshot, coverUrl, track, hasTrack, canControl, canSeek, isPlaying, isLoading, quality, qualityTitle, qualityLabel, inflightTransport } =
  useNowPlaying()

/* ---- 左侧栏导航（交付包画板：5 个一级入口） ---- */
interface PenpotNavItem {
  /** 路由路径（router.push 直达） */
  path: string
  /** i18n 键（nav.*，既有键集合） */
  labelKey: string
  /** 语义图标名（icons.ts 键集合内） */
  icon: string
  /** 激活判定：按路径前缀，详情页保持父项高亮 */
  match: (path: string) => boolean
}

const NAV_ITEMS: readonly PenpotNavItem[] = [
  { path: '/songs', labelKey: 'nav.songs', icon: 'music-note', match: (p) => p.startsWith('/songs') },
  { path: '/playlists', labelKey: 'nav.playlists', icon: 'list-music', match: (p) => p.startsWith('/playlists') },
  { path: '/search', labelKey: 'nav.search', icon: 'search', match: (p) => p.startsWith('/search') },
  { path: '/recent', labelKey: 'nav.recent', icon: 'clock', match: (p) => p.startsWith('/recent') },
  { path: '/settings', labelKey: 'nav.settings', icon: 'settings', match: (p) => p.startsWith('/settings') },
]

/** 根路径（重定向中转态）视为曲库首页激活 */
function isItemActive(item: PenpotNavItem): boolean {
  return route.path === '/' ? item.path === '/songs' : item.match(route.path)
}

/* ---- 播放条传输 ---- */
function onToggle(): void {
  if (!canControl.value) return
  void playerStore.toggle()
}

function onSeek(positionMs: number): void {
  void playerStore.seek(positionMs)
}

/* ---- 浮层：队列 / 全屏歌词（互斥，避免叠层吃点击） ---- */
const queueOpen = ref(false)
const lyricsOpen = ref(false)

function openQueue(): void {
  lyricsOpen.value = false
  closeNowPlaying()
  queueOpen.value = true
}

function openLyrics(): void {
  queueOpen.value = false
  closeNowPlaying()
  lyricsOpen.value = true
}
</script>
<template>
  <!--
    根节点保留 .app-shell：兼容 lab-backdrop.css 的全局选择器。
    双类选择器 .app-shell.penpot-shell 特异性更高，可稳定压过父级规则。
  -->
  <div class="app-shell penpot-shell" :class="{ 'penpot-shell--backdrop': props.backdrop }">
    <div v-if="props.backdrop" class="app-backdrop" aria-hidden="true" />

    <!-- 36px 标题行：复用全局 TitleBar（窗口控制 / 品牌 / 搜索入口等既有能力） -->
    <header class="penpot-shell__titlebar" :class="{ 'u-drag-region': caps.windowControls }">
      <TitleBar />
    </header>

    <!-- 左侧栏 240px：品牌区 + 导航 + 主题切换 -->
    <aside class="penpot-shell__sidebar">
      <div class="penpot-shell__brand">
        <span class="penpot-shell__brand-dot" aria-hidden="true"></span>
        <span class="penpot-shell__brand-name">TPlayer</span>
      </div>

      <nav class="penpot-shell__nav" :aria-label="t('sidebar.mainNav')">
        <button
          v-for="item in NAV_ITEMS"
          :key="item.path"
          type="button"
          class="penpot-shell__nav-item"
          :class="{ 'penpot-shell__nav-item--active': isItemActive(item) }"
          :aria-current="isItemActive(item) ? 'page' : undefined"
          @click="router.push(item.path)"
        >
          <Icon :name="item.icon" :size="18" />
          <span>{{ resolveNavLabel(item.labelKey) }}</span>
        </button>
      </nav>
    </aside>

    <!-- 内容区：全部原路由 / 视图原样复用（页面标题 / 搜索由 TitleBar 与视图页头承担） -->
    <main class="penpot-shell__main">
      <!--
        滚动容器自身不带 padding：与 App.vue 相同的原因——sticky 表头吸顶时
        停在容器 padding-top 之内会出现“悬浮缝隙”，内边距下移到 view-pad。
      -->
      <div class="penpot-shell__scroll u-scroll" data-scroll-root>
        <div class="penpot-shell__view-pad">
          <!-- 三个外壳共用的内容宿主：RouterView + 常驻 KeepAlive -->
          <ShellViewHost />
        </div>
      </div>
    </main>

    <!-- 底部播放条 72px -->
    <footer class="penpot-shell__player">
      <!-- 左：圆形封面 + 曲名 / 歌手 + 音质徽标 -->
      <div class="penpot-player__now">
        <div class="penpot-player__cover" aria-hidden="true">
          <img
            v-if="hasTrack"
            class="penpot-player__cover-img"
            :src="coverUrl ?? defaultCover"
            alt=""
            draggable="false"
          />
          <Icon v-else name="music-note" :size="20" />
        </div>
        <div class="penpot-player__text">
          <div v-if="track" class="penpot-player__title-row">
            <p class="penpot-player__title" :title="track.title">{{ track.title }}</p>
            <AudioQualityBadge
              v-if="quality"
              :level="quality"
              :label="qualityLabel"
              :title="qualityTitle"
              class="penpot-player__quality"
            />
          </div>
          <p v-else class="penpot-player__title penpot-player__title--idle">{{ t('player.idle') }}</p>
          <p v-if="track" class="penpot-player__artist">{{ track.artists.join(' / ') }}</p>
        </div>
      </div>

      <!-- 中：传输控制 + 波形进度条 -->
      <div class="penpot-player__center">
        <div class="penpot-player__transport">
          <button
            type="button"
            class="penpot-player__skip"
            :aria-label="t('common.previous')"
            :title="t('common.previous')"
            :disabled="!canControl || inflightTransport"
            @click="playerStore.previous()"
          >
            <Icon name="previous" :size="20" />
          </button>
          <button
            type="button"
            class="penpot-player__play"
            :aria-label="isPlaying ? t('common.pause') : t('common.play')"
            :disabled="(!canControl && !isLoading) || inflightTransport"
            @click="onToggle"
          >
            <Icon v-if="isLoading" name="loader" :size="22" spin />
            <Icon v-else :name="isPlaying ? 'pause' : 'play'" :size="22" />
          </button>
          <button
            type="button"
            class="penpot-player__skip"
            :aria-label="t('common.next')"
            :title="t('common.next')"
            :disabled="!canControl || inflightTransport"
            @click="playerStore.next()"
          >
            <Icon name="next" :size="20" />
          </button>
        </div>
        <PenpotWaveSeekBar
          class="penpot-player__wave"
          :track-id="snapshot.trackId"
          :position-ms="snapshot.positionMs"
          :duration-ms="snapshot.durationMs"
          :disabled="!canSeek"
          @seek="onSeek"
        />
      </div>

      <!-- 右：歌词 / 队列 / 音量 -->
      <div class="penpot-player__side">
        <button
          type="button"
          class="penpot-player__side-btn"
          :class="{ 'penpot-player__side-btn--active': lyricsOpen }"
          :aria-label="t('player.lyrics')"
          :title="t('player.lyrics')"
          @click="openLyrics()"
        >
          <Icon name="lyrics" :size="18" />
        </button>
        <button
          type="button"
          class="penpot-player__side-btn"
          :class="{ 'penpot-player__side-btn--active': queueOpen }"
          :aria-label="t('player.queuePanel')"
          :title="t('player.queuePanelHint')"
          @click="openQueue()"
        >
          <Icon name="queue" :size="18" />
        </button>
        <VolumeControl />
      </div>
    </footer>

    <!-- 播放队列浮层：右滑出 420px（scrim 点击关闭） -->
    <Transition name="penpot-slide">
      <PenpotQueuePanel v-if="queueOpen" @close="queueOpen = false" />
    </Transition>

    <!-- 全屏歌词页：--z-modal 级覆盖层 -->
    <Transition name="penpot-lyric">
      <PenpotLyricsView v-if="lyricsOpen" @close="lyricsOpen = false" />
    </Transition>
  </div>
</template>

<style scoped>
/* 双类选择器：特异性高于全局 .app-shell 基础规则，本外壳自带四行两列网格，
   与默认外壳五区网格 / 触屏外壳三段式布局互不干扰 */
.app-shell.penpot-shell {
  display: grid;
  grid-template-columns: var(--size-sidebar-w) minmax(0, 1fr);
  grid-template-rows: var(--size-titlebar-h) minmax(0, 1fr) var(--size-playerbar-h);
  grid-template-areas:
    'title title'
    'side main'
    'side player';
  height: 100%;
  min-height: 100vh;
  overflow: hidden;
  color: var(--color-text-primary);
  background-color: var(--color-bg-base);
}

/* 皮肤配色 / 壁纸实验开启时：外壳与各表层半透明，
   与 lab-backdrop.css 对原外壳的处理保持一致，避免底纹被实底盖住 */
.penpot-shell--backdrop.app-shell.penpot-shell {
  background-color: transparent;
}

.penpot-shell--backdrop .penpot-shell__titlebar,
.penpot-shell--backdrop .penpot-shell__sidebar,
.penpot-shell--backdrop .penpot-shell__main,
.penpot-shell--backdrop .penpot-shell__player {
  background-color: color-mix(in srgb, var(--color-bg-surface) 88%, transparent);
}

/* ---- 36px 标题行 ---- */
.penpot-shell__titlebar {
  grid-area: title;
  position: relative;
  z-index: var(--z-titlebar);
  background-color: var(--color-bg-sidebar);
}

/* ---- 左侧栏 240px ---- */
.penpot-shell__sidebar {
  grid-area: side;
  position: relative;
  z-index: var(--z-panel);
  display: flex;
  flex-direction: column;
  min-height: 0;
  background-color: var(--color-bg-sidebar);
  border-right: 1px solid var(--color-border-subtle);
}

.penpot-shell__brand {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex: 0 0 auto;
  padding: var(--space-4) var(--space-3);
}

/* accent 色圆点 logo */
.penpot-shell__brand-dot {
  width: 14px;
  height: 14px;
  flex: 0 0 auto;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
  box-shadow: 0 0 0 4px var(--color-brand-subtle);
}

.penpot-shell__brand-name {
  overflow: hidden;
  font-size: var(--font-size-md);
  font-weight: var(--font-weight-semibold);
  letter-spacing: var(--font-letter-spacing-tight);
  white-space: nowrap;
}

.penpot-shell__nav {
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  padding: var(--space-2);
  overflow-y: auto;
}

.penpot-shell__nav-item {
  position: relative;
  display: flex;
  align-items: center;
  gap: var(--space-3);
  flex: 0 0 auto;
  height: 40px;
  padding: 0 var(--space-3);
  font: inherit;
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  text-align: left;
  background: transparent;
  border: 0;
  border-radius: var(--radius-md);
  cursor: pointer;
  transition: var(--transition-colors);
}

.penpot-shell__nav-item:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

/* 激活项：左缘 3px accent 竖条 + accent 文字 + accentSoft 底 */
.penpot-shell__nav-item--active {
  color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.penpot-shell__nav-item--active::before {
  content: '';
  position: absolute;
  left: 0;
  top: 50%;
  width: 3px;
  height: 18px;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
  transform: translateY(-50%);
}

.penpot-shell__nav-item:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}

/* ---- 内容区 ---- */
.penpot-shell__main {
  grid-area: main;
  position: relative;
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  /* 内容区底色与外壳一致，视图卡片以外的剩余区域不再是一整块空白面板 */
  background-color: var(--color-bg-base);
}

.penpot-shell__scroll {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
}

.penpot-shell__view-pad {
  padding: var(--space-4) var(--space-5) var(--space-8);
  background-color: var(--color-bg-surface);
  border-radius: var(--radius-md);
  box-shadow: 0 2px 12px rgba(15, 17, 21, 0.08);
}

.penpot-shell__idle {
  min-height: 0;
}

/* ---- 底部播放条 72px ---- */
.penpot-shell__player {
  grid-area: player;
  position: relative;
  z-index: var(--z-playerbar);
  display: grid;
  grid-template-columns: minmax(180px, 1fr) minmax(240px, 2fr) minmax(180px, 1fr);
  align-items: center;
  gap: var(--space-4);
  height: var(--size-playerbar-h);
  padding: 0 var(--space-4);
  background-color: var(--color-bg-elevated);
  border-top: 1px solid var(--color-border-subtle);
}

/* 左：圆形封面 44px + 曲名 / 歌手 */
.penpot-player__now {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  min-width: 0;
}

.penpot-player__cover {
  display: flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 44px;
  height: 44px;
  overflow: hidden;
  color: var(--color-text-tertiary);
  background: var(--color-cover-placeholder);
  border-radius: var(--radius-full);
  box-shadow: 0 0 0 1px var(--color-border-subtle);
}

.penpot-player__cover-img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.penpot-player__text {
  flex: 1 1 auto;
  min-width: 0;
}

.penpot-player__title-row {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.penpot-player__title {
  margin: 0;
  min-width: 0;
  overflow: hidden;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.penpot-player__title--idle {
  color: var(--color-text-tertiary);
  font-weight: var(--font-weight-regular);
}

.penpot-player__quality {
  flex: 0 0 auto;
}

.penpot-player__artist {
  margin: 2px 0 0;
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 中：传输控制 + 波形进度条 */
.penpot-player__center {
  display: flex;
  align-items: center;
  gap: var(--space-4);
  min-width: 0;
}

.penpot-player__transport {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex: 0 0 auto;
}

.penpot-player__skip {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  color: var(--color-text-secondary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  transition: var(--transition-colors);
}

.penpot-player__skip:hover:not(:disabled) {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.penpot-player__skip:disabled {
  color: var(--color-text-disabled);
  cursor: default;
}

/* 56px 主色圆形播放 / 暂停键 */
.penpot-player__play {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 56px;
  height: 56px;
  color: var(--color-on-brand);
  background-color: var(--color-brand-solid);
  border: 0;
  border-radius: var(--radius-full);
  cursor: pointer;
  transition: var(--transition-colors);
}

.penpot-player__play:hover:not(:disabled) {
  background-color: var(--color-brand-hover);
}

.penpot-player__play:disabled {
  color: var(--color-text-disabled);
  background-color: var(--color-bg-hover);
  cursor: default;
}

.penpot-player__wave {
  flex: 1 1 auto;
  min-width: 120px;
}

/* 右：歌词 / 队列 / 音量 */
.penpot-player__side {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: var(--space-1);
  min-width: 0;
}

.penpot-player__side-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  color: var(--color-text-secondary);
  background: transparent;
  border: 0;
  border-radius: var(--radius-sm);
  cursor: pointer;
  transition: var(--transition-colors);
}

.penpot-player__side-btn:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.penpot-player__side-btn--active {
  color: var(--color-brand);
}

.penpot-player__side-btn:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}
</style>
