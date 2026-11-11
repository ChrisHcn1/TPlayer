<script setup lang="ts">
/**
 * 根组件（布局壳）
 *
 * 职责边界（相对旧版的关键改动）：
 *  - 旧版 App.vue 达 8985 行，塞入了导航、播放、在线、设置等全部逻辑；
 *  - v2 根组件只做四件事：主题初始化 —— 设置恢复 —— 五区网格 + 路由出口 —— 全局快捷键注册；
 *  - 业务状态一律下沉到 stores / services，本文件不出现任何业务字段。
 *
 * 布局状态（§2.3 / §5.10）：
 *  - 侧栏折叠、右面板开合与页签，全部来自 composables/useLayout.ts 的模块级单例，
 *    本文件只做"状态 → 网格列宽"的映射（§2.3 折叠三原则 1：状态由外壳统一持有）；
 *  - 状态记忆的读取 / 校验 / 回落默认值均在 useLayout 内完成，外壳不重复实现。
 *
 * 主题单一事实源：useTheme（持久化键 THEME_STORAGE_KEY）。
 * 本文件不读 settings store 的 theme（该字段已移除），避免双写双源。
 */
import { computed, defineComponent, onMounted, onUnmounted, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { RouterView, useRoute, type RouteMeta } from 'vue-router'

import { router } from './router'
import { useSettingsStore } from './stores/settings'
import { usePlayerStore } from './stores/player'
import { useLibraryStore } from './stores/library'
import { useLabStore } from './stores/lab'
import { useFloatingLyrics } from './lab/features/floating-lyrics'
import { useAndroidFloatingLyricsSync } from './lab/features/floatingLyricsNativeSync'
import { activateLabFeatures } from './lab/activate'
import { syncAndroidMedia, syncAndroidLyric, syncAndroidProgress } from './services/androidMedia'
import { useLyricsStore } from './stores/lyrics'
import { backdropMode } from './lab/features/theme-colors'
import { usePlaylistStore } from './stores/playlist'
import { useToastStore } from './stores/toast'
import { useStatsStore } from './stores/stats'
import { useConverterStore } from './stores/converter'
import { useUpdaterStore } from './stores/updater'
import { useDepsStore } from './stores/deps'
import { useTheme } from './composables/useTheme'
import { useLayout } from './composables/useLayout'
import { useCommandPalette } from './composables/useCommandPalette'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { listen } from '@tauri-apps/api/event'
import { subscribeWatcher } from './services/watcher'
import { syncLibraryTrees } from './services/androidLibrary'
import { applyWindowInsets } from './services/androidInsets'
import { useTrackCover } from './composables/useTrackCover'
import { useCoverTheme } from './composables/useCoverTheme'
import type { Track } from './types'
import { isTauriRuntime, normalizeError } from './services/ipc'
import { PLATFORM_CAPS, isAndroid } from './utils/platform'
import { HIDDEN_TOOLS_PATHS } from './utils/hiddenPages'
import {
  DEFAULT_SHORTCUTS,
  LAYOUT_SHORTCUTS,
  useKeyboardShortcuts,
  type ShortcutAction,
} from './composables/useKeyboardShortcuts'
import TitleBar from './components/layout/TitleBar.vue'
import SideBar from './components/layout/SideBar.vue'
import MobileNavTabs from './components/layout/MobileNavTabs.vue'
import TouchShell from './components/touch/TouchShell.vue'
import RightPanel from './components/layout/RightPanel.vue'
import PlayerBar from './components/player/PlayerBar.vue'
import DesktopLyricsBar from './components/player/DesktopLyricsBar.vue'
import NowPlayingOverlay from './components/player/NowPlayingOverlay.vue'
import FloatingLyricsOverlay from './components/player/FloatingLyricsOverlay.vue'
import ToastContainer from './components/common/ToastContainer.vue'
import DialogHost from './components/common/DialogHost.vue'
import UpdateDialog from './components/common/UpdateDialog.vue'
import DepsSetupDialog from './components/common/DepsSetupDialog.vue'
import ContextMenuHost from './components/common/ContextMenuHost.vue'
import CommandPalette from './components/common/CommandPalette.vue'
import Icon from './components/common/Icon.vue'
import { initI18n, t } from './i18n'

const isTauri = isTauriRuntime()
/** 平台能力表：Android 上跳过桌面专有的初始化、浮层与全局快捷键 */
const caps = PLATFORM_CAPS

/** 应用内浮层（浏览器预览 / 非 Android）显隐条件；Android 用原生悬浮窗，桌面用独立窗口 */
const showWebOverlay = computed(() => !isAndroid() && (!isTauri || !caps.floatingLyricsWindow))
/** 启动 Android 原生悬浮歌词的数据同步（其余平台为 no-op） */
useAndroidFloatingLyricsSync()

const settingsStore = useSettingsStore()
const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const playlistStore = usePlaylistStore()
const toastStore = useToastStore()
const converterStore = useConverterStore()
const updaterStore = useUpdaterStore()
const depsStore = useDepsStore()
// applyTheme 为幂等操作：index.html 首屏脚本已按同一键写入 data-theme，
// 这里再执行一次是为了把运行时响应式状态与 DOM 对齐。
const { theme, applyTheme } = useTheme()
const {
  isSidebarCollapsed,
  isPanelOpen,
  isDesktopLyricsVisible,
  isNowPlayingOpen,
  toggleSidebar,
  togglePanelTab,
  toggleNowPlaying,
  closePanel,
} = useLayout()
const commandPalette = useCommandPalette()
const route = useRoute()
const contentRef = ref<HTMLElement | null>(null)

/** 当前是否处于「音频转换」页（独立路由 /converter 或设置-工具页签内嵌） */
const isConverterPage = computed(
  () =>
    caps.audioConverter &&
    (route.path === '/converter' ||
      (route.path.startsWith('/settings') && route.params.tab === 'tools')),
)

/**
 * Android 顶部主导航页签是否显示：
 * 桌面侧栏被隐藏后，曲库分类（歌曲 / 艺术家 / 专辑 / 歌单…）需要一个新的常驻入口。
 * 仅在曲库组路由显示——设置页有自己的二级页签，避免出现两层横向页签。
 */
const showMobileNav = computed(
  () => !caps.desktopLayout && String(route.meta.nav ?? '') === 'library',
)

/** 拖拽导入遮罩是否可见（仅 Tauri 环境注册拖放监听） */
const isDragging = ref(false)
/** 卸载时注销拖放监听 */
let unlistenDrag: (() => void) | undefined
/** 卸载时注销懒加载解析完成事件监听 */
let unlistenResolved: (() => void) | undefined

/**
 * 注册 Tauri 拖放事件：文件/目录拖入窗口时显示遮罩，松手后将真实路径交给曲库入库。
 * 浏览器预览无 Tauri 运行时，不注册（HTML5 drop 拿不到真实路径）。
 */
function setupDragImport(): void {
  if (!isTauriRuntime() || !caps.dragDrop) return
  void getCurrentWebview()
    .onDragDropEvent((event) => {
      const payload = event.payload
      switch (payload.type) {
        case 'enter':
        case 'over':
          isDragging.value = true
          break
        case 'drop':
          isDragging.value = false
          if (payload.paths.length > 0) {
            // 转换页：拖入即加入待转文件；其余页面：拖入即建播放列表并播放
            if (isConverterPage.value) {
              void converterStore.addPaths(payload.paths)
            } else {
              void loadDroppedAsPlaylist(payload.paths)
            }
          }
          break
        default:
          // leave / exit
          isDragging.value = false
      }
    })
    .then((unlisten) => {
      unlistenDrag = unlisten
    })
}

/**
 * 拖入文件/目录：解析入库后自动建成「拖放列表」歌单并立即播放，
 * 满足"拖入即加载播放列表"的便捷操作；NAS / 网盘路径同样适用
 * （入库即被 compat 的 has_file_path 放行，无需白名单目录）。
 */
async function loadDroppedAsPlaylist(paths: string[]): Promise<void> {
  const ids = await libraryStore.importDropped(paths)
  if (ids.length === 0) {
    toastStore.info(t('app.dropNoAudio'))
    return
  }
  try {
    await playlistStore.refresh()
    let playlist = playlistStore.playlists.find((p) => p.name === '拖放列表')
    if (!playlist) {
      await playlistStore.create('拖放列表')
      playlist = playlistStore.playlists.find((p) => p.name === '拖放列表')
    }
    if (!playlist) {
      toastStore.warning(t('app.createPlaylistFailed'))
      return
    }
    // 追加模式 + 全量去重：trackId 由后端按文件绝对路径哈希生成（唯一标识），
    // 已存在于播放列表中的重复文件自动过滤，列表既有内容不被清空重加
    const existing = new Set(playlist.trackIds)
    const newIds = ids.filter((id) => !existing.has(id))
    await playlistStore.addTracks(playlist.id, ids)
    if (newIds.length === 0) {
      toastStore.info(
        t('app.allDuplicates', { count: ids.length, name: '拖放列表' }),
      )
      return
    }
    // 从首个新增曲目开始播放；队列上下文为去重合并后的完整列表
    const merged = playlistStore.byId(playlist.id)?.trackIds ?? [...playlist.trackIds, ...newIds]
    await playerStore.playFromContext(newIds[0], {
      source: 'playlist',
      sourceId: playlist.id,
      trackIds: merged,
    })
    toastStore.success(
      t('app.appendedToDropList', { count: newIds.length, name: '拖放列表' }),
    )
  } catch (cause) {
    toastStore.warning(normalizeError(cause).message)
  }
}

/** 曲库 / 播放引擎初始化完成标志，避免自动起播早于引擎就绪 */
const appReady = ref(false)
/** Android 自动起播只触发一次；之后完全由用户通过播放 / 暂停按钮控制 */
let autoPlayDone = false

/**
 * 曲目加载完成后自动开始播放。
 * 触发条件：Android + 引擎与曲库均已就绪 + 曲库非空 + 当前处于 idle/stopped。
 * 用户手动暂停、切歌、播放中都不会再次接管；失败时允许曲库后续刷新重试。
 */
function maybeAutoPlay(): void {
  if (caps.desktopLayout || autoPlayDone || !appReady.value) return
  if (libraryStore.loading || libraryStore.isScanning) return
  const tracks = libraryStore.tracks
  const status = playerStore.snapshot.status
  if (tracks.length === 0 || (status !== 'idle' && status !== 'stopped')) return
  autoPlayDone = true
  void playerStore
    .playFromContext(tracks[0].id, {
      source: 'library',
      sourceId: null,
      trackIds: tracks.map((item) => item.id),
    })
    .catch(() => {
      autoPlayDone = false
    })
}

watch(
  () =>
    [
      appReady.value,
      libraryStore.loading,
      libraryStore.isScanning,
      libraryStore.tracks.length,
      playerStore.snapshot.status,
    ] as const,
  maybeAutoPlay,
  { immediate: true },
)

/** 旋转 / 分屏 / 系统栏形态变化后重新读取 insets（节流，避免连续 resize 抖动） */
let insetsTimer: ReturnType<typeof setTimeout> | null = null
function onViewportResize(): void {
  if (caps.desktopLayout) return
  if (insetsTimer !== null) clearTimeout(insetsTimer)
  insetsTimer = setTimeout(() => {
    insetsTimer = null
    void applyWindowInsets()
  }, 150)
}

onUnmounted(() => {
  unlistenDrag?.()
  unlistenResolved?.()
  window.removeEventListener('resize', onViewportResize)
  if (insetsTimer !== null) clearTimeout(insetsTimer)
})

// 封面取色：跟随当前曲目封面维护全局强调色变量（播放条氛围光 / 放大层）
const { coverUrl: currentCoverUrl } = useTrackCover(() => playerStore.snapshot.trackId)
useCoverTheme(() => currentCoverUrl.value)

/**
 * 非缓存路由期间 KeepAlive 内部的占位组件。
 *
 * 为什么必须存在：KeepAlive 一旦被条件分支卸载，其缓存会一并销毁——
 * 若用 v-if 把 KeepAlive 与"非缓存路由"分支并列，进入详情页（meta.keepAlive=false）时
 * 列表页的缓存即告失效，返回后需要重建（§2.1 硬性规则 3、§2.7 滚动位置保持）。
 * 因此让 KeepAlive 常驻，非缓存路由期间只把它的子节点替换为空占位。
 */
const IdlePlaceholder = defineComponent({
  name: 'IdlePlaceholder',
  render: () => null,
})

/** meta 为弱类型（RouteMeta 索引签名），显式布尔守卫，避免脏 meta 直接参与分支 */
function isCacheable(meta: RouteMeta): boolean {
  return meta.keepAlive === true
}

/**
 * 五区网格列宽只在本文件映射，且取值一律是 theme.css 的 CSS 变量本身
 * （像素值只存在于 theme.css，遵守 §3 token 单一事实源）：
 *  - 侧栏列：--size-sidebar-w ↔ --size-sidebar-collapsed（折叠）；
 *  - 右面板列：--size-panel-w ↔ 0（关闭时为 0 而非 display:none，§2.1 硬性规则 3）。
 * 说明：紧凑/窄档（data-layout）下 theme.css 已将 --size-sidebar-w 覆写为折叠宽度，
 * 因此窄档下"展开"同样呈现 64px，无需在外壳重复判断断点。
 */
const shellColumns = computed(() => ({
  '--app-shell-sidebar-col': isSidebarCollapsed.value
    ? 'var(--size-sidebar-collapsed)'
    : 'var(--size-sidebar-w)',
  '--app-shell-panel-col': isPanelOpen.value ? 'var(--size-panel-w)' : '0px',
}))

/** 快退/快进步长（毫秒） */
const SEEK_STEP_MS = 5_000
/** 音量单步 */
const VOLUME_STEP = 0.1

/**
 * 实验室·窗口底纹层是否渲染：功能开启 **且** 模式非 off。
 * 关闭时完全不渲染该层，窗口外观与现状（不透明）完全一致。
 */
const labStoreForBackdrop = useLabStore()
const labBackdropOn = computed(
  () => labStoreForBackdrop.isEnabled('theme-colors') && backdropMode.value !== 'off',
)

/**
 * 实验室·触屏交互外壳（'touch-ui'）：移动端默认启用，桌面端不展示。
 *
 * - Android 上启动时打开开关（持久化到 lab store）：满足「触屏界面为 Android
 *   移动端默认界面」的要求；用户仍可在「更多」里退回经典界面（lab.setEnabled(false)）。
 * - 桌面端因 !caps.desktopLayout 恒为 false，触屏外壳永不展示，与「不应在桌面端展示」一致。
 */
if (isAndroid()) {
  useLabStore().setEnabled('touch-ui', true)
}

const touchUiOn = computed(
  () => !caps.desktopLayout && labStoreForBackdrop.isEnabled('touch-ui'),
)

/**
 * 全局快捷键（§6.1）：布局键 + 默认播放键全量注册。
 * 播放类动作经 player store；F（收藏）作用于当前曲目；Ctrl+K / / 唤起命令浮层。
 */
useKeyboardShortcuts({
  shortcuts: { ...DEFAULT_SHORTCUTS, ...LAYOUT_SHORTCUTS },
  handler: (action: ShortcutAction) => {
    const snapshot = playerStore.snapshot
    switch (action) {
      case 'toggle-sidebar':
        toggleSidebar()
        return
      case 'toggle-lyrics-panel':
        togglePanelTab('lyrics')
        return
      case 'toggle-queue-panel':
        togglePanelTab('queue')
        return
      case 'toggle-fullscreen-lyrics':
        // 封面放大层（大封面 + 叠加歌词）；无曲目时退化为打开歌词面板
        if (snapshot.trackId) toggleNowPlaying()
        else togglePanelTab('lyrics')
        return
      case 'focus-search':
        commandPalette.toggle()
        return
      case 'toggle-play':
        void playerStore.toggle()
        return
      case 'previous-track':
        void playerStore.previous()
        return
      case 'next-track':
        void playerStore.next()
        return
      case 'seek-backward':
        void playerStore.seek(snapshot.positionMs - SEEK_STEP_MS)
        return
      case 'seek-forward':
        void playerStore.seek(snapshot.positionMs + SEEK_STEP_MS)
        return
      case 'volume-up':
        void playerStore.setVolume(snapshot.volume + VOLUME_STEP)
        return
      case 'volume-down':
        void playerStore.setVolume(snapshot.volume - VOLUME_STEP)
        return
      case 'toggle-mute':
        void playerStore.setMuted(!snapshot.muted)
        return
      case 'cycle-play-mode':
        void playerStore.cycleMode()
        return
      case 'toggle-favorite':
        if (snapshot.trackId) void libraryStore.toggleFavorite(snapshot.trackId)
        return
      default:
        return
    }
  },
})

/**
 * 路由切换后内容区回到顶部。
 * M0 说明：滚动容器是外壳的 <main>（各视图自身不带滚动），若不重置，
 * 从长列表的深滚位置切到另一个视图会"以已滚到底部的位置"出现；
 * §2.7 的"按视图保存 / 恢复滚动位置"需要把滚动容器下移到各视图内部，属 M1，
 * 届时本处改为接入滚动记忆机制。
 */
watch(
  () => route.fullPath,
  () => {
    if (contentRef.value !== null) contentRef.value.scrollTop = 0
  },
)

/**
 * 切歌联动：
 *  - 记录"最近播放"（由 library store 落到本地状态并持久化）；
 *  - 歌词的加载由常驻的 DesktopLyricsBar watch trackId 触发，
 *    LyricsPanel 的同名 watch 经 lyrics store 的同曲目去重不会双取。
 */
watch(
  () => playerStore.snapshot.trackId,
  (trackId, previousId) => {
    if (trackId && trackId !== previousId) {
      void libraryStore.recordPlayed(trackId)
    }
    syncAndroidMedia()
  },
)

// Android：曲目 / 播放状态变化同步到原生 MediaSession（蓝牙 / 锁屏 / 通知显示）；
// 切歌时强制刷新进度基准，避免系统外推位置沿用上一首。
watch(
  () => [playerStore.snapshot.trackId, playerStore.snapshot.status] as const,
  () => {
    syncAndroidMedia()
    syncAndroidProgress(true)
  },
)

// Android：播放进度低频同步（函数内部 1s 节流，锁屏进度条由系统自行外推）
watch(
  () => playerStore.snapshot.positionMs,
  () => syncAndroidProgress(),
)

/**
 * 应用退到后台 / 息屏时挂起后端频谱分析（43Hz FFT + 跨语言事件洪泛），
 * 回到前台立即恢复。只翻转 Rust 原子，不改实验室开关配置，也不写配置盘。
 */
function syncVisualizerSuspended(): void {
  void invoke('lab_set_visualizer_suspended', {
    suspended: document.visibilityState === 'hidden',
  }).catch(() => { /* Web 预览等非 Tauri 环境静默忽略 */ })
}
onMounted(() => {
  document.addEventListener('visibilitychange', syncVisualizerSuspended)
  syncVisualizerSuspended()
})
onUnmounted(() => document.removeEventListener('visibilitychange', syncVisualizerSuspended))

// Android：当前歌词行实时同步到原生 MediaSession（锁屏 / 通知显示）
const androidLyricsStore = useLyricsStore()
watch(
  () => {
    const l = androidLyricsStore.lyrics
    if (!l) return ''
    if (!l.synced) return l.lines[0]?.text ?? ''
    const idx = androidLyricsStore.activeLineIndexAt(playerStore.snapshot.positionMs)
    return idx >= 0 ? l.lines[idx]?.text ?? '' : ''
  },
  (line) => syncAndroidLyric(line),
  { immediate: true },
)

/**
 * SACD ISO 分轨按失败阶段返回稳定错误码，逐条映射到 i18n。
 * 过去所有阶段都收敛成「内置解码问题」，用户与开发者都无法定位是 ISO 读不到、
 * 缓存写不了、分轨导不出，还是导出后的 DSF/DFF 缺少解码器。
 */
const SACD_ERROR_KEYS: Record<string, string> = {
  SACD_ISO_UNREADABLE: 'android.decode.sacdIsoUnreadable',
  SACD_CACHE_WRITE_FAILED: 'android.decode.sacdCacheWriteFailed',
  SACD_TRACK_EXPORT_FAILED: 'android.decode.sacdTrackExportFailed',
  SACD_STREAM_OPEN_FAILED: 'android.decode.sacdStreamOpenFailed',
  SACD_DECODER_UNAVAILABLE: 'android.decode.sacdDecoderUnavailable',
  SACD_DST_UNSUPPORTED: 'android.decode.sacdDstUnsupported',
}

/**
 * 播放错误 → toast（store 已把异常收敛进 snapshot.error，不在此弹窗打断）
 *
 * 例外：缺解码组件（DEPENDENCY_MISSING）时，除提示外还弹出「安装解码组件」
 * 引导——这类错误可由用户一键解决，只给一条 toast 会被当成普通失败而错过。
 */
watch(
  () => [playerStore.snapshot.status, playerStore.snapshot.error] as const,
  ([status, error]) => {
    if (status !== 'error' || !error) return
    // 后端内置解码器只回稳定错误码，用户可见文案统一走 i18n。
    const raw = String(error)
    const sacdKey = Object.entries(SACD_ERROR_KEYS).find(([code]) => raw.includes(code))?.[1]
    const localized = sacdKey
      ? t(sacdKey)
      : raw.includes('BUILTIN_DECODE_FAILED')
        ? t('android.decode.failed')
        : raw.includes('BUILTIN_DECODE_UNSUPPORTED')
          ? t('android.decode.unsupported')
          : raw
    toastStore.error(t('app.playbackFailed', { error: localized }))
    // Android 已内置无损解码、无第三方解码包体系，不弹安装引导
    if (caps.nativeDeps && playerStore.snapshot.errorCode === 'DEPENDENCY_MISSING') {
      depsStore.openGuide()
    }
  },
)

/**
 * CarLife / 车机媒体浏览：点选「全部歌曲 / 最近播放 / 收藏」或语音搜索后，
 * 切到对应页面并从首曲开始播放；曲库数据仍以 library store 为唯一来源。
 */
function onAndroidCollection(ev: Event): void {
  const collection = (ev as CustomEvent<{ collection?: string }>).detail?.collection
  if (!collection) return
  if (collection === 'search') {
    void router.push('/search')
    return
  }
  let path = '/songs'
  let tracks: Track[] = libraryStore.tracks
  if (collection === 'recent') {
    path = '/recent'
    tracks = libraryStore.recentTracks
  } else if (collection === 'favorites') {
    path = '/favorites'
    tracks = libraryStore.favoriteTracks
  } else if (collection !== 'all') {
    return
  }
  void router.push(path)
  const first = tracks[0]
  if (!first) return
  void playerStore.play(first.id, {
    source: 'library',
    sourceId: null,
    trackIds: tracks.map((track) => track.id),
  })
}

onMounted(() => {
  if (!isAndroid()) return
  window.addEventListener('android-media-collection', onAndroidCollection)
})
onUnmounted(() => window.removeEventListener('android-media-collection', onAndroidCollection))

onMounted(async () => {
  // 0) 收听统计：实例化即启动对播放快照的自动跟踪（次数 / 时长 / 最后播放 / 时段分布）
  useStatsStore()
  // 0.5) 拖拽导入：注册 Tauri 拖放事件（浏览器预览环境自动跳过）
  setupDragImport()
  // 1) 主题：与 index.html 首屏脚本同键同步，无闪烁
  applyTheme(theme.value)
  // 2) 设置：恢复非主题类偏好（语言、曲库目录、在线开关等）
  //    布局状态（§5.10）在 useLayout 模块首次加载时已读取并校验，此处不重复恢复
  await settingsStore.restore()
  // 2.1) 国际化：应用用户在设置中实际选择的语言（main.ts 已预载默认语言兜底）
  await initI18n()
  // 2.5) 实验室：加载实验功能开关，并激活「生效中」的功能（默认全关，零影响现有功能）
  await useLabStore().init()
  activateLabFeatures()
  // 3) 数据初始化：曲库 / 歌单 / 播放引擎（web 预览走 services/web 本地实现）
  await Promise.all([libraryStore.refresh(), playlistStore.refresh(), playerStore.init()])
  appReady.value = true
  // Android：注入真实系统栏占位并监听尺寸变化；桌面端完全不涉及
  if (!caps.desktopLayout) {
    // 桌面端记忆的「右面板展开」在 Android 会变成全屏覆盖层，冷启动一律从主页开始
    closePanel()
    void applyWindowInsets()
    window.addEventListener('resize', onViewportResize)
  }

  // 3.1) 悬浮歌词：若实验室已启用，待数据/播放初始化完成后再显示。
  //      桌面创建独立窗口，Android 与浏览器预览显示应用内浮层（由模块按能力分流）。
  //      此刻曲库/歌单/引擎均已就绪，避免启动阶段抢占导致 IPC 超时或界面卡顿。
  if (useLabStore().isEnabled('floating-lyrics')) {
    void useFloatingLyrics().open()
  }

  // 3.4) 启动自动扫描（若用户开启「启动时自动扫描曲库」）：走「未变更则跳过」
  //      智能扫描——曲目无变化时瞬时复用曲库 DB（已含完整解析/解码信息），
  //      有变化时增量刷新，避免每次打开都重新遍历目录树与重新解析解码。
  //      Android 先重新同步已选目录的真实路径清单；未选择过任何目录时静默跳过。
  if (settingsStore.scanOnStartup) {
    if (caps.safLibrary) {
      void syncLibraryTrees()
        .then((synced) => {
          if (synced.roots.length === 0) return
          return Promise.all(
            synced.roots
              .filter((root) => !settingsStore.libraryDirs.includes(root.rootPath))
              .map((root) => settingsStore.addLibraryDir(root.rootPath)),
          ).then(() => libraryStore.scan())
        })
        .catch(() => {
          // 尚未授权任何目录或系统选择器不可用：本次启动不扫描
        })
    } else {
      void libraryStore.scan()
    }
  }

  // 3.5) 目录自动监控：Android 无 notify 监听，跳过事件订阅
  if (caps.directoryWatcher) {
    subscribeWatcher(() => {
      void libraryStore.refresh()
    })
  }

  // 3.6) 两阶段懒加载：订阅后台补解析 / 播放时按需解析完成事件，
  //      增量合并曲目元数据（不触发全量刷新，网络大目录 UI 即时响应）。
  //      removedIds：整碟镜像被 CUE / SACD 分轨取代时，后端会移除占位条目，
  //      前端需同步移除，避免列表里残留「未知专辑」的幽灵条目。
  //      重映射：占位被分轨取代后 id 变了，若当前曲目 / 队列正指向旧占位，
  //      需平滑迁移到新分轨——否则后台解析会让「正在播放」悬空、队列出现失效条目。
  //
  //      缓冲合帧：后台补解析事件很密集（大曲库下每 32 条一批）。逐条
  //      applyResolvedTracks 会反复整表去重 + 触发重渲染，把主线程拖垮。
  //      这里累积到下一次合帧（约 300ms）再统一应用，把 N 次塌缩成少数几次。
  let resolvedBufTracks: Track[] = []
  let resolvedBufRemoved: string[] = []
  let resolvedFlushTimer: ReturnType<typeof setTimeout> | null = null

  function flushResolvedBuffer() {
    resolvedFlushTimer = null
    const tracks = resolvedBufTracks
    const removed = resolvedBufRemoved
    resolvedBufTracks = []
    resolvedBufRemoved = []
    if (tracks.length === 0 && removed.length === 0) return
    const remap = libraryStore.applyResolvedTracks(tracks, removed)
    if (remap && Object.keys(remap).length > 0) {
      playerStore.remapTrackIds(remap)
    }
  }

  listen<{ tracks: Track[]; removedIds?: string[] }>('library://tracks-resolved', (e) => {
    const tracks = Array.isArray(e.payload?.tracks) ? e.payload.tracks : []
    const removedIds = Array.isArray(e.payload?.removedIds) ? e.payload.removedIds : []
    if (tracks.length === 0 && removedIds.length === 0) return
    resolvedBufTracks.push(...tracks)
    resolvedBufRemoved.push(...removedIds)
    if (resolvedFlushTimer == null) {
      resolvedFlushTimer = setTimeout(flushResolvedBuffer, 300)
    }
  })
    .then((unsub) => {
      unlistenResolved = unsub
    })
    .catch(() => {
      unlistenResolved = undefined
    })

  // 4) 应用内更新：Android 从未注册 updater 插件，跳过全部初始化与每日检查
  if (caps.updater) {
    await updaterStore.init()
    // 4.1) 安装完成后首启：一次性提示「已是最新版本」，随后清除标记
    if (settingsStore.lastInstalledVersion) {
      toastStore.success(
        t('app.upToDateVersion', { version: settingsStore.lastInstalledVersion }),
      )
      void settingsStore.setLastInstalledVersion(null)
    }
    // 4.2) 每日首次后台静默检查：延迟 8s 不拖慢启动；仅发现新版本才弹确认框；
    //      离线 / MSIX(Store) 版 / 浏览器预览一律静默忽略，绝不影响正常使用
    window.setTimeout(() => {
      void updaterStore.runDailyCheck()
    }, 8000)
  }

  // 4.3) 解码组件：启动只做静默检测（供设置页展示状态），绝不主动弹安装引导。
  //      Android 无可执行依赖包体系，整段跳过。
  if (caps.nativeDeps) {
    window.setTimeout(() => {
      void depsStore.init()
    }, 1500)
  }
})

/**
 * 用户主动打开隐藏的「工具」页（/converter、/settings/tools）时才检测补丁：
 * 缺失则弹安装引导，已装好则完全静默。工具页默认隐藏，安装后首启不再提示
 * 「安装第三方解码组件」——只有真正用到工具、发现没补丁才提示。
 * 会话内只触发一次，避免反复切页重复打扰；「不再提示」由 deps store 持久化。
 */
let depsToolsPrompted = false
watch(
  () => route.path,
  (path) => {
    if (!caps.nativeDeps || depsToolsPrompted) return
    if (!HIDDEN_TOOLS_PATHS.includes(path)) return
    depsToolsPrompted = true
    void depsStore.promptIfMissing()
  },
  { immediate: true },
)

void router
</script>

<template>
  <!--
    五区布局壳（DESIGN §2.1）：
      TitleBar（跨全宽）/ SideBar / Content / RightPanel / PlayerBar（跨全宽）
    右面板关闭时其列宽为 0（而非 display:none），面板实例始终保留，开合不重建、不丢内部状态。
  -->
  <div v-if="!touchUiOn" class="app-shell" :class="{ 'app-shell--mobile': !caps.desktopLayout }" :style="shellColumns">
    <!--
      实验室·窗口底纹层（theme-colors 实验功能）：铺满全窗、置于内容之下。
      仅在功能开启且模式非 off 时渲染；关闭时完全不渲染，观感与现状一致。
      样式见 assets/styles/lab-backdrop.css。
    -->
    <div v-if="labBackdropOn" class="app-backdrop" aria-hidden="true" />

    <header class="app-shell__titlebar" :class="{ 'u-drag-region': caps.windowControls }">
      <TitleBar />
    </header>

    <aside class="app-shell__sidebar">
      <SideBar />
    </aside>

    <main class="app-shell__content">
      <!-- Android 顶部主导航：替代被隐藏的桌面侧栏，提供曲库分类入口 -->
      <MobileNavTabs v-if="showMobileNav" />
      <!-- 播放列表上方的实时歌词条（可开合，与右面板歌词页签独立）；常驻保证切歌时歌词持续加载 -->
      <DesktopLyricsBar v-show="isDesktopLyricsVisible" />
      <!--
        滚动容器自身不带 padding：否则 sticky 表头在 Chromium/WebView2 中吸顶时
        停在容器 padding-top 之内，滚动中曲目行会从表头上方的带状区露出（“悬浮缝隙”）。
        内边距下移到 view-pad（普通流内容），表头 top:0 即可真正贴住滚动区顶边。
      -->
      <div ref="contentRef" class="app-shell__content-scroll u-scroll">
        <div class="app-shell__view-pad">
          <RouterView v-slot="{ Component, route: currentRoute }">
            <!-- 常驻 KeepAlive：缓存开关由路由 meta.keepAlive 决定（§1.4 / §2.7） -->
            <KeepAlive :max="12">
              <component
                :is="isCacheable(currentRoute.meta) ? Component : IdlePlaceholder"
                :key="isCacheable(currentRoute.meta) ? `view:${String(currentRoute.name)}` : 'idle'"
              />
            </KeepAlive>
            <!-- 非缓存路由（详情页等）：每次进入重新创建，配合上面 KeepAlive 保住列表页缓存 -->
            <component
              v-if="!isCacheable(currentRoute.meta)"
              :is="Component"
              :key="currentRoute.fullPath"
            />
          </RouterView>
        </div>
      </div>
    </main>

    <!-- Android 没有右侧列：歌词 / 队列改以全屏覆盖层呈现，由播放条的辅助功能入口打开 -->
    <aside
      class="app-shell__panel"
      :class="{ 'app-shell__panel--mobile': !caps.desktopLayout }"
      v-show="caps.desktopLayout || isPanelOpen"
    >
      <RightPanel />
    </aside>

    <footer class="app-shell__player">
      <PlayerBar />
    </footer>
  </div>

  <!--
    实验室·触屏交互外壳：仅移动端、仅开关开启时生效；默认关闭，
    因此 v-if 分支渲染的 DOM / class / 样式与改动前逐字一致。
  -->
  <TouchShell v-else :backdrop="labBackdropOn" />

  <!--
    全局浮层置于两个外壳之外：Toast / Dialog / 右键菜单 / 命令面板 / 封面放大层 /
    悬浮歌词 / 更新与依赖弹窗都是 Teleport 或 fixed，切换外壳不会丢失任何能力，
    z 序仍由 theme.css 统一管理（toast > modal > dropdown）。
  -->
  <ToastContainer />
  <DialogHost />
  <UpdateDialog v-if="caps.updater" />
  <DepsSetupDialog v-if="caps.nativeDeps" />
  <ContextMenuHost />
  <CommandPalette v-if="caps.globalShortcuts" />
  <NowPlayingOverlay v-if="isNowPlayingOpen" />
  <!-- 悬浮歌词：桌面 Tauri 用独立窗口；Android 用原生系统级悬浮窗；浏览器预览用应用内浮层 -->
  <FloatingLyricsOverlay v-if="showWebOverlay" />

  <!-- 拖拽导入遮罩：文件/目录拖入窗口时覆盖全窗，松手即入库 -->
  <transition name="drag-overlay">
    <div v-if="isDragging && caps.dragDrop" class="drag-overlay">
      <div class="drag-overlay__card">
        <Icon name="file-audio" :size="40" />
        <p class="drag-overlay__title">
          {{ isConverterPage ? t('app.dropAddToConverter') : t('app.dropLoadPlaylist') }}
        </p>
        <p class="drag-overlay__hint">
          {{ isConverterPage ? t('app.dropConverterHint') : t('app.dropPlaylistHint') }}
        </p>
      </div>
    </div>
  </transition>
</template>

<style scoped>
.app-shell {
  display: grid;
  /* 列宽取值一律是 theme.css 的区域级尺寸 token，禁止在此写死像素值 */
  grid-template-columns:
    var(--app-shell-sidebar-col, var(--size-sidebar-w))
    minmax(0, 1fr)
    var(--app-shell-panel-col, 0px);
  grid-template-rows:
    var(--size-titlebar-h)
    minmax(0, 1fr)
    var(--size-playerbar-h);
  grid-template-areas:
    'titlebar titlebar titlebar'
    'sidebar content panel'
    'player player player';
  height: 100vh;
  /* 整窗不滚动，滚动只发生在内容区与面板内部（DESIGN §2.1 硬性规则 1） */
  overflow: hidden;
  color: var(--color-text-primary);
  background-color: var(--color-bg-base);
}

.app-shell__titlebar {
  grid-area: titlebar;
  min-width: 0;
}

.app-shell__sidebar {
  grid-area: sidebar;
  min-width: 0;
  /* 边框分区，不用阴影（DESIGN §2.1 硬性规则 2） */
  border-right: 1px solid var(--color-border-subtle);
}

.app-shell__content {
  grid-area: content;
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  background-color: var(--color-bg-surface);
}

/* 滚动容器：自身不带 padding（见模板注释，sticky 表头才能真正贴顶） */
.app-shell__content-scroll {
  flex: 1 1 auto;
  min-height: 0;
}

/* 视图统一内边距：普通流内容，sticky 表头可越过它贴住滚动区顶边 */
.app-shell__view-pad {
  min-height: 100%;
  padding: var(--space-5) var(--space-6);
}

/* 右面板：列宽为 0 时内容必须被裁剪（面板自身已 overflow: hidden，此处兜底） */
.app-shell__panel {
  grid-area: panel;
  min-width: 0;
  overflow: hidden;
}

.app-shell__player {
  grid-area: player;
  min-width: 0;
  /* 抬升区：阴影 + 顶部 1px 边框，保证与内容区层级稳定 */
  box-shadow: var(--shadow-elevation-2);
}

/* ---- 拖拽导入遮罩（覆盖全窗，置于内容之上、浮层之下） ---- */
.drag-overlay {
  position: fixed;
  inset: 0;
  z-index: 50;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: var(--space-6);
  color: var(--color-text-primary);
  background-color: color-mix(in srgb, var(--color-bg-base) 78%, transparent);
  backdrop-filter: blur(2px);
}

.drag-overlay__card {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-3);
  padding: var(--space-10) var(--space-12);
  text-align: center;
  color: var(--color-brand);
  background-color: var(--color-bg-elevated);
  border: 2px dashed var(--color-brand);
  border-radius: var(--radius-xl);
  box-shadow: var(--shadow-elevation-2);
}

