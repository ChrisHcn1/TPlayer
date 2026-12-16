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
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'

import { router } from './router'
import { useSettingsStore } from './stores/settings'
import { useSkinsStore } from './stores/skins'
import { usePlayerStore } from './stores/player'
import { useLibraryStore } from './stores/library'
import { useLabStore } from './stores/lab'
import { applyAmberUi } from './skins/amber'
import { applyPenpotUi } from './skins/penpot'
import { applyProUi } from './skins/pro'
import { useUiThemeStore } from './stores/uiTheme'
import { useFloatingLyrics } from './lab/features/floating-lyrics'
import CarShell from './components/car/CarShell.vue'
import { useAndroidFloatingLyricsSync } from './lab/features/floatingLyricsNativeSync'
import { activateLabFeatures } from './lab/activate'
import {
  androidCollectionTracks,
  drainAndroidMediaEvents,
  installAndroidMediaBrowse,
  parseAndroidTrackMediaId,
  setAndroidKeepScreenOn,
  syncAndroidMedia,
  syncAndroidLyric,
  syncAndroidProgress,
  syncAndroidRate,
} from './services/androidMedia'
import { useLyricsStore } from './stores/lyrics'
import { usePlaylistStore } from './stores/playlist'
import { useToastStore } from './stores/toast'
import { useStatsStore } from './stores/stats'
import { useConverterStore } from './stores/converter'
import { useUpdaterStore } from './stores/updater'
import { useDepsStore } from './stores/deps'
import { useTheme } from './composables/useTheme'
import { useLayout } from './composables/useLayout'
import { SHORTCUTS_CHANGED_EVENT, useGlobalShortcuts } from './composables/useGlobalShortcuts'
import { useCommandPalette } from './composables/useCommandPalette'
import { useContextMenu } from './composables/useContextMenu'
import { useDialogStore } from './stores/dialog'
import { useSyncPromptStore } from './stores/syncPrompt'
import {
  BACK_PRIORITY,
  installAndroidBack,
  registerBackHandler,
} from './services/androidBack'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { listen } from '@tauri-apps/api/event'
import { subscribeWatcher } from './services/watcher'
import { discoverDefaultMusicDirs, syncLibraryTrees } from './services/androidLibrary'
import { applyWindowInsets } from './services/androidInsets'
import { applyTouchDensity, detectAndroidEnv } from './services/androidEnv'
import { useTrackCover } from './composables/useTrackCover'
import { useWindowShape } from './composables/useWindowShape'
import { useCoverTheme } from './composables/useCoverTheme'
import { useAppVisibility } from './composables/useAppVisibility'
import { useLimiter } from './features/limiter'
import type { SyncPairingRequest, SyncResumeOffer, Track } from './types'
import { isTauriRuntime, normalizeError } from './services/ipc'
import { takeOpenFiles, smtcSetThumbnail, debugLog } from './services/app'
import {
  syncResumePolicy,
} from './services/lab'
import { libraryService } from './services/library'
import { PLATFORM_CAPS, isAndroid } from './utils/platform'
import { HIDDEN_TOOLS_PATHS } from './utils/hiddenPages'
import { buildShortcutMap, loadCustomShortcuts, type ShortcutAction } from './composables/shortcuts'
import { useKeyboardShortcuts } from './composables/useKeyboardShortcuts'
import TitleBar from './components/layout/TitleBar.vue'
import ShellViewHost from './components/layout/ShellViewHost.vue'
import SideBar from './components/layout/SideBar.vue'
import MobileNavTabs from './components/layout/MobileNavTabs.vue'
import TouchShell from './components/touch/TouchShell.vue'
import PenpotShell from './components/penpot/PenpotShell.vue'
import AmberShell from './components/amber/AmberShell.vue'
import TouchSidePanel from './components/touch/TouchSidePanel.vue'
import RightPanel from './components/layout/RightPanel.vue'
import PlayerBar from './components/player/PlayerBar.vue'
import DesktopLyricsBar from './components/player/DesktopLyricsBar.vue'
import NowPlayingOverlay from './components/player/NowPlayingOverlay.vue'
import FloatingLyricsOverlay from './components/player/FloatingLyricsOverlay.vue'
import ToastContainer from './components/common/ToastContainer.vue'
import DialogHost from './components/common/DialogHost.vue'
import SyncPromptHost from './components/sync/SyncPromptHost.vue'
import UpdateDialog from './components/common/UpdateDialog.vue'
import DepsSetupDialog from './components/common/DepsSetupDialog.vue'
import ContextMenuHost from './components/common/ContextMenuHost.vue'
import CommandPalette from './components/common/CommandPalette.vue'
import Icon from './components/common/Icon.vue'
import ModernShell from './ui-pro/ModernShell.vue'
import { initI18n, t } from './i18n'
import { useWorkspaceWindow } from './services/workspaceWindow'
import { ensureVisibleDesktopWidgets, restoreVisibleDesktopWidgets } from './lab/workspace/restoreWidgets'

const isTauri = isTauriRuntime()
/** 平台能力表：Android 上跳过桌面专有的初始化、浮层与全局快捷键 */
const caps = PLATFORM_CAPS
/** 统一可见性状态：后台跳过渲染、封面解析与系统媒体中心上报 */
const appVisibility = useAppVisibility()
/** 窗口形态（窗口化 / 最大化 / 全屏）→ <html data-window-shape>，驱动窗口化圆角 */
useWindowShape()

/**
 * 后台节能（细化版）：**不隐藏、不卸载主界面**，仅在其真正离开前台超过 5s 后
 * 暂停高频重绘（频谱 rAF 等）。界面 DOM、KeepAlive、滚动位置始终保留，
 * 恢复窗口时无需重新布局，用户感知不到切换成本。
 */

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
  layoutTier,
  observeLayoutTier,
  disposeLayoutTier,
  toggleSidebar,
  togglePanelTab,
  toggleNowPlaying,
  openNowPlaying,
  closeNowPlaying,
  closePanel,
} = useLayout()
const commandPalette = useCommandPalette()
const route = useRoute()
const contentRef = ref<HTMLElement | null>(null)
const appShellRef = ref<HTMLElement | null>(null)

