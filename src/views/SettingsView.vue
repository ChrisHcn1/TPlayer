<script setup lang="ts">
/**
 * 设置视图（DESIGN §2.4）：左侧分组页签 —— 按「用户意图」分层。
 *
 * 分组（只决定挂载位置，不改动任何功能本体）：
 *  - 偏好：外观 / 播放 / 歌词（改完即走的日常偏好）
 *  - 数据与媒体：媒体库 / 收听报告（曲库数据与只读报告）
 *  - 高级：工具（入口默认隐藏）/ 实验室
 *  - 系统：更新 / 关于
 *
 * 约定：
 *  - 主题唯一事实源 useTheme，本页只做切换 UI；
 *  - 曲库目录白名单经 settings store；Tauri 下走系统目录选择器（services/dialog），
 *    浏览器降级为 prompt 文本输入；
 *  - 在线模块默认关闭；即使开启，allowLibraryUpload 仍需单独同意。
 *  - 支持 /settings/:tab 直达（外观 / 播放 / 媒体库 / 歌词 / 工具 / 更新 / 关于）；
 *    页签 key 是稳定契约，重排分组不得改动 key，也不得删除重建页签内容。
 *  - 工具页的可见性由 CONVERTER_UI_ENABLED 独立控制，与分组归类无关。
 */
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'

import pkg from '../../package.json'
import { useSettingsStore } from '../stores/settings'
import { useLibraryStore } from '../stores/library'
import { useTheme } from '../composables/useTheme'
import { useUiThemeStore, UI_THEME_OPTIONS } from '../stores/uiTheme'
import { PENPOT_BRANDS, setPenpotBrand, getPenpotBrand } from '../skins/penpot'
import { useToastStore } from '../stores/toast'
import { useDialogStore } from '../stores/dialog'
import { pickDirectory, pickDepsPackage } from '../services/dialog'
import { lyricsService } from '../services/lyrics'
import { appService } from '../services/app'
import { callCommand, isTauriRuntime, normalizeError } from '../services/ipc'
// 输出模式（共享 / 独占）UI 已移入实验室面板 LabView.vue
import { getWatcherStatus, subscribeWatcher, type WatcherStatus } from '../services/watcher'
import BaseButton from '../components/common/BaseButton.vue'
import Icon from '../components/common/Icon.vue'
import EqPanel from '../components/player/EqPanel.vue'
import ConverterView from './ConverterView.vue'
import StatsView from './StatsView.vue'
import LabView from './LabView.vue'
import { useLayout } from '../composables/useLayout'
import SkinManagementView from './SkinManagementView.vue'
import { isAndroid, isWindows, PLATFORM_CAPS } from '../utils/platform'
import { useFloatingLyrics } from '../lab/features/floating-lyrics'
import { useFloatingLyricsSettings } from '../stores/floatingLyricsSettings'
import {
  CUSTOMIZABLE_SHORTCUTS,
  buildShortcutMap,
  loadCustomShortcuts,
  saveCustomShortcuts,
  type ShortcutAction,
} from '../composables/shortcuts'
import { androidFloatingLyrics } from '../native/floatingLyrics'
import { CONVERTER_UI_ENABLED } from '../utils/hiddenPages'
import {
  syncLibraryTrees,
  releaseLibraryTree,
  forgetTree,
  importLocalDirs,
  getStorageAccessInfo,
  requestAllFilesAccess,
  systemPickerAvailable,
  pickLibraryTree,
  isPickerCancelled,
  isSystemPickerUnavailable,
} from '../services/androidLibrary'
import AndroidFolderPicker from '../components/common/AndroidFolderPicker.vue'
import SignalChainPanel from '../components/player/SignalChainPanel.vue'
import { useUpdaterStore } from '../stores/updater'
import { useDepsStore } from '../stores/deps'
import { useRoute, useRouter } from 'vue-router'
import { depsService } from '../services/deps'
import { localizeStableCode, t, useI18n } from '../i18n'
import type { CrossfadeCurve } from '../types'

type SettingsTab =
  | 'appearance'
  | 'playback'
  | 'library'
  | 'lyrics'
  | 'report'
  | 'tools'
  | 'lab'
  | 'update'
  | 'about'

interface TabDef {
  key: SettingsTab
  labelKey: string
  icon: string
}

interface TabGroup {
  key: string
  labelKey: string
  tabs: ReadonlyArray<TabDef>
}

/**
 * 左侧导航分组：按用户意图分层，只调整挂载位置，不改功能本体。
 * 页签 key 保持稳定（/settings/:tab、命令直达、触屏磁贴都依赖它）。
 */
const TAB_GROUPS: ReadonlyArray<TabGroup> = [
  {
    key: 'preferences',
    labelKey: 'settings.group.preferences',
    tabs: [
      { key: 'appearance', labelKey: 'settings.appearance', icon: 'sun' },
      { key: 'playback', labelKey: 'settings.playback', icon: 'play' },
      { key: 'lyrics', labelKey: 'settings.lyrics', icon: 'lyrics' },
    ],
  },
  {
    key: 'data',
    labelKey: 'settings.group.data',
    tabs: [
      { key: 'library', labelKey: 'settings.library', icon: 'disc' },
      { key: 'report', labelKey: 'settings.report', icon: 'clock' },
    ],
  },
  {
    key: 'advanced',
    labelKey: 'settings.group.advanced',
    tabs: [
      // Android 端音频转码与第三方解码包功能已移除：无损格式改由内置解码器
      // 直接播放，因此「工具」页签在 Android 上连定义都不生成。
      // 桌面端也由 CONVERTER_UI_ENABLED 单独控制可见性，归类到「高级」不影响隐藏语义。
      ...(PLATFORM_CAPS.desktopLayout
        ? [{ key: 'tools' as const, labelKey: 'settings.tools', icon: 'swap' }]
        : []),
      { key: 'lab', labelKey: 'settings.lab', icon: 'settings' },
    ],
  },
  {
    key: 'system',
    labelKey: 'settings.group.system',
    tabs: [
      ...(PLATFORM_CAPS.updater
        ? [{ key: 'update' as const, labelKey: 'settings.update', icon: 'download' }]
        : []),
      { key: 'about', labelKey: 'settings.about', icon: 'info' },
    ],
  },
]

const TAB_KEYS = new Set<SettingsTab>(
  TAB_GROUPS.flatMap((group) => group.tabs.map((tab) => tab.key)),
)

function isSettingsTab(value: unknown): value is SettingsTab {
  return typeof value === 'string' && TAB_KEYS.has(value as SettingsTab)
}

/** 平台能力表：所有入口显隐、命令分支均以它为准，不再散落 isAndroid() 判断 */
const caps = PLATFORM_CAPS

/** Android 内置解码器覆盖的格式（技术标识，不属于需翻译的自然语言文案） */
const builtinDecodeFormats = [
  'FLAC',
  'ALAC',
  'WAV',
  'AIFF',
  'CAF',
  'AAC',
  'MP3',
  'Vorbis',
  'ADPCM',
  'DSD (DSF/DFF)',
  'DTS',
  'APE',
  'WavPack',
  'TTA',
  'TAK',
  'WMA',
  'CUE',
  'SACD ISO',
]

/**
 * 「工具」页（格式转换 / 分轨导出）默认不生成左侧导航入口。
 * 由统一的 CONVERTER_UI_ENABLED 决定：关闭时隐藏、打开时显示。TAB_KEYS 仍从
 * TAB_GROUPS 派生，因此 tools 依旧是合法 tab 值，内容能正常渲染；
 * 路由守卫负责拦截直接访问。
 */
const HIDDEN_TABS: ReadonlySet<SettingsTab> =
  new Set<SettingsTab>(CONVERTER_UI_ENABLED ? [] : ['tools'])

const visibleTabGroups = computed<ReadonlyArray<TabGroup>>(() =>
  TAB_GROUPS.map((group) => ({
    ...group,
    tabs: group.tabs.filter((tab) => !HIDDEN_TABS.has(tab.key)),
  })).filter((group) => group.tabs.length > 0),
)

const settingsStore = useSettingsStore()
const libraryStore = useLibraryStore()
const toastStore = useToastStore()
const dialogStore = useDialogStore()
const { theme, toggleTheme } = useTheme()
const uiThemeStore = useUiThemeStore()
const penpotBrand = ref(getPenpotBrand())
const { isCoverAccentEnabled, setCoverAccent } = useLayout()
const router = useRouter()
const route = useRoute()

/** 国际化：当前语言 / 可选语言清单 / 切换 */
const { currentLocale, availableLocales, setLocale } = useI18n()

/** 音效抽屉：EQ / 限制器入口（此前只在播放器抽屉，用户找不到） */
const eqPanelOpen = ref(false)

/** 悬浮歌词（已从实验室毕业为正式功能，能力本体保留在 lab/features/floating-lyrics.ts） */
const floatingLyrics = useFloatingLyrics()
const flSettings = useFloatingLyricsSettings()
const showOverlayStyleSettings = caps.nativeFloatingLyrics || !isTauriRuntime()
const overlayPermission = ref(androidFloatingLyrics.canDrawOverlay())
function requestOverlayPermission(): void {
  androidFloatingLyrics.requestPermission()
  // 用户在系统设置页授予权限后返回；延后重读校正提示状态
  window.setTimeout(() => {
    overlayPermission.value = androidFloatingLyrics.canDrawOverlay()
  }, 800)
}

/** 模块化工作台已移入实验室面板（LabView） */

/** 自定义快捷键：用户覆盖映射 + 默认映射反查，用于设置页展示 */
const customShortcuts = ref<Partial<Record<ShortcutAction, string>>>({})
const listeningAction = ref<ShortcutAction | null>(null)
const shortcutMap = computed(() => buildShortcutMap(customShortcuts.value))

function shortcutLabel(action: ShortcutAction): string {
  // 反查当前生效键位（可能来自默认值或用户覆盖）
  const key = Object.entries(shortcutMap.value).find(([, a]) => a === action)?.[0]
  if (!key) return t('shortcuts.unassigned')
  return key
    .split('+')
    .map((part) => (part === 'arrowright' ? '→' : part === 'arrowleft' ? '←' : part === 'arrowup' ? '↑' : part === 'arrowdown' ? '↓' : part === 'space' ? 'Space' : part === 'ctrl' ? 'Ctrl' : part === 'shift' ? 'Shift' : part === 'alt' ? 'Alt' : part.toUpperCase()))
    .join(' + ')
}

function beginCapture(action: ShortcutAction): void {
  listeningAction.value = action
}