.drag-overlay__title {
  margin: 0;
  font-size: var(--font-size-md);
  font-weight: var(--font-weight-semibold);
}

.drag-overlay__hint {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
}

.drag-overlay-enter-active,
.drag-overlay-leave-active {
  transition: opacity var(--transition-colors);
}

.drag-overlay-enter-from,
.drag-overlay-leave-to {
  opacity: 0;
}

/* ---- 手机 / 平板：收紧内容区内边距（不套用桌面留白），把空间让给列表 ---- */
@media (max-width: 1024px) {
  .app-shell__view-pad {
    padding: var(--space-4);
  }
}

@media (max-width: 640px) {
  .app-shell__view-pad {
    padding: var(--space-3);
  }
}

/* ---- Android：单列全宽 + 系统栏避让 ----
   WebView 在 edge-to-edge 下从 y=0 绘制，顶/底行必须额外加上原生注入的
   --app-inset-* 高度，否则标题栏会被状态栏图标、播放条会被手势条压住。 */
.app-shell--mobile {
  --size-titlebar-h: 52px;
  --size-playerbar-h: 160px;
  /* 不用 100dvh：部分 Android WebView 对其计算异常会让外壳高度塌成 0，
     表现为整屏只剩 body 底色（黑屏）。100% 依赖 html/body/#app 的 100%（main.css 已保证）。 */
  height: 100%;
  min-height: 100vh;
  grid-template-columns: minmax(0, 1fr);
  /* 每个 var() 都带 fallback：老 WebView 若在解析 :root 的自定义属性时失败，
     无 fallback 的 calc() 会整条失效，grid-template-rows 塌陷为零高 → 黑屏。 */
  grid-template-rows:
    calc(var(--size-titlebar-h) + var(--app-inset-top, 24px))
    minmax(0, 1fr)
    calc(var(--size-playerbar-h) + var(--app-inset-bottom, 16px));
  grid-template-areas:
    'titlebar'
    'content'
    'player';
  padding-left: var(--app-inset-left, 0px);
  padding-right: var(--app-inset-right, 0px);
}