/**
 * Android / 车机返回键：按「最上层浮层 → 页面 → 退后台」的顺序消费。
 *
 * 原生侧（MainActivity）在返回键回调中调用 window.__tplayerHandleBack()：
 * 返回 true 表示前端已处理；返回 false 时原生 moveTaskToBack(true)，
 * 音频继续在后台播放，不会像默认行为那样直接结束 Activity。
 */
const dialogStore = useDialogStore()
const contextMenu = useContextMenu()
const floatingLyricsForBack = useFloatingLyrics()

function handleRouteBack(): boolean {
  const historyState = router.options.history.state as { back?: string | null } | null
  if (historyState?.back) {
    router.back()
    return true
  }
  if (route.path !== '/songs') {
    void router.push('/songs')
    return true
  }
  return false
}

/** 各层注销函数（根组件不销毁，仍做完整清理避免热更新重复注册） */
const disposeBackHandlers: Array<() => void> = []
if (isAndroid()) {
  installAndroidBack()
  disposeBackHandlers.push(
    registerBackHandler(() => {
      if (!dialogStore.state) return false
      dialogStore.cancel()
      return true
    }, BACK_PRIORITY.dialog),
    registerBackHandler(() => {
      if (!contextMenu.state.open) return false
      contextMenu.close()
      return true
    }, BACK_PRIORITY.contextMenu),
    registerBackHandler(() => {
      if (!commandPalette.isOpen.value) return false
      commandPalette.close()
      return true
    }, BACK_PRIORITY.commandPalette),
    registerBackHandler(() => {
      if (!isNowPlayingOpen.value) return false
      closeNowPlaying()
      return true
    }, BACK_PRIORITY.nowPlaying),
    registerBackHandler(() => {
      // Android 悬浮歌词为系统级悬浮窗，返回键应优先收起它
      if (!floatingLyricsForBack.isOpen.value) return false
      void floatingLyricsForBack.close()
      return true
    }, BACK_PRIORITY.floatingLyrics),
    registerBackHandler(() => {
      if (!isPanelOpen.value) return false
      closePanel()
      return true
    }, BACK_PRIORITY.panel),
    registerBackHandler(handleRouteBack, BACK_PRIORITY.route),
  )
}

/** 当前是否处于「音频转换」页（独立路由 /converter 或设置-工具页签内嵌） */
const isConverterPage = computed(
  () =>
    caps.audioConverter &&
    (route.path === '/converter' ||
      (route.path.startsWith('/settings') && route.params.tab === 'tools')),
)

/**
 * 移动端顶部黑胶封套页签是否显示：
 * 桌面端导航由左侧栏（SideBar）承载；移动端/触屏无侧栏后由此顶栏承载曲库分类。
 * 仅在曲库组路由显示，避免出现两层横向页签。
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
/** 卸载时注销同步事件监听（续播弹窗 / 轻提示 / 配对请求） */
const syncUnlisten: Array<() => void> = []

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
/** 曲库后台补解析合帧定时器（在 onMounted 内赋值，卸载时统一清理） */
let resolvedFlushTimer: ReturnType<typeof setTimeout> | null = null

/**
 * 等主外壳完成一次真实绘制。
 *
 * 首屏 `/songs` 的空壳先绘制出来，再把 7000+ 条曲目注入响应式列表；
 * 否则「曲库 IPC 回包 → 全量 computed → 虚拟列表首次挂载」会挤在同一帧，
 * 用户看到的第一次主界面就是掉帧画面。
 */
function afterFirstPaint(): Promise<void> {
  if (typeof requestAnimationFrame !== 'function') {
    return new Promise((resolve) => setTimeout(resolve, 0))
  }
  return new Promise((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()))
  })
}

function onViewportResize(): void {
  if (caps.desktopLayout) return
  if (insetsTimer !== null) clearTimeout(insetsTimer)
  insetsTimer = setTimeout(() => {
    insetsTimer = null
    void applyWindowInsets()
  }, 150)
}

/** 系统级全局快捷键注销函数（onMounted 异步启动后赋值） */
let disposeGlobalShortcuts: (() => void) | null = null

/**
 * 主线程卡顿探针。
 *
 * 用 500ms 定时器的实际漂移判断 WebView 主线程是否被长任务阻塞
 * （整库刷新 7000+ 条曲目、大量封面解码等）。漂移超过 1.5s 时写入
 * playback.log，与后端日志同一时间轴，用于区分「未响应」发生在
 * 界面线程还是播放引擎。窗口隐藏 / 最小化时浏览器会节流定时器，
 * 该时段不采样，避免误报。
 */
let uiStallTimer: ReturnType<typeof setInterval> | null = null
function installUiStallProbe(): void {
  if (!isTauriRuntime()) return
  const TICK_MS = 500
  const STALL_MS = 1500
  let last = performance.now()
  let lastReported = 0
  uiStallTimer = setInterval(() => {
    const now = performance.now()
    const drift = now - last - TICK_MS
    last = now
    if (document.hidden) return
    // 持续卡顿时 5 秒最多记一条，避免刷屏；超过 20s 视为系统挂起/休眠恢复，不误报
    if (drift >= STALL_MS && drift <= 20_000 && now - lastReported >= 5000) {
      lastReported = now
      void debugLog(`[ui] 主线程卡顿 ${Math.round(drift)}ms`)
    }
  }, TICK_MS)
}

/** 注册 / 重新注册系统级快捷键：设置页改键后广播事件触发，保证配置与运行态一致 */
function registerGlobalShortcuts(): void {
  disposeGlobalShortcuts?.()
  disposeGlobalShortcuts = useGlobalShortcuts({
    toggle: () => void playerStore.toggle(),
    next: () => void playerStore.next(),
    previous: () => void playerStore.previous(),
  })
}