/** 捕获单个按键（含修饰键）作为快捷键；Esc 取消 */
function onCaptureKeydown(event: KeyboardEvent): void {
  const action = listeningAction.value
  if (!action) return
  event.preventDefault()
  event.stopPropagation()
  if (event.key === 'Escape') {
    listeningAction.value = null
    return
  }
  if (event.isComposing) return
  const parts: string[] = []
  if (event.ctrlKey) parts.push('ctrl')
  if (event.altKey) parts.push('alt')
  if (event.shiftKey) parts.push('shift')
  const key = event.key === ' ' ? 'space' : event.key.toLowerCase()
  if (['control', 'alt', 'shift', 'meta'].includes(key)) return
  parts.push(key)
  const next = { ...customShortcuts.value, [action]: parts.join('+') }
  customShortcuts.value = next
  saveCustomShortcuts(next)
  listeningAction.value = null
}

function resetShortcuts(): void {
  customShortcuts.value = {}
  saveCustomShortcuts({})
  toastStore.success(t('shortcuts.resetDone'))
}

onMounted(() => {
  customShortcuts.value = loadCustomShortcuts()
  window.addEventListener('keydown', onCaptureKeydown, true)
})
onUnmounted(() => {
  window.removeEventListener('keydown', onCaptureKeydown, true)
})

/** 输出设备列表（仅桌面 Tauri；Android 走系统路由自动切换） */
interface AudioDeviceOption {
  name: string
  isDefault: boolean
  isActive: boolean
}
const audioDevices = ref<AudioDeviceOption[]>([])
const audioDevicesLoading = ref(false)
const canSelectOutputDevice = !isAndroid() && isTauriRuntime()

async function loadAudioDevices(): Promise<void> {
  if (!canSelectOutputDevice) return
  audioDevicesLoading.value = true
  try {
    audioDevices.value = await callCommand<AudioDeviceOption[]>('audio_output_devices')
  } catch (cause) {
    console.error('[settings] 读取输出设备列表失败:', cause)
  } finally {
    audioDevicesLoading.value = false
  }
}

async function onOutputDeviceChange(event: Event): Promise<void> {
  const value = (event.target as HTMLSelectElement).value
  const device = value === '' ? null : value
  try {
    const effective = await settingsStore.setOutputDevice(device)
    if (device && effective !== device) {
      toastStore.warning(
        effective
          ? t('settings.outputDeviceFallback', { name: effective })
          : t('settings.outputDeviceChanged'),
      )
    } else {
      toastStore.success(t('settings.outputDeviceChanged'))
    }
    await loadAudioDevices()
  } catch (cause) {
    toastStore.error(t('settings.outputDeviceFailed'))
    console.error('[settings] 切换输出设备失败:', cause)
    await loadAudioDevices()
  }
}

onMounted(() => {
  void loadAudioDevices()
})

/** 输出模式（共享 / 独占）已移入实验室面板（LabView） */

function onLocaleChange(event: Event): void {
  const value = (event.target as HTMLSelectElement).value
  void setLocale(value)
}

/** 淡化曲线选项（文案走 i18n，避免硬编码） */
const crossfadeCurveOptions: { value: CrossfadeCurve; labelKey: string }[] = [
  { value: 'equalPower', labelKey: 'settings.crossfadeCurveEqualPower' },
  { value: 'equalGain', labelKey: 'settings.crossfadeCurveEqualGain' },
  { value: 'fast', labelKey: 'settings.crossfadeCurveFast' },
]

function onCrossfadeCurveChange(event: Event): void {
  const value = (event.target as HTMLSelectElement).value as CrossfadeCurve
  void settingsStore.setCrossfadeCurve(value)
}

/** 在线歌词源选项（免 Key 多源回退顺序） */
const lyricSourceOptions = computed(() => [
  { value: 'netease', label: t('settings.providerNetease') },
  { value: 'qq', label: t('settings.providerQq') },
  { value: 'kugou', label: t('settings.providerKugou') },
])

const DEFAULT_TAB: SettingsTab = 'appearance'
const activeTab = ref<SettingsTab>(DEFAULT_TAB)
const scanning = ref(false)

/**
 * 媒体库长任务阶段（Android）。
 *
 * 过去「SAF 同步 + 全量扫描」合在一个 scanning 布尔里，界面只有一个转圈按钮，
 * 既看不出在做什么、也无法判断卡在哪一步；同步本身还跑在主线程，WebView 直接黑屏。
 * 现在显式区分阶段并显示进度，用户随时能判断进度；同步/扫描均已异步化，不会冻结 UI。
 */
type LibraryStage = 'idle' | 'picking' | 'syncing' | 'scanning'
const libraryStage = ref<LibraryStage>('idle')

const stageLabel = computed(() => {
  switch (libraryStage.value) {
    case 'picking':
    case 'syncing':
      return t('android.library.syncing')
    case 'scanning':
      return t('android.library.scanning')
    default:
      return ''
  }
})

const scanProgressLabel = computed(() => {
  const { processed, total } = libraryStore.scanProgress
  if (libraryStage.value !== 'scanning' || total <= 0) return ''
  return t('android.library.scanProgress', { processed, total })
})

function isSyncInProgressError(error: unknown): boolean {
  return /sync already in progress/i.test(String(error ?? ''))
}

/** 目录自动监控状态（仅 Tauri 运行时后端提供；浏览器预览为 null） */
const watcherStatus = ref<WatcherStatus | null>(null)
let unlistenWatcher: (() => void) | null = null
/** 解码组件安装进度事件取消订阅 */
let unlistenDeps: (() => void) | null = null

async function refreshWatcherStatus(): Promise<void> {
  watcherStatus.value = await getWatcherStatus()
}

onMounted(() => {
  // 支持 /settings/:tab 直达；目标平台不存在的页签（Android 的 tools/update）
  // 已被 TAB_KEYS 排除，自动回落到默认页
  if (isSettingsTab(route.params.tab)) {
    activeTab.value = route.params.tab
  }
  // Android 横向页签：进入页面即把当前页签滚到中间
  centerActiveTab()
  // Android 无 notify 目录监听、无 FFmpeg 解码组件，跳过对应轮询与事件订阅
  if (caps.directoryWatcher) {
    void refreshWatcherStatus()
    // 增量同步发生后实时更新状态展示
    unlistenWatcher = subscribeWatcher((payload) => {
      watcherStatus.value = {
        enabled: watcherStatus.value?.enabled ?? true,
        dirs: watcherStatus.value?.dirs ?? [],
        last_event_at: payload.at,
        last_event_desc: payload.desc,
      }
    })
  }
  if (caps.nativeDeps) {
    // 解码组件：进入设置页时检测一次；订阅安装进度事件
    void depsStore.refresh()
    void depsService.onProgress((progress) => depsStore.onProgress(progress)).then((unlisten) => {
      unlistenDeps = unlisten
    })
  }
  // 存储权限已在首次启动时一次性全局授予：这里只读取状态，不触发任何授权弹窗
  void refreshStorageAccess()
  document.addEventListener('visibilitychange', onVisibilityChange)
})

// 浏览器前进/后退或地址栏变化时同步页签
watch(
  () => route.params.tab,
  (tab) => {
    if (isSettingsTab(tab)) {
      activeTab.value = tab
      centerActiveTab()
    }
  },
)

onUnmounted(() => {
  unlistenWatcher?.()
  unlistenDeps?.()
  document.removeEventListener('visibilitychange', onVisibilityChange)
})

/**
 * 存储权限状态（仅 Android）。默认 true：已授予时不渲染任何权限相关 UI，
 * 用户可无中断地使用选目录 / 扫描 / 播放等全部功能。
 *
 * 自动授权引导只在安装后首次启动（或新设备首次加载）发生一次，之后绝不重复弹出。
 * 这里仅在检测到「权限未授予」时显示一条**静态状态 + 用户主动点击的手动入口**，
 * 用于首次引导被拒绝后的恢复，不构成自动弹窗。
 */
const storageGranted = ref(true)

async function refreshStorageAccess(): Promise<void> {
  if (!caps.safLibrary) return
  const info = await getStorageAccessInfo()
  if (info) storageGranted.value = info.readGranted || info.allFilesGranted
}

/** 用户主动打开系统权限设置；从设置返回后由 visibilitychange 自动刷新状态 */
async function openStorageAccess(): Promise<void> {
  try {
    await requestAllFilesAccess()
  } catch (cause) {
    toastStore.error(t('android.library.permissionOpenFailed') + normalizeError(cause).message)
  }
  await refreshStorageAccess()
}

function onVisibilityChange(): void {
  if (document.visibilityState === 'visible') void refreshStorageAccess()
}

/**
 * 主题控件：全应用只有标题栏一枚主题图标与设置页这一个主题控件，
 * 原先「深色 / 浅色」两个选项按钮收敛为单个切换按钮（点击即在两者间切换），
 * 图标随当前主题变化（深色=月亮，浅色=太阳）。
 */
const themeIcon = computed(() => (theme.value === 'dark' ? 'moon' : 'sun'))
const themeLabel = computed(() =>
  theme.value === 'dark' ? t('nav.theme-to-light') : t('nav.theme-to-dark'),
)
const themeToggleLabel = computed(() =>
  theme.value === 'dark' ? t('settings.themeToLight') : t('settings.themeToDark'),
)

const isTauri = computed(() => isTauriRuntime())
const appVersion = computed(() => pkg.version)

/**
 * 把指定页签滚动到横向滚动条的中间。
 * Android 顶部页签条窄于全部页签，如果不主动居中，用户点完靠后的页签后
 * 只能看到它右侧空余区域，还要手动拖动才能点到相邻项。
 */
function scrollTabIntoView(target: EventTarget | null): void {
  if (caps.desktopLayout) return
  if (!(target instanceof HTMLElement)) return
  // 事件回调返回后 currentTarget 会被置空，先固定节点引用
  const node = target
  void nextTick(() => {
    node.scrollIntoView({ block: 'nearest', inline: 'center', behavior: 'smooth' })
  })
}

/** 当前激活页签居中（首次进入 / 路由直达时对齐，不依赖用户点击） */
function centerActiveTab(): void {
  if (caps.desktopLayout) return
  void nextTick(() => {
    document
      .querySelector<HTMLElement>('.settings__nav-item--active')
      ?.scrollIntoView({ block: 'nearest', inline: 'center' })
  })
}

function selectTab(tab: SettingsTab, event?: MouseEvent): void {
  activeTab.value = tab
  // 同步到地址栏，便于直达与分享
  if (route.params.tab !== tab) {
    void router.replace({ name: 'settings-tab', params: { tab } })
  }
  scrollTabIntoView(event?.currentTarget ?? null)
}

/** Android：镜像目录是内部缓存路径，列表里展示原始文件夹名而非内部缓存路径 */
function displayDir(dir: string): string {
  if (!caps.safLibrary) return dir
  const norm = dir.replace(/\\/g, '/')
  // 本地多选目录：镜像路径形如 …/saf/local/<hash>_<原始文件夹名>
  const localMatch = norm.match(/\/saf\/local\/[0-9a-f]{8}_(.+)$/)
  if (localMatch) return localMatch[1]
  // 旧版整盘导入占位
  if (norm.endsWith('/saf/local')) return t('android.library.localStorage')
  return dir.split(/[\\/]/).filter(Boolean).pop() ?? dir
}

