/**
 * 运行时平台识别 + 平台能力表（Android / 桌面 / 浏览器三者分流的唯一事实源）
 *
 * 背景：产品已统一更名为 TPlayer，但 Windows 线上版本的持久化标识
 * （localStorage / IndexedDB 键）仍是历史前缀 `tplayer-next.*`。直接全局
 * 改键名会让已上线 Windows 用户的主题、设置、播放统计静默丢失。
 *
 * 判定方式：仅在 Tauri WebView 内按 UA 分支，浏览器预览一律归为 web。
 * 注意 Android WebView 的 UA 同时含 `Linux` 与 `Android`，必须先判 Android，
 * 否则会被误判成 Linux 桌面端，进而套用整套桌面窗口/路径/命令逻辑。
 *
 * 所有视图与服务应通过 PLATFORM_CAPS 判断能力，而不是散落 isAndroid() 硬编码。
 */

export type AppPlatform = 'linux' | 'windows' | 'android' | 'web'

/** 是否运行在 Tauri WebView 中（内联以避免低层工具模块反向依赖 IPC 层） */
function isTauriWebView(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

function detectPlatform(): AppPlatform {
  if (typeof navigator === 'undefined') return 'web'
  if (!isTauriWebView()) return 'web'
  const ua = navigator.userAgent
  if (/Android/i.test(ua)) return 'android'
  if (/X11|Linux/i.test(ua)) return 'linux'
  if (/Windows/i.test(ua)) return 'windows'
  return 'web'
}

/** 模块级缓存一次，避免每个渲染周期重复解析 UA */
const PLATFORM: AppPlatform = detectPlatform()

export function currentPlatform(): AppPlatform {
  return PLATFORM
}

/** 是否 Linux 桌面端（决定存储键等用户可见标识的命名分支） */
export function isLinuxDesktop(): boolean {
  return PLATFORM === 'linux'
}

/** 是否运行在 Tauri Android 构建中；浏览器预览不触发 */
export function isAndroid(): boolean {
  return PLATFORM === 'android'
}

/** 是否移动端（当前仅 Android；iOS 预留） */
export function isMobile(): boolean {
  return PLATFORM === 'android'
}

/** 是否桌面端（含浏览器预览，浏览器沿用桌面布局） */
export function isDesktop(): boolean {
  return !isMobile()
}

/**
 * 平台能力表：一项能力在 Android 上为 false 时，对应 UI 不渲染、对应命令不调用。
 * desktopPaths = 以绝对路径白名单 + std::fs::read_dir 递归扫描为模型的媒体库；
 * safLibrary = 一次性全局存储授权后的 Android 目录访问：默认调用系统目录选择器
 *（ACTION_OPEN_DOCUMENT_TREE）只选目录，换算成真实路径后直接读原文件建库，不镜像；
 * 设备无 DocumentsUI 时回退应用内目录浏览器。
 */
export interface PlatformCaps {
  windowControls: boolean
  tray: boolean
  updater: boolean
  nativeDeps: boolean
  audioConverter: boolean
  directoryWatcher: boolean
  globalShortcuts: boolean
  windowEffects: boolean
  floatingLyricsWindow: boolean
  /** Android 原生悬浮歌词（WindowManager 系统级悬浮窗，可覆盖其他应用） */
  nativeFloatingLyrics: boolean
  trayReleaseMemory: boolean
  safLibrary: boolean
  desktopPaths: boolean
  dragDrop: boolean
  fileAssociations: boolean
  smtc: boolean
  desktopLayout: boolean
}

const DESKTOP_CAPS: PlatformCaps = {
  windowControls: true,
  tray: true,
  updater: true,
  nativeDeps: true,
  audioConverter: true,
  directoryWatcher: true,
  globalShortcuts: true,
  windowEffects: true,
  floatingLyricsWindow: true,
  nativeFloatingLyrics: false,
  trayReleaseMemory: true,
  safLibrary: false,
  desktopPaths: true,
  dragDrop: true,
  fileAssociations: true,
  smtc: true,
  desktopLayout: true,
}

const ANDROID_CAPS: PlatformCaps = {
  windowControls: false,
  tray: false,
  updater: false,
  nativeDeps: false,
  audioConverter: false,
  directoryWatcher: false,
  globalShortcuts: false,
  windowEffects: false,
  floatingLyricsWindow: false,
  nativeFloatingLyrics: true,
  trayReleaseMemory: false,
  safLibrary: true,
  desktopPaths: false,
  dragDrop: false,
  fileAssociations: false,
  smtc: false,
  desktopLayout: false,
}

export const PLATFORM_CAPS: PlatformCaps = isMobile() ? ANDROID_CAPS : DESKTOP_CAPS

/**
 * 存储键前缀：Windows 桌面端与浏览器预览保持历史值 `tplayer-next`（保持既有设置可用）；
 * Linux 桌面端与 Android 使用新键 `tplayer`（Android 为全新设备，无历史数据需迁移）。
 */
export const STORAGE_KEY_PREFIX: string =
  PLATFORM === 'windows' || PLATFORM === 'web' ? 'tplayer-next' : 'tplayer'