onUnmounted(() => {
  window.removeEventListener(SHORTCUTS_CHANGED_EVENT, registerGlobalShortcuts)
  if (uiStallTimer !== null) {
    clearInterval(uiStallTimer)
    uiStallTimer = null
  }
  if (autoScanInterval !== undefined) {
    clearInterval(autoScanInterval)
    autoScanInterval = undefined
  }
  disposeGlobalShortcuts?.()
  disposeGlobalShortcuts = null
  disposeBackHandlers.forEach((dispose) => dispose())
  disposeBackHandlers.length = 0
  unlistenDrag?.()
  unlistenResolved?.()
  syncUnlisten.splice(0).forEach((dispose) => dispose())
  window.removeEventListener('resize', onViewportResize)
  if (insetsTimer !== null) clearTimeout(insetsTimer)
  if (resolvedFlushTimer !== null) {
    clearTimeout(resolvedFlushTimer)
    resolvedFlushTimer = null
  }
})

// 封面取色：跟随当前曲目封面维护全局强调色变量（播放条氛围光 / 放大层）
const { coverUrl: currentCoverUrl } = useTrackCover(() => playerStore.snapshot.trackId)
useCoverTheme(() => currentCoverUrl.value)

/**
 * 五区网格列宽只在本文件映射，且取值一律是 theme.css 的 CSS 变量本身
 * （像素值只存在于 theme.css，遵守 §3 token 单一事实源）：
 *  - 侧栏列：--size-sidebar-w ↔ --size-sidebar-collapsed（折叠）；
 *  - 右面板列：--size-panel-w ↔ 0（关闭时为 0 而非 display:none，§2.1 硬性规则 3）。
 * 说明：紧凑/窄档（data-layout）下 theme.css 已将 --size-sidebar-w 覆写为折叠宽度，
 * 因此窄档下"展开"同样呈现 64px，无需在外壳重复判断断点。
 */
const shellColumns = computed(() => ({
  // 窄档侧栏固定为图标条，避免 64px 之外的宽度挤压内容区
  '--app-shell-sidebar-col':
    isSidebarCollapsed.value || layoutTier.value === 'narrow'
      ? 'var(--size-sidebar-collapsed)'
      : 'var(--size-sidebar-w)',
  // 宽档右面板常驻；窄档右面板改固定抽屉，不占用网格列宽；
  // 标准档保持按需开合（列宽 0 ↔ --size-panel-w，实例常驻）。
  '--app-shell-panel-col':
    layoutTier.value === 'narrow'
      ? '0px'
      : isPanelOpen.value || layoutTier.value === 'wide'
        ? 'var(--size-panel-w)'
        : '0px',
  // 琥珀金界面：宽屏右栏列宽（amberRailOn 关闭时为 0，网格其余部分不变）
  '--app-shell-amber-col': amberRailOn.value ? 'minmax(280px, 28%)' : '0px',
}))

/** 快退/快进步长（毫秒） */
const SEEK_STEP_MS = 5_000
/** 音量单步 */
const VOLUME_STEP = 0.1

/**
 * 皮肤管理系统·窗口底纹层是否渲染：底纹模式非 off 时渲染。
 * 由 stores/skins.ts 统一驱动（原实验室 theme-colors 已毕业并入），
 * 关闭时完全不渲染该层，窗口外观与现状（不透明）完全一致。
 */
const skinsStoreForBackdrop = useSkinsStore()
const skinBackdropOn = computed(() => skinsStoreForBackdrop.backdropActive)

/** 触屏交互外壳等其余实验项仍由 lab store 独立驱动 */
const labStoreForBackdrop = useLabStore()

/** 同步弹窗状态由 syncPrompt store 持有，呈现交给 SyncPromptHost */
const syncPromptStore = useSyncPromptStore()

/**
 * 监听已配对设备的续播提议与配对请求：只在开关开启时弹窗，
 * 确认后由后端按 canonical_id 映射本地曲目并接管播放。
 *
 * 两条到达路径对应两种打扰程度（判定在 Rust 侧 decide_offer_prompt）：
 *  - `resume-offer`：启动 120 秒窗口内的首条提议，用模态框直接问「要不要在这台继续」；
 *  - `resume-quiet`：窗口外的快照，本机已被静默暂停，只给一条带「接管」动作的轻提示，
 *    不打断用户当前的操作，也不会让「音乐无故停了」变成无解释的故障。
 */
function setupSyncPrompts(): void {
  if (!isTauriRuntime()) return
  const onEvent = function <T>(event: string, handler: (payload: T) => void): void {
    void listen<T>(event, (received) => {
      if (!labStoreForBackdrop.isEnabled('sync-resume')) return
      handler(received.payload)
    }).then((unlisten) => syncUnlisten.push(unlisten))
  }
  onEvent<SyncResumeOffer>('sync://resume-offer', (offer) => syncPromptStore.showOffer(offer))
  onEvent<SyncResumeOffer>('sync://resume-quiet', (offer) => syncPromptStore.notifyQuiet(offer))
  // 发起方点击「连接」时已自动确认，这里只处理被连接的一方。
  onEvent<SyncPairingRequest>('sync://pairing-request', (request) =>
    syncPromptStore.showPairing(request),
  )
}

/**
 * Android 首次启动自动建库：曲库目录为空时避免卡在「还没有添加曲库目录」。
 *
 * 顺序：
 * 1. `syncLibraryTrees` 收回原生已授权目录（升级 / 配置迁移丢失 settings 的典型场景）；
 * 2. 原生也没有时，按主存储卷下的常见音乐目录名（Music / Songs / 音乐）自动导入。
 *
 * 全程静默：失败 / 无目录时保留原有引导卡片，用户仍可手动选择。
 */
async function bootstrapAndroidLibrary(): Promise<void> {
  if (!caps.safLibrary) return
  try {
    const synced = await syncLibraryTrees()
    let roots = synced.roots.map((root) => root.rootPath)
    if (roots.length === 0) {
      roots = (await discoverDefaultMusicDirs()).map((root) => root.rootPath)
    }
    const missing = [...new Set(roots)].filter((dir) => !settingsStore.libraryDirs.includes(dir))
    if (missing.length === 0) return
    for (const dir of missing) await settingsStore.addLibraryDir(dir)
    await libraryStore.scan()
  } catch {
    // 目录不可读 / 无存储权限：保持空态引导，由用户在设置中手动选择
  }
}