const folderPickerOpen = ref(false)

async function addLibraryDir(): Promise<void> {
  // Android 优先调用系统自身的目录选择器（DocumentsUI），交互与系统文件管理器一致。
  // 系统选择器只用来「选哪个目录」：权限来自首次启动的一次性全局授权，不按目录申请，
  // 也不复制（镜像）文件。车机 / 精简 ROM 无 DocumentsUI 或 provider 无法映射真实
  // 路径时自动回退应用内目录浏览器，保证任何设备都能添加目录。
  if (caps.safLibrary) {
    if (await systemPickerAvailable()) {
      libraryStage.value = 'picking'
      try {
        const root = await pickLibraryTree()
        await onFolderPickerConfirm([root.rootPath])
        return
      } catch (cause) {
        if (isPickerCancelled(cause)) return
        if (isSystemPickerUnavailable(cause)) {
          toastStore.info(t('android.library.systemPickerFallback'))
        } else {
          toastStore.error(t('android.library.pickFailed') + normalizeError(cause).message)
          return
        }
      } finally {
        if (libraryStage.value === 'picking') libraryStage.value = 'idle'
      }
    }
    folderPickerOpen.value = true
    return
  }
  const picked = await pickDirectory()
  if (picked) {
    await persistLibraryDir(() => settingsStore.addLibraryDir(picked), t('settings.dirAdded'))
    return
  }
  // 浏览器（或选择器不可用）：降级为手动输入路径
  const input = await dialogStore.prompt({
    title: t('settings.addDirDialogTitle'),
    message: isTauri.value
      ? t('settings.addDirDialogTauriMsg')
      : t('settings.addDirDialogBrowserMsg'),
    placeholder: t('settings.addDirPlaceholder'),
    validate: (value) => {
      const v = value.trim()
      if (!v) return t('settings.pathRequired')
      // Windows 绝对路径需盘符（C:\）或 UNC（\\host\share）；网络共享若写成
      // 172.18.0.21/songs 这类非法形式，扫描时会静默失败，这里提前提示正确写法
      if (!/^[A-Za-z]:\\|\\\\/.test(v)) {
        return t('settings.pathInvalid')
      }
      return null
    },
  })
  if (input === null) return
  const dir = input.trim()
  if (settingsStore.libraryDirs.includes(dir)) {
    toastStore.warning(t('settings.dirExists'))
    return
  }
  await persistLibraryDir(() => settingsStore.addLibraryDir(dir), t('settings.dirAdded'))
}

/** 应用内目录多选确认：把勾选目录的真实路径加入白名单后立即扫描（不复制、不申请授权）。 */
async function onFolderPickerConfirm(dirs: string[]): Promise<void> {
  folderPickerOpen.value = false
  if (!dirs.length) return
  libraryStage.value = 'syncing'
  try {
    const roots = await importLocalDirs(dirs)
    for (const root of roots) {
      if (!settingsStore.libraryDirs.includes(root.rootPath)) {
        await settingsStore.addLibraryDir(root.rootPath)
      }
    }
    toastStore.success(t('android.library.pickedMulti', { count: roots.length }))
  } catch (cause) {
    toastStore.error(t('android.library.pickFailed') + normalizeError(cause).message)
  } finally {
    libraryStage.value = 'idle'
  }
  // 选定后直接扫描，让曲库立即生效
  await scanNow()
}

/**
 * 统一处理曲库目录写入：成功提示，失败给出可定位错误。
 * 原先 store 的持久化失败被静默吞掉，UI 仍提示"已添加"，
 * 导致扫描时才发现"未配置曲库目录"，极具误导性。
 */
async function persistLibraryDir(action: () => Promise<void>, successText: string): Promise<void> {
  try {
    await action()
    toastStore.success(successText)
  } catch (cause) {
    toastStore.error(t('settings.dirSaveFailed') + normalizeError(cause).message)
  }
}

async function removeLibraryDir(dir: string): Promise<void> {
  const confirmed = await dialogStore.confirm({
    title: t('settings.removeDirDialogTitle'),
    message: t('settings.removeDirDialogMessage', { dir: displayDir(dir) }),
    confirmText: t('settings.removeConfirm'),
  })
  if (!confirmed) return
  // Android：同步原生侧的「已选目录清单」，避免下次 syncAll 把该目录重新加回白名单。
  // 存储权限是全局一次授予的，这里**不撤销任何全局权限**，也不删除用户原文件。
  if (caps.safLibrary) {
    const uri = forgetTree(dir)
    if (uri) {
      try {
        await releaseLibraryTree(uri)
      } catch {
        // 目录清单可能已被系统侧清理，继续移除本地白名单即可
      }
    }
  }
  await persistLibraryDir(() => settingsStore.removeLibraryDir(dir), t('settings.dirRemoved'))
}

async function scanNow(): Promise<void> {
  scanning.value = true
  try {
    // Android：先用 SAF 重新同步所有已授权目录（新增/删除的音乐由此进入曲库），
    // 补齐本地白名单后复用既有 library_scan 增量扫描。
    if (caps.safLibrary) {
      libraryStage.value = 'syncing'
      const synced = await syncLibraryTrees()
      const roots = synced.roots.map((root) => root.rootPath)
      // A-03：同步缺失 ≠ 过期——SD 卡未挂载 / 权限瞬时丢失时目录只是暂不可读
      //（原生侧会标记 unreadable 并保留在返回列表里），绝不能当过期删除：
      // 删除会连带清掉白名单与 treeMap，目录恢复后曲目全部消失且无从找回。
      // 目录移除只走用户显式「移除目录」按钮。
      for (const root of roots) {
        if (!settingsStore.libraryDirs.includes(root)) {
          await settingsStore.addLibraryDir(root)
        }
      }
    }
    // 智能扫描：曲目自上次扫描未变更时直接复用曲库 DB（瞬时），否则增量刷新
    libraryStage.value = 'scanning'
    await libraryStore.scan(false)
    if (libraryStore.error) toastStore.error(t('settings.scanFailed') + libraryStore.error)
    else toastStore.success(t('settings.scanDone'))
  } catch (cause) {
    toastStore.error(
      (isSyncInProgressError(cause)
        ? t('android.library.syncInProgress')
        : t('android.library.syncFailed')) + normalizeError(cause).message,
    )
  } finally {
    libraryStage.value = 'idle'
    scanning.value = false
  }
}

/**
 * 取消当前扫描：后端置位取消标志，快扫占位循环与后台补解析随即停止。
 * 已写入的批次保留，剩余文件保持占位，下次扫描或播放时再解析——
 * 网络共享 / 海量小文件场景下用户可主动中止，不必等待自然结束。
 */
async function cancelScanNow(): Promise<void> {
  await libraryStore.cancelScan()
  toastStore.info(t('settings.scanCancelRequested'))
}

async function clearLyricsCache(): Promise<void> {
  await lyricsService.clearCache()
  toastStore.success(t('settings.lyricsCacheCleared'))
}

// ---- 应用更新（Tauri Updater，委托给 updater store）----------------
const updaterStore = useUpdaterStore()

// ---- 解码组件（第三方可选依赖）--------------------------------------
const depsStore = useDepsStore()

/** 解码组件状态（null = 尚未检测） */
const depsStatus = computed(() => depsStore.status)
/** 是否正在检测 */
const depsChecking = computed(() => depsStore.checking)
/** 是否正在安装 */
const depsInstalling = computed(() => depsStore.installing)
/** 当前阶段 */
const depsPhase = computed(() => depsStore.phase)
/** 状态摘要 */
const depsSummary = computed(() => depsStore.summary())
/** 工具展示名 */
const depsToolLabel = (name: string): string => depsStore.toolLabel(name)
/** 工具用途 */
const depsToolPurpose = (name: string): string => depsStore.toolPurpose(name)
/** 来源说明 */
const depsSourceLabel = (source: string): string => depsStore.sourceLabel(source)

/** 下载百分比（总大小未知时为 null → 不定进度条） */
const depsPercent = computed<number | null>(() => {
  const p = depsStore.progress
  if (!p || !p.total || p.total <= 0) return null
  return Math.min(100, Math.round((p.downloaded / p.total) * 100))
})

/** 阶段提示文案 */
const depsProgressHint = computed(() => {
  if (depsPhase.value === 'error') return depsStore.error || t('settings.depsInstallFailed')
  if (depsStore.progress?.message) return depsStore.progress.message
  return t('settings.depsPreparing')
})

/** 重新检测 */
async function depsRefresh(): Promise<void> {
  await depsStore.refresh()
}

/** 安装 / 更新解码组件 */
async function depsInstall(): Promise<void> {
  await depsStore.install()
}

/** 从本地 zip 安装依赖包（用户自行下载后选择） */
async function depsInstallLocal(): Promise<void> {
  const picked = await pickDepsPackage()
  if (!picked) return
  await depsStore.installLocal(picked)
}

/** 打开公共依赖目录 */
async function depsOpenFolder(): Promise<void> {
  await depsStore.openFolder()
}

/** 卸载解码组件 */
async function depsRemove(): Promise<void> {
  await depsStore.remove()
}

// 与模板兼容的状态别名（模板变量名保持不变，零改动）
const updateStatus = computed(() => {
  if (!updaterStore.available) return 'unsupported'
  switch (updaterStore.phase) {
    case 'checking':
      return 'checking'
    case 'available':
      return 'available'
    case 'downloading':
      return 'downloading'
    case 'installing':
      return 'downloading'
    case 'error':
      return 'error'
    default:
      return updaterStore.update ? 'available' : 'up-to-date'
  }
})

const availableUpdate = computed(() => updaterStore.update)
const updateError = computed(() => updaterStore.error)
const updateProgress = computed(() => updaterStore.progress)

/** 下载百分比（服务端未返回总大小时为 null，只显示已下载量） */
const updatePercent = computed<number | null>(() => {
  const { downloaded, total } = updateProgress.value
  if (!total || total <= 0) return null
  return Math.min(100, Math.round((downloaded / total) * 100))
})

/** 已下载/总大小文本（MB） */
const updateSizeText = computed(() => {
  const toMb = (bytes: number): string => (bytes / 1024 / 1024).toFixed(1)
  const { downloaded, total } = updateProgress.value
  return total
    ? `${toMb(downloaded)} / ${toMb(total)} MB`
    : `${toMb(downloaded)} MB`
})

async function checkUpdates(): Promise<void> {
  await updaterStore.manualCheck()
}

async function installUpdate(): Promise<void> {
  await updaterStore.confirmInstall()
}