.app-shell--mobile .app-shell__titlebar {
  padding-top: var(--app-inset-top, 24px);
}

.app-shell--mobile .app-shell__player {
  padding-bottom: var(--app-inset-bottom, 16px);
  /* 移动端用 1px 边框替代整条大面积阴影：模糊层会额外占用合成 tile 内存，
     WebView 内存紧张时会直接跳过内容绘制（表现为黑屏）。 */
  box-shadow: none;
  border-top: 1px solid var(--color-border-subtle);
}

.app-shell--mobile .app-shell__sidebar {
  display: none;
}

/* 歌词 / 队列覆盖层：占据标题栏以下的内容区，关闭按钮由 RightPanel 提供 */
.app-shell--mobile .app-shell__panel--mobile {
  position: fixed;
  top: calc(var(--size-titlebar-h) + var(--app-inset-top, 24px));
  right: var(--app-inset-right, 0px);
  bottom: var(--app-inset-bottom, 16px);
  left: var(--app-inset-left, 0px);
  z-index: 40;
  border-left: none;
  box-shadow: var(--shadow-elevation-2);
}

.app-shell--mobile .app-shell__view-pad {
  padding: var(--space-3);
}

/* 横屏手机：压缩标题栏与播放条高度，把竖向空间还给内容区
   （与 PlayerBar 横屏紧凑布局、辅助面板避让高度对应）。 */
@media (orientation: landscape) and (max-height: 520px) {
  .app-shell--mobile {
    --size-titlebar-h: 40px;
    --size-playerbar-h: 96px;
  }
}
</style>