/**
 * 实验室·触屏交互外壳（'touch-ui'）：移动端默认启用，桌面端不展示。
 *
 * 安卓车机强制 TouchShell：
 *   经典桌面三栏侧栏(240px)+列表+右侧面板，在车机横屏上严重浪费空间；
 *   PlayerBar 封面 40px、TrackRow 行高 36px 对车机触控完全不可达。
 *   因此 Android 平台除非用户**显式**切回经典（localStorage 里有
 *   'tplayer:force-classic' 标记），否则一律走 TouchShell。
 *
 * 同时保留 lab 开关：用户若手动关掉 touch-ui lab，也会回经典。
 */
const FORCE_CLASSIC_KEY = 'tplayer:force-classic'
const forceClassic = computed(() => {
  try { return localStorage.getItem(FORCE_CLASSIC_KEY) === '1' } catch { return false }
})
const isAndroidCarLike = computed(() => isAndroid() && !caps.desktopLayout)
const touchUiOn = computed(
  () => isAndroidCarLike.value && !forceClassic.value,
)
/** 车机主题：仅非桌面平台 + 实验室开关 + 经典强制标记不成立 */
const carShellOn = computed(
  () => isAndroidCarLike.value && !forceClassic.value && labStoreForBackdrop.isEnabled('car-ui'),
)
/**
 * 统一界面主题（经典 / 琥珀金 / 多主题 / 现代）：四者严格互斥，同一时刻仅一个激活。
 *
 * 三套新主题的令牌撤销 / 应用必须在**同一个 watch** 里成对执行：
 * 切换时先撤旧、再上新，避免出现多套令牌短暂共存造成的残留样式。
 */
const uiThemeStore = useUiThemeStore()
const activeUiTheme = computed(() => uiThemeStore.active)
const amberUiOn = computed(() => activeUiTheme.value === 'amber')
watch(
  activeUiTheme,
  (theme) => {
    applyAmberUi(theme === 'amber')
    applyPenpotUi(theme === 'penpot')
    applyProUi(theme === 'pro')
  },
  { immediate: true },
)

/** 多主题新界面·替代外壳（仅桌面布局）：整体替换默认五区外壳，交互场景全新 */
const penpotShellOn = computed(() => activeUiTheme.value === 'penpot' && caps.desktopLayout)
/** 琥珀金界面·控制台外壳（仅桌面布局）：甲板常驻右侧取代底部播放条，交互模型全新 */
const amberShellOn = computed(() => activeUiTheme.value === 'amber' && caps.desktopLayout)
/** 现代界面·替代外壳（仅桌面布局）：大封面 + 品牌色传输 + 圆润控件 */
const proShellOn = computed(() => activeUiTheme.value === 'pro' && caps.desktopLayout)

/**
 * 琥珀金界面·宽屏右栏（Web/平板双栏自适应）：≥1080px 时在内容与右面板之间
 * 常驻「正在播放」栏，窄屏自动折叠（v-if 移除，不占网格列）。仅在桌面布局
 * 生效——移动端网格与触屏外壳（自带 ≥720px 分栏）都不受影响；右面板打开时
 * 让位隐藏，避免出现双右栏。
 */
const AMBER_RAIL_QUERY = '(min-width: 1080px)'
const amberRailWide = ref(
  typeof window !== 'undefined' &&
    typeof window.innerWidth === 'number' &&
    window.innerWidth >= 1080,
)
let amberRailMedia: MediaQueryList | null = null
function syncAmberRailWide(): void {
  amberRailWide.value =
    amberRailMedia?.matches === true ||
    (typeof window !== 'undefined' &&
      typeof window.innerWidth === 'number' &&
      window.innerWidth >= 1080)
}
function onAmberRailMediaChange(): void {
  syncAmberRailWide()
}
onMounted(() => {
  observeLayoutTier(appShellRef.value)
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return
  amberRailMedia = window.matchMedia(AMBER_RAIL_QUERY)
  amberRailMedia.addEventListener?.('change', onAmberRailMediaChange)
  syncAmberRailWide()
})
onUnmounted(() => {
  disposeLayoutTier()
  amberRailMedia?.removeEventListener?.('change', onAmberRailMediaChange)
  amberRailMedia = null
  if (typeof window !== 'undefined') window.removeEventListener('resize', syncAmberRailWide)
})
const amberRailOn = computed(
  () => amberUiOn.value && caps.desktopLayout && amberRailWide.value && !isPanelOpen.value,
)

/**
 * 全局快捷键（§6.1）：布局键 + 默认播放键全量注册。
 * 播放类动作经 player store；F（收藏）作用于当前曲目；Ctrl+K / / 唤起命令浮层。
 */
useKeyboardShortcuts({
  shortcuts: () => buildShortcutMap(loadCustomShortcuts()),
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
  },
)

// Android：曲目 / 播放状态变化同步到原生 MediaSession（蓝牙 / 锁屏 / 通知显示）；
// 切歌时强制刷新进度基准，避免系统外推位置沿用上一首。
// 两个 watch 曾各自调用 syncAndroidMedia，切歌时重复刷新通知与重申请音频焦点，
// 这里合并为单一 watch（recordPlayed 只关心切歌，由上面的 watch 独立处理）。
watch(
  () => settingsStore.keepScreenOn,
  (enabled) => setAndroidKeepScreenOn(enabled),
  { immediate: true },
)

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

// 倍速变化必须立即重设 MediaSession 外推速度，否则锁屏/车机进度条按 1x 漂移。
watch(
  () => playerStore.snapshot.rate,
  () => syncAndroidRate(),
)