/**
 * 打开 TPlayer 官网（用系统默认浏览器）。
 *
 * 走后端命令而非 <a href>：Tauri v2 会拦截 WebView 内的外部导航，
 * 由后端调系统默认浏览器打开才可靠（见 src-tauri/src/website.rs）。
 */
async function openOfficialSite(): Promise<void> {
  try {
    await appService.openWebsite()
  } catch (cause) {
    // Android 插件返回稳定机器码（如 NO_BROWSER_AVAILABLE），走 errors.* 本地化；
    // 未登记的码保留原文以便排查。桌面既有错误文案由 normalizeError 原样带出。
    const raw = normalizeError(cause).message
    toastStore.error(t('settings.openOfficialFailed') + (localizeStableCode(raw) ?? raw))
  }
}

/** 手动下载入口（自动更新失败时的回退）：官网下载页 / 夸克网盘 / 百度网盘 */
async function openManualDownload(target: 'site' | 'quark' | 'baidu'): Promise<void> {
  try {
    await updaterStore.openManualDownload(target)
  } catch (cause) {
    const raw = normalizeError(cause).message
    toastStore.error(t('settings.openOfficialFailed') + (localizeStableCode(raw) ?? raw))
  }
}

async function resetSettings(): Promise<void> {
  const confirmed = await dialogStore.confirm({
    title: t('settings.resetConfirm'),
    message: t('settings.resetDesc'),
    confirmText: t('settings.resetConfirmText'),
    danger: true,
  })
  if (!confirmed) return
  await settingsStore.reset()
  toastStore.success(t('settings.resetDone'))
}

/** 复制版本信息（应用名 + 版本 + 运行环境）到剪贴板 */
async function copyVersionInfo(): Promise<void> {
  const text = `TPlayer v${appVersion} · ${isTauri ? t('settings.runtimeTauri') : t('settings.runtimeBrowser')}`
  try {
    await navigator.clipboard.writeText(text)
    toastStore.success(t('settings.versionCopied'))
  } catch {
    toastStore.error(t('settings.copyFailed'))
  }
}
</script>

