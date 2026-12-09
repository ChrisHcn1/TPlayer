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

export type AppPlatform = 'linux' | 'windows' | 'macos' | 'android' | 'web'

/** 是否运行在 Tauri WebView 中（内联以避免低层工具模块反向依赖 IPC 层） */
function isTauriWebView(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

function detectPlatform(): AppPlatform {
  if (typeof navigator === 'undefined') return 'web'
  if (!isTauriWebView()) return 'web'
  const ua = navigator.userAgent
  if (/Android/i.test(ua)) return 'android'
  // macOS 必须先于 Linux 判定：部分 WebKit UA 同时含 "Mac OS X" 与 "Intel Mac"，
  // 而旧实现只识别 X11/Linux，会把 macOS 误归为 web，进而丢失桌面能力分支。
  if (/Macintosh|Mac OS X/i.test(ua)) return 'macos'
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

/** 是否 Windows 桌面（托盘/窗口关闭行为/皮肤系统等仅此平台提供的功能用） */
export function isWindows(): boolean {
  return PLATFORM === 'windows'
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
  /**
   * 系统级全局快捷键（OS 级注册，播放器未聚焦时也生效）。
   * 与 `globalShortcuts`（应用内快捷键 UI）分开：Wayland 会话没有 X11 式
   * 全局按键抓取，注册必然失败——由 main.ts 挂载前调用
   * `applySessionCapabilities` 按实际会话校正。
   */
  systemShortcuts: boolean
  /**
   * 独占输出选择入口（WASAPI 独占 / ASIO / ALSA·Hog 占位）。
   * Android 无设备独占概念（Rust 侧 unix 非 macOS 分支是 alsa_exclusive 占位，
   * 恒 Err 回退共享），显式 false——A-04：设置/实验室不渲染任何独占开关。
   */
  exclusiveOutput: boolean
  /** DSD/DoP 直通入口；Android 无独占通路恒 false（运行期由 OutputStatus.dsdSupported 细分） */
  dopOutput: boolean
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
  // 应用内自动更新目前只有 Windows 通道（latest.json 由 Windows 构建生成并签名）。
  // X-04 已把 endpoint 改为 latest-{{target}}.json 优先 + latest.json 回退，
  // 官网同步脚本会同时产出 latest-windows.json；Linux 仅分发 DEB（Tauri updater
  // 只支持 AppImage，需先补打包通道）、macOS 清单（latest-darwin.json）与真机
  // 验证未就绪——两者仍置 false，以免暴露「检查更新」入口去请求不含本平台条目的清单。
  updater: PLATFORM === 'windows',
  nativeDeps: true,
  audioConverter: true,
  directoryWatcher: true,
  globalShortcuts: true,
  // L-05：Linux Wayland 会话在挂载前被 applySessionCapabilities 校正为 false
  systemShortcuts: true,
  // A-04：桌面三平台提供独占选择入口（不支持时后端回退共享并给出原因）
  exclusiveOutput: true,
  dopOutput: true,
  // 原生窗口材质：Windows 走 Mica/Acrylic，macOS 走 HudWindow；
  // Linux 无对应 API（lab_window_set_effect 直接返回 false），置 false 以免出现无效选项。
  windowEffects: PLATFORM === 'windows' || PLATFORM === 'macos',
  floatingLyricsWindow: true,
  nativeFloatingLyrics: false,
  // 关闭到托盘时释放主界面内存依赖 Windows 托盘行为
  trayReleaseMemory: PLATFORM === 'windows',
  safLibrary: false,
  desktopPaths: true,
  dragDrop: true,
  fileAssociations: true,
  // 系统媒体中心缩略图（SMTC）仅 Windows 提供，macOS / Linux 由系统各自接管
  smtc: PLATFORM === 'windows',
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
  systemShortcuts: false,
  // A-04：Android 显式声明无独占 / 无 DoP 直通，UI 不渲染对应开关
  exclusiveOutput: false,
  dopOutput: false,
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
 * L-05：会话级能力校正（main.ts 挂载前调用，早于任何组件读取能力表）。
 * Wayland 会话下把「系统级全局快捷键」置 false：注册端直接跳过（避免必然
 * 失败的注册），设置页给出「需桌面环境支持」说明；应用内快捷键不受影响。
 * 探测失败时调用方保持默认值（按可用处理），注册失败本就静默降级。
 */
export function applySessionCapabilities(session: { wayland: boolean }): void {
  if (PLATFORM !== 'linux') return
  PLATFORM_CAPS.systemShortcuts = !session.wayland
}

/**
 * 存储键前缀：Windows 桌面端与浏览器预览保持历史值 `tplayer-next`（保持既有设置可用）；
 * Linux / macOS 桌面端与 Android 使用新键 `tplayer`（这些平台无历史数据需迁移）。
 */
export const STORAGE_KEY_PREFIX: string =
  PLATFORM === 'windows' || PLATFORM === 'web' ? 'tplayer-next' : 'tplayer'