// Android：当前歌词行实时同步到原生 MediaSession（锁屏 / 通知显示）
const androidLyricsStore = useLyricsStore()
watch(
  () => {
    const l = androidLyricsStore.lyrics
    if (!l) return ''
    const idx = androidLyricsStore.currentLineIndexAt(
      playerStore.snapshot.positionMs,
      playerStore.snapshot.durationMs,
    )
    return idx >= 0 ? l.lines[idx]?.text ?? '' : ''
  },
  (line) => syncAndroidLyric(line),
  { immediate: true },
)

/**
 * 当前曲目变化时把封面路径上报给 Windows SMTC（锁屏/任务栏缩略图）。
 * 用 token 防止快速切歌时旧请求的封面覆盖新曲目；非 Windows 直接跳过 IPC。
 * 后台切歌不解析封面、不上报：用户看不到，回到前台时补传当前曲目即可。
 */
let smtcCoverSeq = 0
async function pushSmtcCover(trackId: string | null): Promise<void> {
  if (!trackId || !isTauriRuntime() || !caps.smtc || appVisibility.isHidden()) return
  const seq = ++smtcCoverSeq
  try {
    const coverPath = await libraryService.cover(trackId)
    if (seq !== smtcCoverSeq || !coverPath || appVisibility.isHidden()) return
    await smtcSetThumbnail(coverPath)
  } catch {
    // 封面上报失败不影响播放
  }
}
watch(
  () => playerStore.snapshot.trackId,
  (trackId) => void pushSmtcCover(trackId),
  { immediate: true },
)
appVisibility.onHiddenChange((hidden) => {
  if (!hidden) void pushSmtcCover(playerStore.snapshot.trackId)
})

/**
 * 播放错误 → toast。
 *
 * 规则：
 * 1. 同一错误在「后端 Error 事件」和「命令失败快照」两条路径都会写入，
 *    2 秒内相同内容只提示一次，避免双份 toast；
 * 2. 正式版不把后端内部错误原文（任务包装前缀、ffmpeg 细节、中文兜底句）
 *    直接抛给用户——已知稳定错误码给精确文案，其余统一为「该曲目无法播放」；
 * 3. 开发构建保留原文，便于定位；文件放不了时后端会自动跳下一首，
 *    这里通常只在「全部候选都失败」时触发。
 */
let lastPlaybackToast = { key: '', at: 0 }

watch(
  () => [playerStore.snapshot.status, playerStore.snapshot.error] as const,
  ([status, error]) => {
    if (status !== 'error' || !error) return
    const raw = String(error)
    const now = Date.now()
    if (raw === lastPlaybackToast.key && now - lastPlaybackToast.at < 2000) return
    lastPlaybackToast = { key: raw, at: now }

    const code = playerStore.snapshot.errorCode ?? ''
    const isDepMissing = code === 'DEPENDENCY_MISSING' || raw.includes('DEPENDENCY_MISSING')

    // 仅在需要用户主动介入时弹 toast（缺少解码组件），其余静默
    // 后端 handle.rs 已自动跳过坏曲推进队列，真跳不动时界面停在 error 态即可
    if (isDepMissing) {
      toastStore.error(t('app.playbackFailed', { error: t('app.playbackUnavailable') }))
    } else {
      console.warn('[player] 播放失败（后端已尝试自动跳过）：', raw)
    }
    if (isDepMissing && caps.nativeDeps) {
      depsStore.openGuide()
    }
  },
)

/** Android 后台播放时跳过路由切换与页面渲染，只保留播放动作本身 */
const isBackgrounded = appVisibility.isHidden

/**
 * CarLife / 车机媒体浏览：点选分类或具体曲目后，切到对应页面并起播。
 * 曲库数据仍以 library store 为唯一来源，原生侧只传 collection/mediaId。
 */
function onAndroidCollection(ev: Event): void {
  const collection = (ev as CustomEvent<{ collection?: string }>).detail?.collection
  if (!collection) return
  if (collection === 'search') {
    if (!isBackgrounded()) void router.push('/search')
    return
  }
  const target = androidCollectionTracks(collection)
  const first = target.tracks[0]
  if (!target.path || !first) return
  if (!isBackgrounded()) void router.push(target.path)
  void playerStore.play(first.id, {
    source: 'library',
    sourceId: null,
    trackIds: target.tracks.map((track) => track.id),
  })
}

/** 车机在曲库树中点选具体曲目：按 mediaId 内的集合构造播放上下文 */
function onAndroidPlayId(ev: Event): void {
  const mediaId = (ev as CustomEvent<{ mediaId?: string }>).detail?.mediaId
  const parsed = parseAndroidTrackMediaId(mediaId)
  if (!parsed) return
  const track = libraryStore.getTrack(parsed.trackId)
  if (!track) return
  const target = androidCollectionTracks(parsed.collection)
  const trackIds = target.tracks.some((item) => item.id === track.id)
    ? target.tracks.map((item) => item.id)
    : [track.id]
  if (target.path && !isBackgrounded()) void router.push(target.path)
  void playerStore.play(track.id, {
    source: 'library',
    sourceId: null,
    trackIds,
  })
}

/**
 * 车机语音搜索（Android Auto / 车机助手 → onPlayFromSearch）：携带真实检索词。
 *
 * 「play 关键词」的预期是直接起播最匹配的一首，而不是只把人带到搜索页。
 * 结果来源与搜索页一致：优先后端 FTS（libraryService.search），失败或无结果时
 * 回退本地字段过滤（filterTracks）。命中后用整个匹配集合作为播放上下文，
 * 车机说「下一首」时仍在该关键词结果内。无命中才回到搜索页由用户输入。
 */
async function playAndroidSearch(query: string): Promise<void> {
  let matches: Track[] = []
  try {
    matches = await libraryService.search(query, 50)
  } catch {
    matches = []
  }
  if (matches.length === 0) {
    matches = libraryStore.filterTracks(libraryStore.tracks, query)
  }
  if (!isBackgrounded()) void router.push({ name: 'search', query: { q: query } })
  const first = matches[0]
  if (!first) return
  void playerStore.play(first.id, {
    source: 'search',
    sourceId: null,
    trackIds: matches.map((track) => track.id),
  })
}