<template>
  <section class="settings" :class="{ 'settings--mobile': !caps.desktopLayout }">
    <!-- 桌面：左侧分组页签；Android：顶部横向可滚动页签（Material 风格单栏） -->
    <nav class="settings__nav" :aria-label="t('settings.navLabel')">
      <template v-for="group in visibleTabGroups" :key="group.key">
        <p class="settings__nav-group">{{ t(group.labelKey) }}</p>
        <button
          v-for="tab in group.tabs"
          :key="tab.key"
          type="button"
          class="settings__nav-item"
          :class="{ 'settings__nav-item--active': activeTab === tab.key }"
          @click="selectTab(tab.key, $event)"
        >
          <Icon :name="tab.icon" :size="17" />
          {{ t(tab.labelKey) }}
        </button>
      </template>
    </nav>

    <!-- 右侧内容 -->
    <div class="settings__content">
      <!-- 外观：语言 / 主题 / 氛围 -->
      <div v-if="activeTab === 'appearance'" class="panel">
        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.language') }}</h2>
          <p class="setting-card__desc">{{ t('settings.languageDesc') }}</p>
          <div class="setting-row setting-row--end">
            <select class="lang-select" :value="currentLocale" @change="onLocaleChange">
              <option v-for="loc in availableLocales" :key="loc.code" :value="loc.code">
                {{ loc.nativeName }}
              </option>
            </select>
          </div>
        </section>

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.theme') }}</h2>
          <p class="setting-card__desc">{{ t('settings.themeDesc') }}</p>
          <div class="theme-options">
            <button
              type="button"
              class="theme-option theme-option--active"
              :aria-label="themeToggleLabel"
              :title="themeToggleLabel"
              @click="toggleTheme()"
            >
              <Icon :name="themeIcon" :size="20" />
              <span>{{ themeLabel }}</span>
              <span class="theme-option__hint">{{ themeToggleLabel }}</span>
            </button>
          </div>
        </section>

        <!-- 界面主题（经典 / 琥珀金 / 多主题） -->
        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.uiTheme') }}</h2>
          <p class="setting-card__desc">{{ t('settings.uiThemeDesc') }}</p>
          <div class="theme-options">
            <button
              v-for="opt in UI_THEME_OPTIONS"
              :key="opt.id"
              type="button"
              class="theme-option"
              :class="{ 'theme-option--active': uiThemeStore.active === opt.id }"
              @click="uiThemeStore.setTheme(opt.id)"
            >
              <span>{{ t(opt.labelKey) }}</span>
            </button>
          </div>
        </section>

        <!-- 多主题配色（4 套） -->
        <section v-if="uiThemeStore.active === 'penpot'" class="setting-card">
          <h2 class="setting-card__title">{{ t('lab.penpotUi.brandTitle') }}</h2>
          <p class="setting-card__desc">{{ t('lab.penpotUi.brandDesc') }}</p>
          <div class="theme-options">
            <button
              v-for="b in PENPOT_BRANDS"
              :key="b.id"
              type="button"
              class="theme-option"
              :class="{ 'theme-option--active': penpotBrand === b.id }"
              @click="setPenpotBrand(b.id); penpotBrand = b.id"
            >
              <span :style="{ display:'inline-block', width:'12px', height:'12px', borderRadius:'50%', background: b.swatch, marginRight:'6px' }"></span>
              <span>{{ t(b.nameKey) }}</span>
            </button>
          </div>
        </section>

        <!-- 统一皮肤管理系统：皮肤包 / 皮肤设计 / 配色 / 壁纸（仅 Windows） -->
        <section v-if="isWindows()" class="setting-card">
          <h2 class="setting-card__title">{{ t('skins.title') }}</h2>
          <SkinManagementView />
        </section>

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.coverAccent') }}</h2>
          <p class="setting-card__desc">{{ t('settings.coverAccentDesc') }}</p>
          <div class="setting-row setting-row--end">
            <input
              type="checkbox"
              class="switch"
              :checked="isCoverAccentEnabled"
              @change="setCoverAccent(($event.target as HTMLInputElement).checked)"
            />
          </div>
        </section>

        <!-- 窗口关闭行为：托盘存在即可用，故桌面端统一展示（原先仅 Windows） -->
        <section v-if="PLATFORM_CAPS.desktopLayout" class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.windowCloseTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.windowCloseDesc') }}</p>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.quitOnClose') }}</span>
              <span class="setting-row__hint">{{ t('settings.quitOnCloseHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.quitOnClose"
              @change="settingsStore.setQuitOnClose(($event.target as HTMLInputElement).checked)"
            />
          </label>
        </section>
      </div>

      <!-- 歌词 + 在线服务 -->
      <div v-else-if="activeTab === 'lyrics'" class="panel">
        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.lyricsTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.lyricsDesc1') }}</p>
          <p class="setting-card__desc">{{ t('settings.lyricsDesc2') }}</p>

          <p class="setting-card__desc">{{ t('settings.onlineDesc') }}</p>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.onlineEnable') }}</span>
              <span class="setting-row__hint">{{ t('settings.onlineEnableHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.online.enabled"
              @change="settingsStore.setOnlineEnabled(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <label class="setting-row" :class="{ 'setting-row--disabled': !settingsStore.online.enabled }">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.allowUpload') }}</span>
              <span class="setting-row__hint">{{ t('settings.allowUploadHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.online.allowLibraryUpload"
              :disabled="!settingsStore.online.enabled"
              @change="settingsStore.setAllowLibraryUpload(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <div class="setting-row setting-row--column" :class="{ 'setting-row--disabled': !settingsStore.online.enabled }">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.lyricSources') }}</span>
              <span class="setting-row__hint">{{ t('settings.lyricSourcesHint') }}</span>
            </span>
            <div class="check-group">
              <label
                v-for="src in lyricSourceOptions"
                :key="src.value"
                class="check"
              >
                <input
                  type="checkbox"
                  :checked="settingsStore.online.lyricsProviders?.includes(src.value)"
                  :disabled="!settingsStore.online.enabled"
                  @change="
                    settingsStore.toggleLyricProvider(
                      src.value,
                      ($event.target as HTMLInputElement).checked,
                    )
                  "
                />
                <span>{{ src.label }}</span>
              </label>
            </div>
          </div>

          <div class="panel__actions">
            <BaseButton variant="subtle" size="sm" @click="clearLyricsCache">
              <Icon name="trash-2" :size="15" />
              {{ t('settings.clearLyricsCache') }}
            </BaseButton>
          </div>
        </section>
      </div>

      <!-- 播放：交叉淡化 / 音量归一化 -->
      <div v-else-if="activeTab === 'playback'" class="panel">
        <!-- Android：替代原「工具 → 第三方解码包」的内置无损解码能力说明 -->
        <section v-if="caps.safLibrary" class="setting-card">
          <h2 class="setting-card__title">{{ t('android.decode.title') }}</h2>
          <p class="setting-card__desc">{{ t('android.decode.desc') }}</p>
          <div class="decode-formats">
            <span v-for="fmt in builtinDecodeFormats" :key="fmt" class="decode-formats__chip">
              {{ fmt }}
            </span>
          </div>
        </section>

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.dspTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.dspDesc') }}</p>
          <div class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.dspOpenTitle') }}</span>
              <span class="setting-row__hint">{{ t('settings.dspOpenHint') }}</span>
            </span>
            <BaseButton size="sm" variant="subtle" @click="eqPanelOpen = true">
              {{ t('settings.dspOpenButton') }}
            </BaseButton>
          </div>
        </section>

        <section v-if="canSelectOutputDevice" class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.outputDeviceTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.outputDeviceDesc') }}</p>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.outputDeviceLabel') }}</span>
              <span class="setting-row__hint">{{ t('settings.outputDeviceHint') }}</span>
            </span>
            <select
              class="select"
              :value="settingsStore.outputDevice ?? ''"
              :disabled="audioDevicesLoading"
              @change="onOutputDeviceChange"
            >
              <option value="">{{ t('settings.outputDeviceDefault') }}</option>
              <option v-for="device in audioDevices" :key="device.name" :value="device.name">
                {{ device.name }}{{ device.isDefault ? ` · ${t('settings.outputDeviceSystemDefault')}` : '' }}
              </option>
            </select>
          </label>
        </section>

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.crossfadeTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.crossfadeDesc') }}</p>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.crossfadeEnable') }}</span>
              <span class="setting-row__hint">{{ t('settings.crossfadeEnableHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.crossfade.enabled"
              @change="settingsStore.setCrossfadeEnabled(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.gaplessAuto') }}</span>
              <span class="setting-row__hint">{{ t('settings.gaplessAutoHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.gaplessAuto"
              @change="settingsStore.setGaplessAuto(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <label v-if="isAndroid()" class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.keepScreenOn') }}</span>
              <span class="setting-row__hint">{{ t('settings.keepScreenOnHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.keepScreenOn"
              @change="settingsStore.setKeepScreenOn(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <div
            class="setting-row setting-row--column"
            :class="{ 'setting-row--disabled': !settingsStore.crossfade.enabled }"
          >
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.crossfadeDuration') }}</span>
              <span class="setting-row__hint">{{ t('settings.crossfadeDurationHint') }}</span>
            </span>
            <input
              type="range"
              class="range"
              min="0"
              max="3000"
              step="100"
              :value="settingsStore.crossfade.duration_ms"
              :disabled="!settingsStore.crossfade.enabled"
              @input="
                settingsStore.setCrossfadeDuration(
                  Number(($event.target as HTMLInputElement).value),
                )
              "
            />
            <span class="setting-row__value u-tabular">
              {{ (settingsStore.crossfade.duration_ms / 1000).toFixed(1) }}s
            </span>
          </div>
          <div
            class="setting-row setting-row--column"
            :class="{ 'setting-row--disabled': !settingsStore.crossfade.enabled }"
          >
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.crossfadeCurve') }}</span>
              <span class="setting-row__hint">{{ t('settings.crossfadeCurveHint') }}</span>
            </span>
            <select
              class="select"
              :value="settingsStore.crossfade.curve"
              :disabled="!settingsStore.crossfade.enabled"
              @change="onCrossfadeCurveChange"
            >
              <option
                v-for="option in crossfadeCurveOptions"
                :key="option.value"
                :value="option.value"
              >
                {{ t(option.labelKey) }}
              </option>
            </select>
          </div>
        </section>

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.normalizeTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.normalizeDesc') }}</p>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.normalizeEnable') }}</span>
              <span class="setting-row__hint">{{ t('settings.normalizeEnableHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.replaygain.enabled"
              @change="settingsStore.setReplaygainEnabled(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.normalizeTarget') }}</span>
              <span class="setting-row__hint">{{
                t('settings.normalizeTargetHint', { lufs: settingsStore.replaygain.targetLufs })
              }}</span>
            </span>
            <input
              type="range"
              min="-24"
              max="-8"
              step="1"
              :value="settingsStore.replaygain.targetLufs"
              @input="settingsStore.setReplaygainTarget(Number(($event.target as HTMLInputElement).value))"
            />
          </label>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.normalizeMode') }}</span>
              <span class="setting-row__hint">{{ t('settings.normalizeModeHint') }}</span>
            </span>
            <select
              class="select"
              :value="settingsStore.replaygain.mode"
              @change="settingsStore.setReplaygainMode(($event.target as HTMLSelectElement).value as 'track' | 'album')"
            >
              <option value="track">{{ t('settings.normalizeModeTrack') }}</option>
              <option value="album">{{ t('settings.normalizeModeAlbum') }}</option>
            </select>
          </label>
        </section>

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('chain.settingsTitle') }}</h2>
          <p class="setting-card__desc">{{ t('chain.settingsDesc') }}</p>
          <SignalChainPanel compact />
        </section>

        <!-- 悬浮歌词（从实验室毕业；桌面独立窗 / 任务栏 / Android 原生浮层） -->
        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('lab.feature.floatingLyrics.name') }}</h2>
          <p class="setting-card__desc">
            {{ t(caps.floatingLyricsWindow ? 'lab.floatingLyrics.desc' : 'lab.floatingLyrics.mobileDesc') }}
          </p>
          <div class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('lab.floatingLyrics.show') }}</span>
              <span class="setting-row__hint">{{ t('lab.floatingLyrics.features') }}</span>
            </span>
            <BaseButton
              size="sm"
              variant="subtle"
              @click="floatingLyrics.toggleVisible()"
            >
              {{ floatingLyrics.isOpen.value ? t('lab.floatingLyrics.hide') : t('lab.floatingLyrics.show') }}
            </BaseButton>
          </div>
          <div v-if="floatingLyrics.taskbarAvailable" class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('taskbarLyrics.title') }}</span>
              <span class="setting-row__hint">{{ t('taskbarLyrics.desc') }}</span>
            </span>
            <BaseButton size="sm" variant="subtle" @click="floatingLyrics.toggleTaskbar()">
              {{ floatingLyrics.taskbarOpen.value ? t('taskbarLyrics.hide') : t('taskbarLyrics.show') }}
            </BaseButton>
          </div>

          <template v-if="caps.nativeFloatingLyrics">
            <p class="setting-card__desc">{{ t('lab.floatingLyrics.androidDesc') }}</p>
            <div v-if="!overlayPermission" class="storage-access" role="status">
              <p class="storage-access__title">{{ t('lab.floatingLyrics.permissionNeeded') }}</p>
              <BaseButton size="sm" variant="subtle" @click="requestOverlayPermission">
                {{ t('lab.floatingLyrics.grantPermission') }}
              </BaseButton>
            </div>
          </template>

          <div v-if="showOverlayStyleSettings" class="fl-settings">
            <label class="setting-row">
              <span class="setting-row__label">{{ t('lab.floating.fontSize') }}</span>
              <input v-model.number="flSettings.fontSize" type="range" min="12" max="48" step="1" />
              <span class="setting-row__value u-tabular">{{ flSettings.fontSize }}px</span>
            </label>
            <label class="setting-row">
              <span class="setting-row__label">{{ t('lab.floating.color') }}</span>
              <input v-model="flSettings.textColor" type="color" />
            </label>
          </div>
        </section>

        <!-- 模块化工作台：已移入实验室 -->

        <section v-if="caps.globalShortcuts" class="setting-card">
          <h2 class="setting-card__title">{{ t('shortcuts.title') }}</h2>
          <p class="setting-card__desc">{{ t('shortcuts.desc') }}</p>
          <p class="setting-card__desc">{{ t('shortcuts.captureHint') }}</p>
          <!-- L-05：Wayland 会话无系统级全局按键抓取，系统级三项置灰并说明 -->
          <p v-if="!caps.systemShortcuts" class="setting-card__desc">
            {{ t('shortcuts.systemUnavailable') }}
          </p>
          <div class="shortcut-grid">
            <div v-for="entry in CUSTOMIZABLE_SHORTCUTS" :key="entry.action" class="shortcut-row">
              <span class="shortcut-row__label">{{ t(entry.labelKey) }}</span>
              <button
                type="button"
                class="shortcut-row__key"
                :class="{ 'shortcut-row__key--listening': listeningAction === entry.action }"
                @click="beginCapture(entry.action)"
              >
                {{ listeningAction === entry.action ? t('shortcuts.listening') : shortcutLabel(entry.action) }}
              </button>
            </div>
          </div>
          <div class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('shortcuts.reset') }}</span>
              <span class="setting-row__hint">{{ t('shortcuts.resetHint') }}</span>
            </span>
            <BaseButton size="sm" variant="subtle" @click="resetShortcuts">
              {{ t('shortcuts.reset') }}
            </BaseButton>
          </div>
        </section>

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.audioQualityBadgeTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.audioQualityBadgeDesc') }}</p>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.audioQualityBadgeEnable') }}</span>
              <span class="setting-row__hint">{{ t('settings.audioQualityBadgeEnableHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.showAudioQuality"
              @change="settingsStore.setShowAudioQuality(($event.target as HTMLInputElement).checked)"
            />
          </label>
        </section>
      </div>

      <!-- 媒体库：曲库目录 / 启动行为 / 目录自动监控 -->
      <div v-else-if="activeTab === 'library'" class="panel">
        <section class="setting-card">
          <h2 class="setting-card__title">
            {{ caps.safLibrary ? t('android.library.dirTitle') : t('settings.dirTitle') }}
          </h2>
          <p class="setting-card__desc">
            {{ caps.safLibrary ? t('android.library.dirDesc') : t('settings.dirDesc') }}
          </p>
          <!-- 权限已授予时整块不渲染（无中断）；未授予时仅为静态状态 + 用户主动入口 -->
          <div v-if="caps.safLibrary && !storageGranted" class="storage-access" role="status">
            <p class="storage-access__hint">{{ t('android.library.permissionMissing') }}</p>
            <BaseButton variant="subtle" size="sm" @click="openStorageAccess">
              {{ t('android.library.permissionAction') }}
            </BaseButton>
          </div>
          <ul v-if="settingsStore.libraryDirs.length > 0" class="dir-list">
            <li v-for="dir in settingsStore.libraryDirs" :key="dir" class="dir-list__item">
              <Icon name="folder" :size="17" />
              <span class="dir-list__path" :title="dir">{{ displayDir(dir) }}</span>
              <button
                type="button"
                class="dir-list__remove"
                :aria-label="t('settings.removeDir')"
                :title="t('settings.removeDir')"
                @click="removeLibraryDir(dir)"
              >
                <Icon name="trash-2" :size="15" />
              </button>
            </li>
          </ul>
          <p v-else class="panel__empty">{{ t('settings.noDir') }}</p>
          <div class="panel__actions">
            <BaseButton
              variant="primary"
              size="sm"
              :disabled="libraryStage !== 'idle'"
              @click="addLibraryDir"
            >
              <Icon name="folder-plus" :size="15" />
              {{ caps.safLibrary ? t('android.library.pickTree') : t('settings.addDir') }}
            </BaseButton>
            <BaseButton variant="subtle" size="sm" :disabled="scanning" @click="scanNow">
              <Icon name="refresh" :size="15" />
              {{ stageLabel || (scanning ? t('settings.scanning') : t('settings.scanNow')) }}
            </BaseButton>
            <BaseButton
              v-if="scanning"
              variant="subtle"
              size="sm"
              :title="t('settings.stopScan')"
              @click="cancelScanNow"
            >
              <Icon name="close" :size="15" />
              {{ t('settings.cancelScan') }}
            </BaseButton>
          </div>

          <!-- 长任务阶段与进度。SAF 同步无逐文件进度，用不确定进度条 + 阶段文案；
               进入 Rust 扫描阶段后展示 library://scan-progress 的真实计数。
               role="status" + aria-live 保证读屏也能感知当前状态，避免「黑屏/无响应」错觉。 -->
          <div
            v-if="libraryStage !== 'idle'"
            class="library-progress"
            role="status"
            aria-live="polite"
          >
            <div class="library-progress__bar" aria-hidden="true"><span></span></div>
            <p class="library-progress__label">{{ stageLabel }}</p>
            <p v-if="scanProgressLabel" class="library-progress__count u-tabular">
              {{ scanProgressLabel }}
            </p>
            <p v-else-if="libraryStage === 'syncing' || libraryStage === 'picking'" class="library-progress__hint">
              {{ t('android.library.syncingHint') }}
            </p>
          </div>
        </section>

        <AndroidFolderPicker
          v-if="caps.safLibrary"
          :open="folderPickerOpen"
          @confirm="onFolderPickerConfirm"
          @cancel="folderPickerOpen = false"
        />

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.startupTitle') }}</h2>
          <label class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.scanOnStartup') }}</span>
              <span class="setting-row__hint">{{ t('settings.scanOnStartupHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.scanOnStartup"
              @change="settingsStore.setScanOnStartup(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <label v-if="caps.directoryWatcher" class="setting-row">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.watchEnable') }}</span>
              <span class="setting-row__hint">{{ t('settings.watchEnableHint') }}</span>
            </span>
            <input
              type="checkbox"
              class="switch"
              :checked="settingsStore.watch.enabled"
              @change="settingsStore.setWatchEnabled(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <div v-if="caps.directoryWatcher && isTauri && watcherStatus" class="setting-row setting-row--static">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.watchStatus') }}</span>
              <span class="setting-row__hint">
                {{
                  watcherStatus.dirs.length > 0
                    ? t('settings.watchStatusDirs', { count: watcherStatus.dirs.length })
                    : t('settings.watchStatusNone')
                }}
                <template v-if="watcherStatus.last_event_desc">
                  {{ t('settings.watchLast', { desc: watcherStatus.last_event_desc ?? '', time: watcherStatus.last_event_at ?? '' }) }}
                </template>
              </span>
            </span>
          </div>
          <div v-if="caps.directoryWatcher && isTauri && !watcherStatus" class="setting-row setting-row--static">
            <span class="setting-row__text">
              <span class="setting-row__label">{{ t('settings.watchStatus') }}</span>
              <span class="setting-row__hint">{{ t('settings.watchUnavailable') }}</span>
            </span>
          </div>
        </section>
      </div>

      <!-- 收听报告（服务与工具组） -->
      <div v-else-if="activeTab === 'report'" class="panel">
        <StatsView embedded />
      </div>

      <!-- 工具：仅桌面。Android 已移除音频转码与第三方解码包，无损格式由内置解码器直接播放 -->
      <div v-else-if="activeTab === 'tools' && caps.audioConverter" class="settings__tools">
        <ConverterView />

        <!-- 解码组件（第三方可选依赖）：仅桌面提供安装体系 -->
        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.depsTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.depsDesc') }}</p>

          <!-- 状态摘要 -->
          <div class="deps__summary" :class="{ 'deps__summary--warn': depsStatus && !depsStatus.ok }">
            <Icon
              :name="depsStatus && depsStatus.ok ? 'check' : 'info'"
              :size="15"
            />
            <span>{{ depsSummary }}</span>
          </div>

          <!-- 各工具明细 -->
          <ul v-if="depsStatus" class="deps__list">
            <li v-for="tool in depsStatus.tools" :key="tool.name" class="deps__item">
              <Icon
                :name="tool.installed ? 'check' : 'minus'"
                :size="14"
                :class="tool.installed ? 'deps__ok' : 'deps__miss'"
              />
              <span class="deps__name">{{ depsToolLabel(tool.name) }}</span>
              <span class="deps__purpose">{{ depsToolPurpose(tool.name) }}</span>
              <span class="deps__source">
                {{ tool.installed ? depsSourceLabel(tool.source) : t('settings.notInstalled') }}
              </span>
            </li>
          </ul>

          <!-- 安装进度 -->
          <div v-if="depsInstalling || depsPhase === 'error'" class="deps__progress">
            <div class="deps__hint" :class="{ 'deps__hint--error': depsPhase === 'error' }">
              <Icon :name="depsPhase === 'error' ? 'info' : 'loader'" :size="15" :spin="depsPhase !== 'error'" />
              <span>{{ depsProgressHint }}</span>
            </div>
            <div v-if="depsPhase !== 'error'" class="update__progress">
              <div class="update__progress-bar">
                <div
                  class="update__progress-fill"
                  :style="{ width: depsPercent === null ? '100%' : `${depsPercent}%` }"
                  :class="{ 'update__progress-fill--indeterminate': depsPercent === null }"
                />
              </div>
            </div>
          </div>

          <p class="deps__dir">
            {{ t('settings.depsDir') }}<code>{{ depsStatus?.depsDir ?? '—' }}</code>
          </p>

          <div class="panel__actions">
            <BaseButton
              variant="primary"
              size="sm"
              :disabled="depsInstalling"
              @click="depsInstall"
            >
              <Icon name="download" :size="15" />
              {{ depsStatus?.installedPack ? t('settings.depsUpdate') : t('settings.depsInstall') }}
            </BaseButton>
            <BaseButton variant="subtle" size="sm" :disabled="depsChecking" @click="depsRefresh">
              <Icon name="refresh" :size="15" />
              {{ t('settings.depsRecheck') }}
            </BaseButton>
            <BaseButton variant="subtle" size="sm" :disabled="depsInstalling" @click="depsInstallLocal">
              <Icon name="folder" :size="15" />
              {{ t('settings.depsInstallLocal') }}
            </BaseButton>
            <BaseButton variant="subtle" size="sm" @click="depsOpenFolder">
              <Icon name="folder" :size="15" />
              {{ t('settings.depsOpenFolder') }}
            </BaseButton>
            <BaseButton
              v-if="depsStatus?.installedPack"
              variant="ghost"
              size="sm"
              :disabled="depsInstalling"
              @click="depsRemove"
            >
              {{ t('settings.depsUninstall') }}
            </BaseButton>
          </div>
        </section>
      </div>

      <!-- 实验室：实验功能开关（默认关闭、与现有功能隔离，可上线 / 废除） -->
      <div v-else-if="activeTab === 'lab'" class="panel">
        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.lab') }}</h2>
          <LabView />
        </section>
      </div>

      <!-- 更新 -->
      <div v-else-if="activeTab === 'update' && caps.updater" class="panel">
        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.updateTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.updateDesc', { version: appVersion }) }}</p>

          <!-- 未检查 / 检查中 / 已是最新 / 失败 / 浏览器环境 -->
          <div v-if="updateStatus !== 'available' && updateStatus !== 'downloading'" class="update">
            <div v-if="updateStatus === 'checking'" class="update__hint">
              <Icon name="loader" :size="15" spin />
              {{ t('settings.checking') }}
            </div>
            <div v-else-if="updateStatus === 'up-to-date'" class="update__hint update__hint--ok">
              <Icon name="check" :size="15" />
              {{ t('settings.upToDate') }}
            </div>
            <div v-else-if="updateStatus === 'error'" class="update__hint update__hint--error">
              <Icon name="info" :size="15" />
              {{ updateError ? t('settings.checkFailedWith', { error: updateError }) : t('settings.checkFailed') }}
              <span class="update__fallback">{{ t('settings.manualDownloadHint') }}</span>
            </div>
            <div v-else-if="updateStatus === 'unsupported'" class="update__hint">
              <Icon name="info" :size="15" />
              {{ t('settings.unsupported') }}
            </div>

            <div class="panel__actions">
              <BaseButton
                variant="primary"
                size="sm"
                :disabled="updateStatus === 'checking'"
                @click="checkUpdates"
              >
                <Icon name="refresh" :size="15" />
                {{ updateStatus === 'error' ? t('settings.retry') : t('settings.checkUpdate') }}
              </BaseButton>
            </div>
          </div>

          <!-- 发现新版本 -->
          <div v-else-if="updateStatus === 'available' && availableUpdate" class="update">
            <div class="update__card">
              <div class="update__version">
                {{ t('settings.newVersion', { version: availableUpdate.version }) }}
                <span class="update__date">{{ availableUpdate.date }}</span>
              </div>
              <pre v-if="availableUpdate.body" class="update__notes">{{ availableUpdate.body }}</pre>
            </div>
            <div class="panel__actions">
              <BaseButton variant="primary" size="sm" @click="installUpdate">
                <Icon name="download" :size="15" />
                {{ t('settings.downloadInstall') }}
              </BaseButton>
            </div>
          </div>

          <!-- 下载安装中 -->
          <div v-else class="update">
            <div class="update__hint">
              <Icon name="loader" :size="15" spin />
              {{ t('settings.downloading') }}
            </div>
            <div class="update__progress">
              <div class="update__progress-bar">
                <div
                  class="update__progress-fill"
                  :style="{ width: updatePercent === null ? '100%' : `${updatePercent}%` }"
                  :class="{ 'update__progress-fill--indeterminate': updatePercent === null }"
                />
              </div>
              <div class="update__progress-meta u-tabular">
                <span>{{ updatePercent === null ? t('settings.downloadProgress') : `${updatePercent}%` }}</span>
                <span>{{ updateSizeText }}</span>
              </div>
            </div>
            <p class="setting-card__desc">{{ t('settings.installNote') }}</p>
          </div>

          <!-- 手动下载入口：自动更新不可用时，从官网或网盘获取安装包 -->
          <div class="update__manual">
            <p class="setting-card__desc">{{ t('settings.manualDownloadTitle') }}</p>
            <div class="panel__actions">
              <BaseButton variant="subtle" size="sm" @click="openManualDownload('site')">
                <Icon name="external-link" :size="15" />
                {{ t('settings.manualDownloadSite') }}
              </BaseButton>
              <BaseButton variant="subtle" size="sm" @click="openManualDownload('quark')">
                <Icon name="external-link" :size="15" />
                {{ t('settings.manualDownloadQuark') }}
              </BaseButton>
              <BaseButton variant="subtle" size="sm" @click="openManualDownload('baidu')">
                <Icon name="external-link" :size="15" />
                {{ t('settings.manualDownloadBaidu') }}
              </BaseButton>
            </div>
          </div>
        </section>
      </div>

      <!-- 关于 -->
      <div v-else class="panel">
        <section class="setting-card">
          <h2 class="setting-card__title">TPlayer</h2>
          <p class="about__tagline">{{ t('settings.aboutTagline') }}</p>

          <p class="about__intro">{{ t('settings.aboutIntro') }}</p>

          <h3 class="about__heading">{{ t('settings.aboutFeatures') }}</h3>
          <ul class="about__list">
            <li>
              <strong>{{ t('settings.featFormatTitle') }}</strong>{{ t('common.colon') }}{{ t('settings.featFormatDesc') }}
            </li>
            <li>
              <strong>{{ t('settings.featPlaybackTitle') }}</strong>{{ t('common.colon') }}{{ t('settings.featPlaybackDesc') }}
            </li>
            <li>
              <strong>{{ t('settings.featLibraryTitle') }}</strong>{{ t('common.colon') }}{{ t('settings.featLibraryDesc') }}
            </li>
            <li>
              <strong>{{ t('settings.featLyricsTitle') }}</strong>{{ t('common.colon') }}{{ t('settings.featLyricsDesc') }}
            </li>
            <li>
              <strong>{{ t('settings.featHistoryTitle') }}</strong>{{ t('common.colon') }}{{ t('settings.featHistoryDesc') }}
            </li>
            <li>
              <strong>{{ t('settings.featPerfTitle') }}</strong>{{ t('common.colon') }}{{ t('settings.featPerfDesc') }}
            </li>
            <li v-if="caps.updater">
              <strong>{{ t('settings.featUpdateTitle') }}</strong>{{ t('common.colon') }}{{ t('settings.featUpdateDesc') }}
            </li>
            <li>
              <strong>{{ t('settings.featLabTitle') }}</strong>{{ t('common.colon') }}{{ t('settings.featLabDesc') }}
            </li>
          </ul>

        </section>

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.aboutPrivacy') }}</h2>
          <p class="about__intro">{{ t('settings.aboutPrivacyText') }}</p>
        </section>

        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.aboutThanks') }}</h2>
          <p class="about__intro">{{ t('settings.aboutThanksText1') }}</p>
          <p class="about__intro">{{ t('settings.aboutThanksText2') }}</p>
        </section>

        <!-- 资源与操作：官网 / 复制版本信息；检查更新统一在「更新」页 -->
        <section class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.resourcesTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.resourcesDesc') }}</p>
          <div class="panel__actions">
            <BaseButton variant="subtle" size="sm" @click="openOfficialSite">
              <Icon name="external-link" :size="15" />
              {{ t('settings.openOfficial') }}
            </BaseButton>
            <BaseButton variant="subtle" size="sm" @click="copyVersionInfo">
              <Icon name="copy" :size="15" />
              {{ t('settings.copyInfo') }}
            </BaseButton>
          </div>
        </section>

        <!-- 键盘快捷键（当前已接线的布局快捷键）：Android 无物理键盘，隐藏 -->
        <section v-if="caps.globalShortcuts" class="setting-card">
          <h2 class="setting-card__title">{{ t('settings.shortcutsTitle') }}</h2>
          <p class="setting-card__desc">{{ t('settings.shortcutsDesc') }}</p>
          <dl class="about__shortcuts">
            <div class="about__row">
              <dt><kbd>Ctrl</kbd><kbd>B</kbd></dt>
              <dd>{{ t('settings.shortcutSidebar') }}</dd>
            </div>
            <div class="about__row">
              <dt><kbd>Ctrl</kbd><kbd>U</kbd></dt>
              <dd>{{ t('settings.shortcutLyrics') }}</dd>
            </div>
            <div class="about__row">
              <dt><kbd>Ctrl</kbd><kbd>Shift</kbd><kbd>U</kbd></dt>
              <dd>{{ t('settings.shortcutQueue') }}</dd>
            </div>
          </dl>
        </section>

        <section class="setting-card">
          <dl class="about">
            <div class="about__row">
              <dt>{{ t('settings.version') }}</dt>
              <dd class="u-tabular">{{ appVersion }}</dd>
            </div>
            <div class="about__row">
              <dt>{{ t('settings.runtime') }}</dt>
              <dd>{{ isTauri ? t('settings.runtimeTauri') : t('settings.runtimeBrowser') }}</dd>
            </div>
            <div class="about__row">
              <dt>{{ t('settings.techStack') }}</dt>
              <dd>Tauri 2 · Vue 3 · TypeScript · Rust</dd>
            </div>
            <div class="about__row">
              <dt>{{ t('settings.icpLabel') }}</dt>
              <dd>{{ t('settings.icpNumber') }}</dd>
            </div>
          </dl>
          <div class="panel__actions">
            <BaseButton variant="danger" size="sm" @click="resetSettings">
              <Icon name="trash-2" :size="15" />
              {{ t('settings.restoreDefaults') }}
            </BaseButton>
          </div>
        </section>
      </div>
    </div>

    <EqPanel :open="eqPanelOpen" @close="eqPanelOpen = false" />
  </section>
</template>

<style scoped>
.settings {
  display: grid;
  grid-template-columns: 200px minmax(0, 1fr);
  gap: var(--space-5);
  /* 内外边距由外壳 .app-shell__view-pad 统一提供，避免双倍留白 */
}

/* ---- Android / 移动布局：单列 + 顶部横向可滚动页签（Material 风格） ---- */
.settings--mobile {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}

.settings--mobile .settings__nav {
  flex-direction: row;
  flex-wrap: nowrap;
  gap: var(--space-1);
  overflow-x: auto;
  overflow-y: hidden;
  padding-bottom: var(--space-2);
  scrollbar-width: none;
  -webkit-overflow-scrolling: touch;
}

.settings--mobile .settings__nav::-webkit-scrollbar {
  display: none;
}

/* 横向页签里分组标题不再占据垂直空间 */
.settings--mobile .settings__nav-group {
  display: none;
}

.settings--mobile .settings__nav-item {
  flex: 0 0 auto;
  gap: var(--space-2);
  padding: var(--space-2) var(--space-3);
  border: 1px solid var(--color-border-subtle);
  border-left-width: 1px;
  border-radius: 999px;
  white-space: nowrap;
  background: var(--color-bg-elevated);
}

.settings--mobile .settings__nav-item--active {
  border-color: var(--color-brand);
  background: var(--color-bg-selected);
}

.settings--mobile .settings__content,
.settings--mobile .settings__tools,
.settings--mobile .setting-card,
.settings--mobile .panel__actions {
  width: 100%;
  min-width: 0;
}

.settings--mobile .panel {
  max-width: 100%;
}

.settings--mobile .setting-card {
  padding: var(--space-4);
}

.settings--mobile .setting-card__title,
.settings--mobile .setting-card__desc,
.settings--mobile .setting-row__text,
.settings--mobile .dir-list__path,
.settings--mobile .about__row dd {
  min-width: 0;
  overflow-wrap: anywhere;
  word-break: break-word;
}

.settings--mobile .setting-row {
  flex-wrap: wrap;
}

.settings--mobile .lang-select,
.settings--mobile .select {
  width: 100%;
  min-width: 0;
}

.settings--mobile .about__row dt {
  flex: 0 0 auto;
  min-width: 88px;
}

/* Android 内置解码格式标签 */
.decode-formats {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2);
  margin-top: var(--space-3);
}

.decode-formats__chip {
  padding: 2px var(--space-2);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  background: var(--color-bg-elevated);
  color: var(--color-text-secondary);
  font-size: var(--font-size-sm);
  line-height: 1.6;
}

/* 桌面端窗口过窄时同样退化为单栏，避免 200px 导航把内容挤成竖排 */
@media (max-width: 820px) {
  .settings {
    grid-template-columns: minmax(0, 1fr);
  }

  .panel {
    max-width: 100%;
  }

  .lang-select,
  .select {
    width: 100%;
    min-width: 0;
  }

  .setting-row {
    flex-wrap: wrap;
  }

  .setting-card__title,
  .setting-card__desc,
  .setting-row__text,
  .dir-list__path {
    overflow-wrap: anywhere;
  }
}

/* 工具页签：收听报告入口卡片 + 转换器占满内容列（不受 .panel 560px 限宽约束） */
.settings__tools {
  min-width: 0;
}

.tool-entry {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  width: 100%;
  padding: var(--space-3) var(--space-4);
  margin-bottom: var(--space-3);
  background: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-lg);
  color: var(--color-text-primary);
  cursor: pointer;
  text-align: left;
}

.tool-entry:hover {
  background: var(--color-bg-hover);
  border-color: var(--color-border);
}

.tool-entry:focus-visible {
  outline: 2px solid var(--color-focus-ring);
  outline-offset: 2px;
}

.tool-entry__icon {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 40px;
  height: 40px;
  flex: 0 0 auto;
  border-radius: var(--radius-md);
  background: var(--color-brand-subtle);
  color: var(--color-brand);
}

.tool-entry__meta {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.tool-entry__title {
  font-size: var(--font-size-md);
  font-weight: var(--font-weight-semibold);
  line-height: var(--line-height-md);
}

.tool-entry__desc {
  font-size: var(--font-size-xs);
  line-height: var(--line-height-xs);
  color: var(--color-text-tertiary);
}

.tool-entry__chevron {
  color: var(--color-text-tertiary);
}

/* ---- 左侧导航（分组） ---- */
.settings__nav {
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
}

.settings__nav-group {
  margin: var(--space-3) var(--space-3) var(--space-1);
  font-size: var(--font-size-xs);
  line-height: 1;
  letter-spacing: 0.04em;
  color: var(--color-text-tertiary);
  user-select: none;
}

.settings__nav-group:first-child {
  margin-top: 0;
}

.settings__nav-item {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  padding: var(--space-2) var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  background: transparent;
  border: none;
  border-left: 3px solid transparent;
  border-radius: var(--radius-xs);
  cursor: pointer;
}

.settings__nav-item:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.settings__nav-item--active {
  color: var(--color-brand);
  border-left-color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

/* ---- 右侧面板 ---- */
.settings__content {
  min-width: 0;
}

.panel {
  max-width: 560px;
}

/* 模块化工作台：正式入口是独立桌面窗口，这里只保留浏览器预览兜底 */
.setting-card__error {
  margin: 8px 0 0;
  color: var(--color-danger, #f87171);
  font-size: 12px;
}
.ws-browser-preview__hint {
  margin-top: 14px;
}
.ws-browser-preview {
  margin-top: 12px;
  height: min(680px, calc(100vh - 240px));
  min-height: 420px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.ws-browser-preview__note {
  margin: 0;
  font-size: 11px;
  color: var(--color-text-tertiary, #6b7280);
}
.ws-browser-preview > :last-child {
  flex: 1;
  min-height: 0;
}

/* ---- 设置卡片（DESIGN §2.4：分组用卡片承载） ---- */
.setting-card {
  padding: var(--space-4) var(--space-5);
  margin-bottom: var(--space-4);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-lg);
  box-shadow: var(--shadow-elevation-1);
}

.setting-card__title {
  margin: 0 0 var(--space-1);
  font-size: var(--font-size-md);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
}

.setting-card__desc {
  margin: 0 0 var(--space-4);
  font-size: var(--font-size-xs);
  line-height: var(--line-height-sm);
  color: var(--color-text-tertiary);
}

.panel__empty {
  margin: 0 0 var(--space-3);
  font-size: var(--font-size-xs);
  color: var(--color-text-disabled);
}

.panel__actions {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2);
}

/* ---- SAF 同步 / 曲库扫描进度 ---- */
.library-progress {
  margin-top: var(--space-3);
  padding: var(--space-3);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
}

.library-progress__bar {
  position: relative;
  height: 4px;
  border-radius: var(--radius-full);
  background-color: var(--color-bg-active);
  overflow: hidden;
}

.library-progress__bar > span {
  position: absolute;
  inset: 0 auto 0 0;
  width: 40%;
  border-radius: inherit;
  background-color: var(--color-brand);
  animation: library-progress-slide 1.2s ease-in-out infinite;
}

@keyframes library-progress-slide {
  from { transform: translateX(-100%); }
  to { transform: translateX(250%); }
}

.library-progress__label {
  margin: var(--space-2) 0 0;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-primary);
}

.library-progress__hint,
.library-progress__count {
  margin: var(--space-1) 0 0;
  font-size: var(--font-size-xs);
  line-height: var(--line-height-sm);
  color: var(--color-text-secondary);
}

@media (prefers-reduced-motion: reduce) {
  .library-progress__bar > span {
    animation: none;
    width: 100%;
    opacity: 0.6;
  }
}

/* ---- 未授予存储权限时的静态状态（非弹窗、已授权时不渲染） ---- */
/* ---- 自定义快捷键 ---- */
.shortcut-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
  gap: var(--space-2);
  margin: var(--space-3) 0;
}
.shortcut-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
  padding: var(--space-2);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs);
}
.shortcut-row__label {
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}
.shortcut-row__key {
  min-width: 88px;
  padding: var(--space-1) var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-primary);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs);
  cursor: pointer;
}
.shortcut-row__key--listening {
  color: var(--color-accent, var(--color-primary));
  border-color: currentColor;
}

/* ---- 悬浮歌词：原生浮层 / Web 兜底的字号与颜色 ---- */
.fl-settings {
  display: flex;
  flex-direction: column;
  gap: var(--space-3, 12px);
  margin-top: var(--space-3, 12px);
  padding: var(--space-3, 12px);
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.08));
  border-radius: var(--radius-md, 10px);
}

.storage-access {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
  margin: 0 0 var(--space-3);
  padding: var(--space-2) var(--space-3);
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.12));
  border-radius: var(--radius-md, 10px);
  background: var(--color-surface-2, rgba(255, 255, 255, 0.04));
}

.storage-access__hint {
  margin: 0;
  font-size: var(--font-size-xs);
  line-height: var(--line-height-sm);
  color: var(--color-text-tertiary);
}

/* ---- 曲库目录列表 ---- */
.dir-list {
  margin: 0 0 var(--space-3);
  padding: 0;
  list-style: none;
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
}

.dir-list__item {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  padding: var(--space-2) var(--space-3);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
}

.dir-list__path {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  font-size: var(--font-size-xs);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.dir-list__remove {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  color: var(--color-text-tertiary);
  border-radius: var(--radius-xs);
}

.dir-list__remove:hover {
  color: var(--color-danger);
  background-color: var(--color-danger-bg);
}

/* ---- 设置行 ---- */
.setting-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-4);
  padding: var(--space-3) 0;
  border-top: 1px solid var(--color-border-subtle);
}

.setting-row:first-child {
  border-top: none;
  padding-top: 0;
}

.setting-row--column {
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-2);
}

.setting-row--disabled {
  opacity: 0.5;
}

.setting-row--static {
  align-items: flex-start;
}