function onAndroidSearch(ev: Event): void {
  const query = (ev as CustomEvent<{ query?: string }>).detail?.query?.trim() ?? ''
  if (!query) {
    if (!isBackgrounded()) void router.push('/search')
    return
  }
  void playAndroidSearch(query)
}

/* ---- 曲库保鲜：所有平台自动扫描每天至多一次（手动触发不受限） ---- */

/** 每日兜底扫描定时器：跨重启的 24h 节流由 libraryStore.scanDaily 负责。 */
let autoScanTimer: ReturnType<typeof setTimeout> | undefined
let autoScanInterval: ReturnType<typeof setInterval> | undefined

/**
 * 自动扫描（非用户手动触发）：启动 / 回到前台 / 每小时检查一次，
 * 实际是否执行由 `scanDaily` 的 24h 节流决定。目录事件由 watcher 实时处理，
 * 这里只补「应用未运行期间错过的事件」，不需要频繁遍历网络盘。
 */
function scheduleAutoScan(): void {
  if (libraryStore.isScanning) return
  if (autoScanTimer !== undefined) clearTimeout(autoScanTimer)
  // 延后片刻，让 WebView 恢复渲染优先完成，避免动画与磁盘扫描抢主线程
  autoScanTimer = setTimeout(() => {
    autoScanTimer = undefined
    if (libraryStore.isScanning) return
    void libraryStore.scanDaily()
  }, 1500)
}

function onAndroidAppVisibility(ev: Event): void {
  const hidden = (ev as CustomEvent<{ hidden?: boolean }>).detail?.hidden
  if (hidden === false) scheduleAutoScan()
}

function onAndroidStorageMounted(): void {
  toastStore.info(t('android.storageMounted'))
}

onMounted(() => {
  if (!isAndroid()) return
  installAndroidMediaBrowse()
  setAndroidKeepScreenOn(settingsStore.keepScreenOn)
  // 先回放入口层缓冲的冷启动指令，再挂常驻监听；两者不会重复处理同一事件。
  drainAndroidMediaEvents({
    'android-media-collection': onAndroidCollection,
    'android-media-play-id': onAndroidPlayId,
    'android-media-search': onAndroidSearch,
  })
  window.addEventListener('android-media-collection', onAndroidCollection)
  window.addEventListener('android-media-play-id', onAndroidPlayId)
  window.addEventListener('android-media-search', onAndroidSearch)
  // 曲库保鲜：回到前台做一次节流增量扫描；插入 U 盘时提示手动扫描
  window.addEventListener('tplayer-app-visibility', onAndroidAppVisibility)
  window.addEventListener('android-storage-mounted', onAndroidStorageMounted)
})
onUnmounted(() => {
  window.removeEventListener('android-media-collection', onAndroidCollection)
  window.removeEventListener('android-media-play-id', onAndroidPlayId)
  window.removeEventListener('android-media-search', onAndroidSearch)
  window.removeEventListener('tplayer-app-visibility', onAndroidAppVisibility)
  window.removeEventListener('android-storage-mounted', onAndroidStorageMounted)
  if (autoScanTimer !== undefined) {
    clearTimeout(autoScanTimer)
    autoScanTimer = undefined
  }
})