/* 仅含控件、无行内文案的行：控件靠右（避免与卡片标题/描述重复） */
.setting-row--end {
  justify-content: flex-end;
}

.setting-row__text {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.setting-row__label {
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
}

.setting-row__hint {
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

/* ---- 开关 ---- */
.switch {
  position: relative;
  flex: 0 0 auto;
  width: 38px;
  height: 22px;
  margin: 0;
  appearance: none;
  -webkit-appearance: none;
  background-color: var(--color-bg-hover);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-full);
  cursor: pointer;
  transition: background-color var(--transition-colors);
}

.switch::after {
  content: '';
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  background-color: var(--color-text-inverse);
  border-radius: var(--radius-full);
  transition: transform var(--transition-colors);
}

.switch:checked {
  background-color: var(--color-brand-solid);
  border-color: var(--color-brand-solid);
}

/* 语言选择器：沿用主题色 token，匹配暗/亮主题 */
.lang-select {
  flex: 0 0 auto;
  min-width: 160px;
  padding: 6px 10px;
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
  background-color: var(--color-bg);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-sm);
  cursor: pointer;
}
.lang-select:focus-visible {
  outline: 2px solid var(--color-brand-solid);
  outline-offset: 1px;
}

.switch:checked::after {
  transform: translateX(16px);
}

.switch:disabled {
  cursor: not-allowed;
}

.switch:focus-visible {
  outline: 2px solid var(--color-focus-ring);
  outline-offset: 2px;
}

/* ---- 滑块（交叉淡化时长） ---- */
.range {
  width: 100%;
  margin: 0;
  accent-color: var(--color-brand-solid);
  cursor: pointer;
}

.range:disabled {
  cursor: not-allowed;
  opacity: 0.55;
}

.range:focus-visible {
  outline: 2px solid var(--color-focus-ring);
  outline-offset: 2px;
}

.setting-row__value {
  align-self: flex-end;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
}

/* ---- 下拉 ---- */
.select {
  width: 220px;
  padding: var(--space-2) var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
  background-color: var(--color-bg-input);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-sm);
}

.select:focus-visible {
  outline: 2px solid var(--color-focus-ring);
  outline-offset: 1px;
}

/* ---- 歌词源多选 ---- */
.check-group {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-3);
  margin-top: var(--space-2);
}

.check {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
  cursor: pointer;
  user-select: none;
}

.check input {
  width: 16px;
  height: 16px;
  accent-color: var(--color-accent, #4f8cff);
  cursor: pointer;
}

/* ---- 主题卡片 ---- */
/* 单一主题控件（原为「深色 / 浅色」两个选项卡，收敛为一个切换按钮） */
.theme-options {
  display: flex;
  gap: var(--space-3);
}

/* 皮肤包 / 皮肤设计 / 配色 / 壁纸统一样式已迁至 SkinManagementView.vue（scoped） */
.theme-option {
  position: relative;
  display: flex;
  flex-direction: row;
  align-items: center;
  gap: var(--space-3);
  width: 100%;
  padding: var(--space-4) var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
  cursor: pointer;
  text-align: left;
}

.theme-option:hover {
  color: var(--color-text-primary);
  border-color: var(--color-border-strong);
}

.theme-option--active {
  color: var(--color-brand);
  border-color: var(--color-brand);
}

/* 控件内的当前主题名与「点击切换到 XX」提示 */
.theme-option__hint {
  margin-left: auto;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

/* ---- 关于 ---- */
.about {
  margin: 0 0 var(--space-4);
}

.about__tagline {
  margin: calc(-1 * var(--space-2)) 0 var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-tertiary);
}

.about__intro {
  margin: 0 0 var(--space-4);
  font-size: var(--font-size-sm);
  line-height: 1.7;
  color: var(--color-text-secondary);
}

.about__heading {
  margin: var(--space-5) 0 var(--space-2);
  font-size: var(--font-size-sm);
  font-weight: 600;
  color: var(--color-text-primary);
}

.about__list {
  margin: 0 0 var(--space-2);
  padding-left: var(--space-5);
  font-size: var(--font-size-sm);
  line-height: 1.8;
  color: var(--color-text-secondary);
}

.about__list li::marker {
  color: var(--color-text-tertiary);
}

.about__row {
  display: flex;
  gap: var(--space-4);
  padding: var(--space-2) 0;
  font-size: var(--font-size-sm);
  border-top: 1px solid var(--color-border-subtle);
}

.about__row dt {
  flex: 0 0 96px;
  color: var(--color-text-tertiary);
}

.about__row dd {
  margin: 0;
  color: var(--color-text-primary);
}

.about__shortcuts .about__row dt {
  flex: 0 0 auto;
  min-width: 136px;
  display: flex;
  gap: 4px;
  align-items: center;
}

kbd {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 20px;
  padding: 2px 6px;
  font-family: var(--font-family-mono, monospace);
  font-size: 11px;
  line-height: 1.4;
  color: var(--color-text-primary);
  background: var(--color-bg-hover);
  border: 1px solid var(--color-border);
  border-bottom-width: 2px;
  border-radius: var(--radius-sm);
}

/* ---- 更新页签 ---- */
.update {
  margin-top: var(--space-3);
}

.update__hint {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  margin-bottom: var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}

.update__hint--ok {
  color: var(--color-success);
}

.update__hint--error {
  color: var(--color-danger);
}

.update__fallback {
  display: block;
  margin-top: var(--space-1);
  color: var(--color-text-secondary);
}

.update__manual {
  margin-top: var(--space-4);
  padding-top: var(--space-3);
  border-top: 1px solid var(--color-border-subtle);
}

.update__manual .setting-card__desc {
  margin-bottom: var(--space-2);
}

.update__card {
  margin-bottom: var(--space-3);
  padding: var(--space-3) var(--space-4);
  background: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
}

.update__version {
  display: flex;
  align-items: baseline;
  gap: var(--space-3);
  font-size: var(--font-size-sm);
  font-weight: 600;
  color: var(--color-text-primary);
}

.update__date {
  font-size: var(--font-size-xs);
  font-weight: 400;
  color: var(--color-text-tertiary);
}

.update__notes {
  margin: var(--space-2) 0 0;
  font-family: inherit;
  font-size: var(--font-size-sm);
  line-height: 1.6;
  color: var(--color-text-secondary);
  white-space: pre-wrap;
  word-break: break-word;
}

.update__progress {
  margin: var(--space-3) 0;
}

.update__progress-bar {
  height: 6px;
  overflow: hidden;
  background: var(--color-bg-input);
  border-radius: var(--radius-pill, 999px);
}

.update__progress-fill {
  height: 100%;
  background: var(--color-brand);
  border-radius: inherit;
  transition: width 0.2s ease;
}

/* 无法获知总大小时的不定进度动画 */
.update__progress-fill--indeterminate {
  width: 40% !important;
  animation: update-progress-slide 1.2s ease-in-out infinite alternate;
}

/* ---- 解码组件（第三方可选依赖）------------------------------------ */
.deps__summary {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  margin-bottom: var(--space-3);
  padding: var(--space-2) var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-base);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
}

.deps__summary--warn {
  color: var(--color-warning);
  border-color: var(--color-warning);
}

.deps__list {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  margin: 0 0 var(--space-3);
  padding: 0;
  list-style: none;
}

.deps__item {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  font-size: var(--font-size-sm);
}

.deps__ok {
  color: var(--color-success);
}

.deps__miss {
  color: var(--color-text-tertiary);
}

.deps__name {
  font-weight: var(--font-weight-medium);
  color: var(--color-text-primary);
}

.deps__purpose {
  flex: 1 1 auto;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.deps__source {
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
}

.deps__progress {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  margin-bottom: var(--space-3);
}

.deps__hint {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}

.deps__hint--error {
  color: var(--color-danger);
}

.deps__dir {
  margin: 0 0 var(--space-3);
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
  word-break: break-all;
}

.deps__dir code {
  font-family: var(--font-mono);
  font-size: var(--font-size-xs);
}

@keyframes update-progress-slide {
  from {
    margin-left: 0;
  }
  to {
    margin-left: 60%;
  }
}

.update__progress-meta {
  display: flex;
  justify-content: space-between;
  margin-top: var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}
</style>