onMounted(async () => {
  // 主线程卡顿探针：把界面无响应与播放链路日志放到同一时间轴，便于定位。
  installUiStallProbe()
  // 0) 性能档位降级提示：仅测试版（Vite dev / tauri dev）提示，正式版静默。
  //    提示用于让开发者确认「功能被自动旁通」确已发生；正式版不应打扰用户。
  //    同一曲目整个会话只提示一次，避免切歌来回或每秒事件刷屏；升档恢复不打扰。
  if (isTauriRuntime() && import.meta.env.DEV) {
    let lastTierRank = 3
    const notifiedTracks = new Set<string>()
    void listen<{
      tier: string
      label: string
      bypassed: string[]
    }>('performance-tier', (event) => {
      const rank = { critical: 0, low: 1, medium: 2, high: 3 }[event.payload.tier] ?? 3
      const trackId = playerStore.snapshot.trackId
      if (
        trackId &&
        !notifiedTracks.has(trackId) &&
        rank < lastTierRank &&
        event.payload.bypassed.length > 0
      ) {
        const names = event.payload.bypassed
          .map((f) => t(f === 'visualizer' ? 'perf.featureVisualizer' : 'perf.featureCrossfeed'))
          .join('、')
        toastStore.info(t('perf.degraded', { tier: event.payload.label, features: names }))
        notifiedTracks.add(trackId)
      }
      lastTierRank = rank
    })
  }

  // 0) 收听统计：实例化即启动对播放快照的自动跟踪（次数 / 时长 / 最后播放 / 时段分布）
  useStatsStore()
  // 0.5) 拖拽导入：注册 Tauri 拖放事件（浏览器预览环境自动跳过）
  setupDragImport()
  // 1) 主题：与 index.html 首屏脚本同键同步，无闪烁
  applyTheme(theme.value)
  // 2) 设置：恢复非主题类偏好（语言、曲库目录、在线开关等）
  //    布局状态（§5.10）在 useLayout 模块首次加载时已读取并校验，此处不重复恢复
  await settingsStore.restore()
  // 2.05) 皮肤：恢复后写入 <html data-skin>，并随设置实时切换（默认 classic）
  const applySkin = (): void => {
    document.documentElement.setAttribute('data-skin', settingsStore.skin)
  }
  applySkin()
  watch(() => settingsStore.skin, applySkin)
  // 2.06~3) 皮肤 / i18n / 实验室 / 限制器 / 数据初始化互不依赖（均已过 settings 恢复），
  //   并行执行：串行 await 曾让「语言 fetch → lab IPC → 曲库扫描」逐段等待，
  //   大库冷启动首屏明显滞后。曲库注入额外等一次首帧绘制，避免与列表首次挂载抢帧；
  //   悬浮歌词仍放在数据就绪之后。
  await Promise.all([
    Promise.resolve().then(() => useSkinsStore().applyAllOnBoot()),
    initI18n(),
    useLabStore().init().then(() => {
      // 仅在从未写入过该开关时给 Android 一个默认开启值；用户主动退回经典界面后保持。
      if (isAndroid() && labStoreForBackdrop.state.features['touch-ui'] === undefined) {
        void labStoreForBackdrop.setEnabled('touch-ui', true)
      }
      activateLabFeatures()
      // 无网同步：传输栈（发现 / 监听 / 已配对重连）由后端 sync_autostart 在 setup 阶段拉起，
      // 前端只需把冷却策略注入播放器（否则首次进实验室页面前，随机播放不会应用冷却延后）。
      if (labStoreForBackdrop.isEnabled('sync-resume')) {
        void syncResumePolicy().catch(() => {})
      }
    }),
    Promise.resolve().then(() => useLimiter()),
    afterFirstPaint().then(() => libraryStore.refresh()),
    playlistStore.refresh(),
    playerStore.init(),
  ])
  appReady.value = true

  // 3.0) Android 空曲库自愈：目录为空时尝试收回 / 发现音乐目录，
  //      避免升级或配置丢失后每个版本启动都停在「还没有添加曲库目录」。
  if (caps.safLibrary && settingsStore.libraryDirs.length === 0) {
    void bootstrapAndroidLibrary()
  }

  // 3.0.1) 无网同步续播提议：数据就绪后再注册，避免配对过程中弹出过早提示
  setupSyncPrompts()

  // 3.1) 系统级全局快捷键（桌面）——播放器未聚焦时也可播放/暂停/切歌
  //      监听设置页的改键广播，重新注册以立即生效。
  registerGlobalShortcuts()
  window.addEventListener(SHORTCUTS_CHANGED_EVENT, registerGlobalShortcuts)

  // 3.0) 文件关联「双击打开」：取走后端捕获的启动参数并入库播放。
  //      此刻曲库/歌单/引擎已就绪，复用拖放导入同一条链路（去重 + 建列表 + 播放）。
  //      取走即清空，重复调用不会二次导入。
  try {
    const opened = await takeOpenFiles()
    if (opened.length > 0) await loadDroppedAsPlaylist(opened)
  } catch {
    // 启动参数异常不应阻断正常启动（如文件已被移动、无读权限）
  }

  // Android：注入真实系统栏占位并监听尺寸变化；桌面端完全不涉及
  if (!caps.desktopLayout) {
    // 桌面端记忆的「右面板展开」在 Android 会变成全屏覆盖层，冷启动一律从主页开始
    closePanel()
    void applyWindowInsets()
    // 触屏行高/热区落位 + 车机形态识别（驾驶模式布局依赖 isCarDevice）
    applyTouchDensity()
    void detectAndroidEnv()
    window.addEventListener('resize', onViewportResize)
  }

  // 3.1) 悬浮歌词：恢复上次退出前的显隐状态（已毕业为正式功能，不再看实验室开关）。
  //      此刻曲库/歌单/引擎均已就绪，避免启动阶段抢占导致 IPC 超时或界面卡顿。
  {
    const fl = useFloatingLyrics()
    fl.restoreVisibility()
    if (fl.isOpen.value) void fl.open()
    if (fl.taskbarOpen.value) void fl.openTaskbar()
  }

  // 模块化工作台：与悬浮歌词同构的常驻独立窗口，按上次退出前的显隐状态恢复。
  // 桌面小组件是独立的常驻桌面能力，与工作台窗口无关，单独按清单恢复。
  {
    const ws = useWorkspaceWindow()
    ws.restoreVisibility()
    const restore = ws.isOpen.value
      ? ensureVisibleDesktopWidgets()
      : restoreVisibleDesktopWidgets()
    void restore
      .then(async () => {
        if (ws.isOpen.value) await ws.open()
      })
      .catch(() => {})
  }

  // 3.4) 启动自动扫描（若用户开启「启动时自动扫描曲库」）：走「未变更则跳过」
  //      智能扫描——曲目无变化时瞬时复用曲库 DB（已含完整解析/解码信息），
  //      有变化时增量刷新，避免每次打开都重新遍历目录树与重新解析解码。
  //      Android 先重新同步已选目录的真实路径清单；未选择过任何目录时静默跳过。
  if (settingsStore.scanOnStartup) {
    if (caps.safLibrary) {
      void syncLibraryTrees()
        .then(async (synced) => {
          if (synced.roots.length === 0) return
          const missing = synced.roots.filter(
            (root) => !settingsStore.libraryDirs.includes(root.rootPath),
          )
          await Promise.all(missing.map((root) => settingsStore.addLibraryDir(root.rootPath)))
          // 新授权目录必须立即建库；否则按「每天至多一次」的自动扫描节流执行
          if (missing.length > 0) await libraryStore.scan(false)
          else await libraryStore.scanDaily()
        })
        .catch((cause: unknown) => {
          // 目录不可读 / U 盘拔出等必须可见，否则车机会静默显示空曲库。
          toastStore.error(
            t('settings.scanFailed') +
              (isAndroid() ? t('settings.scanFailedAndroid') : '') +
              normalizeError(cause).message,
          )
        })
    } else {
      // 启动扫描走自动扫描节流：所有平台每天至多一次，重启不重复遍历大库 / 网络盘。
      // 目录实时监控负责运行期变更；手动「立即扫描」仍走 scan(true)，不受限制。
      void libraryStore.scanDaily()
    }
    // 应用长时间不退出时：每小时检查一次，确保每天最多补一次错过的变更
    autoScanInterval = setInterval(scheduleAutoScan, 60 * 60_000)
  }

  // 3.5) 目录自动监控：Android 无 notify 监听，跳过事件订阅
  if (caps.directoryWatcher) {
    subscribeWatcher(() => {
      // 后端已增量写库：只重拉曲目与聚合，不再整库重取收藏 / 最近播放。
      void libraryStore.refreshTracksOnly()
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
  <div
    v-if="!proShellOn && !touchUiOn && !carShellOn && !penpotShellOn && !amberShellOn"
    ref="appShellRef"
    class="app-shell"
    :data-layout="layoutTier"
    :class="{
      'app-shell--mobile': !caps.desktopLayout,
      'app-shell--amber': amberUiOn && caps.desktopLayout,
      'app-shell--narrow': layoutTier === 'narrow',
      'app-shell--wide': layoutTier === 'wide',
    }"
    :style="shellColumns"
  >
    <!--
      皮肤管理系统·窗口底纹层：铺满全窗、置于内容之下。
      底纹模式非 off 时渲染（状态由 stores/skins.ts 统一持有）；
      样式见 assets/styles/lab-backdrop.css。
    -->
    <div v-if="skinBackdropOn" class="app-backdrop" aria-hidden="true" />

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
      <DesktopLyricsBar v-show="caps.floatingLyricsWindow && isDesktopLyricsVisible" />
      <!--
        滚动容器自身不带 padding：否则 sticky 表头在 Chromium/WebView2 中吸顶时
        停在容器 padding-top 之内，滚动中曲目行会从表头上方的带状区露出（“悬浮缝隙”）。
        内边距下移到 view-pad（普通流内容），表头 top:0 即可真正贴住滚动区顶边。
      -->
      <div ref="contentRef" class="app-shell__content-scroll u-scroll" data-scroll-root>
        <div class="app-shell__view-pad">
          <!-- 三个外壳共用的内容宿主：RouterView + 常驻 KeepAlive -->
          <ShellViewHost />
        </div>
      </div>
    </main>

    <!-- 琥珀金界面（amber-ui）：宽屏右侧常驻「正在播放」栏，窄屏/右面板打开时折叠让位 -->
    <aside v-if="amberRailOn" class="app-shell__amber-rail" aria-hidden="false">
      <TouchSidePanel @expand="openNowPlaying()" />
    </aside>

    <!-- Android 没有右侧列：歌词 / 队列改以全屏覆盖层呈现，由播放条的辅助功能入口打开 -->
    <aside
      class="app-shell__panel"
      :class="{ 'app-shell__panel--mobile': !caps.desktopLayout }"
      v-show="(caps.desktopLayout && layoutTier !== 'narrow') || isPanelOpen"
    >
      <RightPanel />
    </aside>

    <footer class="app-shell__player">
      <PlayerBar />
    </footer>
  </div>

  <!--
    实验室·多主题新界面（penpot-ui）：侧栏 + 页头搜索 + 播放条 + 队列浮层 + 全屏歌词，
    全新交互外壳；仅桌面布局生效，关闭开关回原界面。
  -->
  <PenpotShell v-else-if="penpotShellOn" :backdrop="skinBackdropOn" />
  <!--
    实验室·琥珀金界面（amber-ui）：音频机控制台外壳——右侧常驻播放甲板（歌词/队列内嵌）
    + 极窄图标轨，无底部播放条；仅桌面布局生效，关闭开关回原界面。
  -->
  <AmberShell v-else-if="amberShellOn" :backdrop="skinBackdropOn" />

  <!-- 实验室·车机主题外壳：仅非桌面平台、仅开关开启时生效 -->
  <CarShell v-else-if="carShellOn" :backdrop="skinBackdropOn" />

  <!--
    现代界面（ui-pro）：与琥珀金 / 多主题并列的正式界面主题，由设置页「界面主题」切换。
    切换回其它主题即完全回滚（令牌由 skins/pro.ts 成对撤销）。
  -->
  <ModernShell v-else-if="proShellOn" :backdrop="skinBackdropOn" />

  <!--
    实验室·触屏交互外壳：仅移动端、仅开关开启时生效；默认关闭，
    因此 v-if 分支渲染的 DOM / class / 样式与改动前逐字一致。
  -->
  <TouchShell v-else :backdrop="skinBackdropOn" />

  <!--
    全局浮层置于两个外壳之外：Toast / Dialog / 右键菜单 / 命令面板 / 封面放大层 /
    悬浮歌词 / 更新与依赖弹窗都是 Teleport 或 fixed，切换外壳不会丢失任何能力，
    z 序仍由 theme.css 统一管理（toast > modal > dropdown）。
  -->
  <ToastContainer />
  <DialogHost />
  <SyncPromptHost />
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

/* 琥珀金界面（amber-ui，仅桌面布局挂载本类）：追加第四列「正在播放」右栏。
   类不存在时（开关关闭 / 移动端）网格与原界面逐字节一致；右栏列宽由
   --app-shell-amber-col 控制（amberRailOn=false 时为 0px）。 */
.app-shell--amber {
  grid-template-columns:
    var(--app-shell-sidebar-col, var(--size-sidebar-w))
    minmax(0, 1fr)
    var(--app-shell-amber-col, 0px)
    var(--app-shell-panel-col, 0px);
  grid-template-areas:
    'titlebar titlebar titlebar titlebar'
    'sidebar content rail panel'
    'player player player player';
}

.app-shell__amber-rail {
  grid-area: rail;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
  display: flex;
  flex-direction: column;
  border-left: 1px solid var(--color-border-subtle);
  background-color: var(--color-bg-surface);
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

/* 窄档右面板改为覆盖式抽屉：不占网格列宽，避免 <760px 时把内容区挤没。
   仍由 v-show 控制显隐，RightPanel 实例不重建，滚动位置与焦点不丢。 */
.app-shell--narrow .app-shell__panel {
  position: fixed;
  top: var(--size-titlebar-h);
  right: 0;
  bottom: var(--size-playerbar-h);
  z-index: var(--z-titlebar);
  width: min(var(--size-panel-w), calc(100vw - var(--size-sidebar-collapsed)));
  border-left: 1px solid var(--color-border-subtle);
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
  z-index: var(--z-drag-overlay);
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
  z-index: var(--z-titlebar);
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
