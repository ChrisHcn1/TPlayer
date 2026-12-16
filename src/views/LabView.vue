<script setup lang="ts">
/**
 * 实验室面板（设置页内嵌）
 *
 * 每个实验功能只有两种状态：**关闭 / 开启**（拨动开关），默认全部关闭、
 * 与现有功能完全隔离。功能满足需求后由开发者把它从实验室「走出去」并入正式版
 * （代码从 src/lab/features/<id> 迁到主项目、并从 src/lab/registry.ts 移除条目），
 * 届时它不再是实验室条目、也不需要开关。
 */
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'

import { useLabStore } from '../stores/lab'
import { useToastStore } from '../stores/toast'
import { t } from '../i18n'
import {
  metaVerifyStatus,
  labNetworkDiscover,
  labNetworkBrowse,
  labNetworkSearch,
  labSmbConnect,
  labSmbListDir,
  labSmbScan,
  labWebDavListDir,
  labWebDavScan,
  labNetworkPlay,
  labXimalayaPlay,
  syncResumePolicy,
  syncOverview,
  syncDiscoveryStart,
  syncDiscoveryStop,
  syncProbePeer,
  syncLocalIp,
  syncConnect,
  syncDisconnect,
  syncForgetPairing,
  type NetworkNode,
  type NetworkServer,
  type SmbConnectRequest,
  type WebDavConnectRequest,
  type SyncOverview,
} from '../services/lab'
import type { SyncResumeOffer } from '../types'
import { pickXimalayaFile } from '../services/dialog'
import { isTauriRuntime, normalizeError } from '../services/ipc'
import { useLibraryStore } from '../stores/library'
import { usePlayerStore } from '../stores/player'
import { useSyncPromptStore } from '../stores/syncPrompt'
import {
  getOutputMode,
  getOutputStatus,
  getDsdMode,
  listAsioDrivers,
  setOutputMode as applyOutputMode,
  setDsdMode as applyDsdMode,
  type AsioDriverInfo,
  type DsdMode,
  type OutputMode,
  type OutputStatus,
} from '../services/player'
import { canOpenWorkspaceWindow, useWorkspaceWindow } from '../services/workspaceWindow'
import { ensureVisibleDesktopWidgets } from '../lab/workspace/restoreWidgets'
import Icon from '../components/common/Icon.vue'
import AdvancedAudioSettings from '../components/settings/AdvancedAudioSettings.vue'
import WorkspaceView from '../lab/workspace/WorkspaceView.vue'
import { isAndroid, isWindows, PLATFORM_CAPS } from '../utils/platform'
import { formatMs } from '../utils/format'

const caps = PLATFORM_CAPS

/** Android 无托盘 / 外部解码组件，这些实验功能不提供 */
const MOBILE_HIDDEN_FEATURES: ReadonlySet<string> = new Set([
  'tray-release-memory',
  // 元数据补全依赖 ffprobe（ffmpeg 子进程），Android 沙箱不可用 → 隐藏入口
  'enhanced-metadata',
  // 频谱依赖桌面播放条 / 列表工具条的停靠区域，移动端触屏外壳无对应布局 → 隐藏入口
  'audio-visualizer',
])

/** 仅移动端有意义的实验功能：桌面端不展示，避免出现打开也无效果的假入口 */
const MOBILE_ONLY_FEATURES: ReadonlySet<string> = new Set(['touch-ui', 'car-ui'])

/**
 * 仅 Windows 有意义的实验功能：托盘内存释放依赖 Windows 托盘行为。
 * 注：音频频谱是纯前端 Canvas + 引擎事件，Linux / macOS 同样可用，不再限制平台。
 */
const WINDOWS_ONLY_FEATURES: ReadonlySet<string> = new Set([
  'tray-release-memory',
])
import {
  VIZ_PRESETS,
  applyVizPreset,
  matchVizPreset,
  startThumbLoop,
  vizStyle,
  vizDensity,
  vizGradient,
  vizLineWidth,
  vizSpeed,
  vizCurve,
  vizDock,
  vizPos,
  type VizStyle,
  type VizDensity,
  type VizGradient,
  type VizLineWidth,
  type VizSpeed,
  type VizCurve,
  type VizDock,
} from '../lab/features/audio-visualizer'

import { scanDuplicates, type DuplicateReport } from '../services/duplicates'
import { UI_THEME_FEATURE_IDS } from '../stores/uiTheme'

const lab = useLabStore()
const toastStore = useToastStore()

/* ── 重复曲目检测：元数据 + 音频指纹，仅提示不删除 ─────────────────────── */
const duplicateReport = ref<DuplicateReport | null>(null)
const duplicateScanning = ref(false)
const duplicateWithFingerprint = ref(true)
const duplicateError = ref('')

function formatFileSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

function duplicateReason(reason: DuplicateReport['groups'][number]['reason']): string {
  if (reason === 'both') return t('duplicates.reasonBoth')
  if (reason === 'fingerprint') return t('duplicates.reasonFingerprint')
  return t('duplicates.reasonMetadata')
}

async function runDuplicateScan(): Promise<void> {
  if (duplicateScanning.value) return
  duplicateScanning.value = true
  duplicateError.value = ''
  try {
    duplicateReport.value = await scanDuplicates(duplicateWithFingerprint.value)
  } catch (cause) {
    duplicateError.value = t('duplicates.failed') + (cause instanceof Error ? cause.message : String(cause))
  } finally {
    duplicateScanning.value = false
  }
}

/* ── 独占输出 / ASIO / Bit-Perfect（从设置页「播放」迁入实验室） ───────── */
// A-04：Android 能力表显式 exclusiveOutput=false（无独占通路），不再散落 isAndroid() 判断
const canSelectOutputMode = caps.exclusiveOutput && isTauriRuntime()
const outputMode = ref<OutputMode>('shared')
const outputStatus = ref<OutputStatus | null>(null)
const outputModeBusy = ref(false)
const asioDrivers = ref<AsioDriverInfo[]>([])
const asioAvailable = computed(() => asioDrivers.value.some((d) => d.loadable))
const dsdMode = ref<DsdMode>('pcm')
const dsdBusy = ref(false)
/**
 * DoP 是否可交付：取自后端输出快照（`platform_backend::dop_supported()`）。
 * 不支持时开关禁用并给出原因，请求不会被发出去——后端也会把请求换算成 pcm。
 */
const dsdSupported = computed(() => outputStatus.value?.dsdSupported === true)
let outputStatusTimer: ReturnType<typeof setInterval> | null = null

/** 输出模式选项：ASIO 仅在 Windows 提供（无驱动时禁用并给出原因）。 */
const outputModeOptions = computed(() => {
  const options: { value: OutputMode; label: string; disabled: boolean; hint?: string }[] = [
    { value: 'shared', label: t('settings.outputModeShared'), disabled: false },
    { value: 'exclusive', label: t('settings.outputModeExclusive'), disabled: false },
  ]
  if (isWindows()) {
    options.push({
      value: 'asio',
      label: t('settings.outputModeAsio'),
      disabled: !asioAvailable.value || outputModeBusy.value,
      hint: asioAvailable.value
        ? t('settings.outputModeAsioExperimental')
        : t('settings.outputModeAsioUnavailable'),
    })
  }
  return options
})

async function loadOutputMode(): Promise<void> {
  if (!canSelectOutputMode) return
  try {
    outputMode.value = await getOutputMode()
  } catch (cause) {
    console.error('[lab] 读取输出模式失败:', cause)
  }
  // 下面三项各自独立降级：任何一项失败（旧后端没有对应命令 / 非 Windows 没有 ASIO）
  // 都不能连带跳过其余项，否则 DSD 开关会一直停在默认态。
  try {
    dsdMode.value = await getDsdMode()
  } catch (cause) {
    console.error('[lab] 读取 DSD 输出模式失败:', cause)
  }
  if (isWindows()) {
    try {
      asioDrivers.value = await listAsioDrivers()
    } catch (cause) {
      console.error('[lab] 枚举 ASIO 驱动失败:', cause)
    }
  }
  await refreshOutputStatus()
}

async function refreshOutputStatus(): Promise<void> {
  if (!canSelectOutputMode) return
  try {
    outputStatus.value = await getOutputStatus()
  } catch {
    // 状态快照是尽力而为的展示信息，失败不打扰用户
  }
}

async function selectOutputMode(mode: OutputMode): Promise<void> {
  if (outputModeBusy.value || outputMode.value === mode) return
  if (mode === 'asio' && !asioAvailable.value) return
  outputModeBusy.value = true
  try {
    const applied = await applyOutputMode(mode)
    outputMode.value = applied
    await refreshOutputStatus()
    const active = outputStatus.value?.activeMode
    if (mode !== 'shared' && active !== mode) {
      toastStore.warning(
        t('settings.outputModeFallback', { reason: outputStatus.value?.reason ?? '' }),
      )
    } else if (mode === 'shared') {
      toastStore.success(t('settings.outputModeOff'))
    } else {
      toastStore.success(t('settings.outputModeSwitched'))
    }
  } catch (cause) {
    toastStore.error(t('settings.outputModeFailed'))
    console.error('[lab] 切换输出模式失败:', cause)
    await loadOutputMode()
  } finally {
    outputModeBusy.value = false
  }
}

async function onToggleDsd(event: Event): Promise<void> {
  if (dsdBusy.value) return
  const requested: DsdMode = (event.target as HTMLInputElement).checked ? 'dop' : 'pcm'
  dsdBusy.value = true
  try {
    const applied = await applyDsdMode(requested)
    dsdMode.value = applied
    await refreshOutputStatus()
    if (applied !== requested) {
      // 后端把请求换算成了 pcm（平台不能交付 DoP）：如实说明，不报成功也不报失败
      toastStore.warning(t('settings.dsdModeUnsupported'))
    } else {
      toastStore.success(t(requested === 'dop' ? 'settings.dsdModeOn' : 'settings.dsdModeOff'))
    }
  } catch (cause) {
    toastStore.error(t('settings.dsdModeFailed'))
    console.error('[lab] 切换 DSD 输出模式失败:', cause)
    dsdMode.value = await getDsdMode().catch(() => 'pcm')
  } finally {
    dsdBusy.value = false
  }
}

/** DSD64/128/256 展示名（无法整除时退化为「DSD」）。 */
function dsdName(rate: number): string {
  const base = 2822400
  if (!rate || rate % base !== 0) return 'DSD'
  return `DSD${64 * (rate / base)}`
}

/* ── 模块化工作台（桌面小组件，从设置页迁入实验室） ───────────────────── */
const workspaceWindow = useWorkspaceWindow()
const workspaceOpenFailed = ref(false)
const workspaceBrowserPreview = ref(false)

async function onToggleWorkspace(): Promise<void> {
  workspaceOpenFailed.value = false
  if (!canOpenWorkspaceWindow()) {
    workspaceBrowserPreview.value = !workspaceBrowserPreview.value
    return
  }
  try {
    if (!workspaceWindow.isOpen.value) {
      // 启用：先按上次保存的布局还原组件；若上次全部关闭则补一套默认组件，
      // 再隐藏主界面（不再打开独立管理器窗口）
      await ensureVisibleDesktopWidgets()
    }
    await workspaceWindow.toggleVisible()
  } catch (error) {
    console.error('[workspace] 切换独立窗口失败:', error)
    workspaceOpenFailed.value = true
  }
}

onMounted(() => {
  void loadOutputMode()
  void refreshOutputStatus()
  if (canSelectOutputMode) {
    outputStatusTimer = setInterval(() => {
      void refreshOutputStatus()
    }, 2000)
  }
})

onUnmounted(() => {
  if (outputStatusTimer) {
    clearInterval(outputStatusTimer)
    outputStatusTimer = null
  }
})

/* ── 实验室·网络 NAS（UPnP/DLNA + SMB2 + WebDAV） ─────────────────── */
const nasMode = ref<'dlna' | 'smb' | 'webdav'>('dlna')
const nasServers = ref<NetworkServer[]>([])
const nasServer = ref<NetworkServer | null>(null)
const nasNodes = ref<NetworkNode[]>([])
const nasPathStack = ref<string[]>([])
const nasPath = ref('0')
const nasSearch = ref('')
const nasBusy = ref(false)
const nasError = ref('')
const nasPlayingUri = ref('')

const smbHost = ref(localStorage.getItem('tplayer.smb.host') ?? '')
const smbPort = ref(Number(localStorage.getItem('tplayer.smb.port') || 445))
const smbUsername = ref(localStorage.getItem('tplayer.smb.username') ?? '')
const smbPassword = ref(localStorage.getItem('tplayer.smb.password') ?? '')
const smbShares = ref<NetworkServer[]>([])
const smbShare = ref<NetworkServer | null>(null)
const smbPath = ref('')
const smbNodes = ref<NetworkNode[]>([])
const smbBusy = ref(false)
const smbError = ref('')
const smbPlayingUri = ref('')

const webdavUrl = ref(localStorage.getItem('tplayer.webdav.url') ?? '')
const webdavUsername = ref(localStorage.getItem('tplayer.webdav.username') ?? '')
const webdavPassword = ref(localStorage.getItem('tplayer.webdav.password') ?? '')
const webdavAllowInsecure = ref(localStorage.getItem('tplayer.webdav.insecure') === '1')
const webdavCurrentUrl = ref('')
const webdavStack = ref<string[]>([])
const webdavNodes = ref<NetworkNode[]>([])
const webdavBusy = ref(false)
const webdavError = ref('')
const webdavPlayingUri = ref('')

/* ── 实验室·喜马拉雅 XM 插件 ─────────────────────────────────────── */
const ximalayaBusy = ref(false)
const ximalayaFile = ref('')

const webdavCreds = computed<WebDavConnectRequest>(() => ({
  url: webdavCurrentUrl.value || webdavUrl.value.trim(),
  username: webdavUsername.value,
  password: webdavPassword.value,
  allowInsecure: webdavAllowInsecure.value,
}))

const smbCreds = computed<SmbConnectRequest>(() => ({
  host: smbHost.value.trim(),
  port: Number(smbPort.value) || 445,
  username: smbUsername.value,
  password: smbPassword.value,
}))

function nasErrorText(error: unknown): string {
  return normalizeError(error).message || String(error)
}

function formatNetworkDuration(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000))
  const hours = Math.floor(total / 3600)
  const minutes = Math.floor((total % 3600) / 60)
  const seconds = total % 60
  const pad = (v: number) => String(v).padStart(2, '0')
  return hours > 0
    ? `${hours}:${pad(minutes)}:${pad(seconds)}`
    : `${pad(minutes)}:${pad(seconds)}`
}

async function nasDiscover(): Promise<void> {
  if (nasBusy.value) return
  nasBusy.value = true
  nasError.value = ''
  try {
    nasServers.value = await labNetworkDiscover()
  } catch (error) {
    nasError.value = t('lab.networkNas.failed', { error: nasErrorText(error) })
  } finally {
    nasBusy.value = false
  }
}

function onNasServerChange(event: Event): void {
  const id = (event.target as HTMLSelectElement).value
  const server = nasServers.value.find((item) => item.id === id) ?? null
  void nasSelectServer(server)
}

async function nasSelectServer(server: NetworkServer | null): Promise<void> {
  nasServer.value = server
  nasNodes.value = []
  nasPathStack.value = []
  nasPath.value = '0'
  nasError.value = ''
  if (server) await nasBrowse('0')
}

async function nasBrowse(path: string): Promise<void> {
  if (!nasServer.value || nasBusy.value) return
  nasBusy.value = true
  nasError.value = ''
  try {
    nasNodes.value = await labNetworkBrowse(nasServer.value, path)
    nasPath.value = path
  } catch (error) {
    nasError.value = t('lab.networkNas.failed', { error: nasErrorText(error) })
  } finally {
    nasBusy.value = false
  }
}

async function nasOpen(node: NetworkNode): Promise<void> {
  if (!node.browsable) {
    await playNetworkNode(node)
    return
  }
  const objectId = node.path ?? node.uri.split('/').pop() ?? '0'
  nasPathStack.value.push(nasPath.value)
  await nasBrowse(objectId)
}

async function nasBack(): Promise<void> {
  const previous = nasPathStack.value.pop() ?? '0'
  await nasBrowse(previous)
}

async function nasSearchRun(): Promise<void> {
  if (!nasServer.value || nasBusy.value || !nasSearch.value.trim()) return
  nasBusy.value = true
  nasError.value = ''
  try {
    nasNodes.value = await labNetworkSearch(nasServer.value, nasSearch.value.trim())
  } catch (error) {
    nasError.value = t('lab.networkNas.failed', { error: nasErrorText(error) })
  } finally {
    nasBusy.value = false
  }
}

function persistSmbCreds(): void {
  localStorage.setItem('tplayer.smb.host', smbHost.value)
  localStorage.setItem('tplayer.smb.port', String(smbPort.value))
  localStorage.setItem('tplayer.smb.username', smbUsername.value)
  localStorage.setItem('tplayer.smb.password', smbPassword.value)
}

async function smbScanRun(): Promise<void> {
  if (!smbCreds.value.host || !smbShare.value) return
  persistSmbCreds()
  smbBusy.value = true
  try {
    const count = await labSmbScan({
      ...smbCreds.value,
      share: smbShare.value.name,
      path: smbPath.value,
    })
    toastStore.success(t('lab.networkNas.scanDone', { count: count ?? 0 }))
    await useLibraryStore().refresh()
    const networkIds = useLibraryStore().tracks
      .filter((track) => track.filePath.startsWith('smb://'))
      .map((track) => track.id)
    usePlayerStore().appendTracksToQueue(networkIds)
  } catch (error) {
    toastStore.error(t('lab.networkNas.failed', { error: nasErrorText(error) }))
  } finally {
    smbBusy.value = false
  }
}

async function smbConnectRun(): Promise<void> {
  if (smbBusy.value || !smbCreds.value.host) return
  persistSmbCreds()
  smbBusy.value = true
  smbError.value = ''
  try {
    smbShares.value = await labSmbConnect(smbCreds.value)
    smbShare.value = null
    smbNodes.value = []
    smbPath.value = ''
  } catch (error) {
    smbError.value = t('lab.networkNas.failed', { error: nasErrorText(error) })
  } finally {
    smbBusy.value = false
  }
}

function onSmbShareChange(event: Event): void {
  const id = (event.target as HTMLSelectElement).value
  const share = smbShares.value.find((item) => item.id === id) ?? null
  void smbSelectShare(share)
}

async function smbSelectShare(share: NetworkServer | null): Promise<void> {
  smbShare.value = share
  smbNodes.value = []
  smbPath.value = ''
  smbError.value = ''
  if (share) await smbBrowse('')
}

async function smbBrowse(path: string): Promise<void> {
  if (!smbShare.value || smbBusy.value) return
  smbBusy.value = true
  smbError.value = ''
  try {
    smbNodes.value = await labSmbListDir({
      ...smbCreds.value,
      share: smbShare.value.name,
      path,
    })
    smbPath.value = path
  } catch (error) {
    smbError.value = t('lab.networkNas.failed', { error: nasErrorText(error) })
  } finally {
    smbBusy.value = false
  }
}

async function smbOpen(node: NetworkNode): Promise<void> {
  if (!node.browsable) {
    await playNetworkNode(node)
    return
  }
  const next = node.path ?? node.title
  await smbBrowse(next)
}

async function smbBack(): Promise<void> {
  const parts = smbPath.value.split('/').filter(Boolean)
  parts.pop()
  await smbBrowse(parts.join('/'))
}

async function webdavList(url: string): Promise<void> {
  if (webdavBusy.value || !url) return
  webdavBusy.value = true
  webdavError.value = ''
  try {
    webdavNodes.value = await labWebDavListDir({ ...webdavCreds.value, url })
    webdavCurrentUrl.value = url
    toastStore.success(t('lab.networkNas.connected'))
  } catch (error) {
    webdavError.value = t('lab.networkNas.failed', { error: nasErrorText(error) })
  } finally {
    webdavBusy.value = false
  }
}

/** 持久化 WebDAV 连接参数：播放/预缓存从曲库 URI 起播时要用它还原 scheme 与凭据 */
function persistWebDavCredentials(): void {
  const url = webdavUrl.value.trim()
  if (!url) return
  localStorage.setItem('tplayer.webdav.url', url)
  localStorage.setItem('tplayer.webdav.username', webdavUsername.value)
  localStorage.setItem('tplayer.webdav.password', webdavPassword.value)
  localStorage.setItem('tplayer.webdav.insecure', webdavAllowInsecure.value ? '1' : '0')
}

async function webdavConnectRun(): Promise<void> {
  const url = webdavUrl.value.trim()
  if (!url) return
  // 仅浏览不扫描的用户也会从曲库/预缓存起播，凭据需在连接时即持久化。
  persistWebDavCredentials()
  webdavStack.value = []
  webdavCurrentUrl.value = ''
  await webdavList(url)
}

async function webdavScanRun(): Promise<void> {
  const url = webdavUrl.value.trim()
  if (!url) return
  persistWebDavCredentials()
  webdavBusy.value = true
  try {
    const count = await labWebDavScan({ ...webdavCreds.value, url })
    toastStore.success(t('lab.networkNas.scanDone', { count: count ?? 0 }))
    await useLibraryStore().refresh()
    const networkIds = useLibraryStore().tracks
      .filter((track) => track.filePath.startsWith('webdav://'))
      .map((track) => track.id)
    usePlayerStore().appendTracksToQueue(networkIds)
  } catch (error) {
    toastStore.error(t('lab.networkNas.failed', { error: nasErrorText(error) }))
  } finally {
    webdavBusy.value = false
  }
}

async function webdavOpen(node: NetworkNode): Promise<void> {
  if (!node.browsable) {
    await playNetworkNode(node)
    return
  }
  const next = node.streamUrl ?? node.uri
  webdavStack.value.push(webdavCurrentUrl.value)
  await webdavList(next)
}

async function webdavBack(): Promise<void> {
  const previous = webdavStack.value.pop() ?? webdavUrl.value.trim()
  await webdavList(previous)
}

function webdavServer(): NetworkServer | null {
  try {
    const parsed = new URL(webdavCurrentUrl.value || webdavUrl.value.trim())
    return {
      id: 'webdav',
      name: 'WebDAV',
      source: 'webdav',
      host: parsed.hostname,
      port: Number(parsed.port) || (parsed.protocol === 'https:' ? 443 : 80),
      descriptionUrl: parsed.origin,
      controlUrl: null,
      uuid: null,
    }
  } catch {
    webdavError.value = t('lab.networkNas.webdavInvalidUrl')
    return null
  }
}

async function playNetworkNode(node: NetworkNode): Promise<void> {
  const busy =
    node.source === 'upnp' ? nasBusy : node.source === 'smb' ? smbBusy : webdavBusy
  if (busy.value) return
  busy.value = true
  if (node.source === 'upnp') nasPlayingUri.value = node.uri
  else if (node.source === 'smb') smbPlayingUri.value = node.uri
  else webdavPlayingUri.value = node.uri
  try {
    const server =
      node.source === 'upnp'
        ? nasServer.value
        : node.source === 'smb'
          ? smbShare.value
          : webdavServer()
    if (!server) return
    const result = await labNetworkPlay(
      node,
      server,
      node.source === 'smb' ? smbCreds.value : undefined,
      node.source === 'webdav' ? webdavCreds.value : undefined,
    )
    if (!result) {
      toastStore.warning(t('lab.networkNas.previewOnly'))
      return
    }
    // 曲库对象必须保留网络 URI：后端 Track 指向本地缓存文件，
    // 若原样写入会让 networkDescriptorForTrack 失效，后续预加载 / 续播全部走错路径。
    useLibraryStore().upsertExternalTrack({ ...result.track, filePath: node.uri })
    await usePlayerStore().adoptExternalPlayback(result.track.id, result.context)
    toastStore.success(t('lab.networkNas.playing', { title: result.track.title }))
  } catch (error) {
    toastStore.error(t('lab.networkNas.playFailed', { error: nasErrorText(error) }))
    void usePlayerStore().next()
  } finally {
    nasPlayingUri.value = ''
    smbPlayingUri.value = ''
    webdavPlayingUri.value = ''
    busy.value = false
  }
}

function displayFileName(path: string): string {
  return path.replace(/\\/g, '/').split('/').pop() || path
}

/** 选择本地喜马拉雅 .xm 缓存：后端解密为临时 M4A 后以内存曲目播放 */
async function playXimalayaFile(): Promise<void> {
  if (ximalayaBusy.value) return
  const picked = await pickXimalayaFile()
  if (!picked) return
  ximalayaFile.value = picked
  ximalayaBusy.value = true
  try {
    const result = await labXimalayaPlay(picked)
    if (!result) {
      toastStore.warning(t('lab.ximalayaXm.previewOnly'))
      return
    }
    useLibraryStore().upsertExternalTrack(result.track)
    await usePlayerStore().adoptExternalPlayback(result.track.id, result.context)
    toastStore.success(t('lab.ximalayaXm.playing', { title: result.track.title }))
  } catch (error) {
    toastStore.error(t('lab.ximalayaXm.failed', { error: normalizeError(error).message }))
  } finally {
    ximalayaBusy.value = false
  }
}

/** 顶层实验室卡片（已毕业并入正式设置的功能不再出现于此） */
const topFeatures = computed(() =>
  lab.features.filter(
    (f) =>
      // 界面主题（琥珀金 / 多主题）已并入统一主题系统，控制入口收敛到「设置 · 外观」，
      // 实验室不再重复出现第二套开关。
      !UI_THEME_FEATURE_IDS.has(f.id) &&
      (caps.desktopLayout || !MOBILE_HIDDEN_FEATURES.has(f.id)) &&
      (!caps.desktopLayout || !MOBILE_ONLY_FEATURES.has(f.id)) &&
      (isWindows() || !WINDOWS_ONLY_FEATURES.has(f.id)),
  ),
)

/* ── 「高级功能」二级分类：页内子导航，把长页收敛为按功能逻辑组织的短页 ──────── */

const SECTIONS = [
  { id: 'output', labelKey: 'lab.section.output' },
  { id: 'sync', labelKey: 'lab.section.sync' },
  { id: 'network', labelKey: 'lab.section.network' },
  { id: 'library', labelKey: 'lab.section.library' },
  { id: 'ui', labelKey: 'lab.section.ui' },
  { id: 'system', labelKey: 'lab.section.system' },
] as const
type SectionId = (typeof SECTIONS)[number]['id']

const activeSection = ref<SectionId>('output')

/** 实验功能 → 所属分类；未列出的新增功能归「系统与性能」，避免静默消失 */
const FEATURE_SECTION: Record<string, SectionId> = {
  'enhanced-metadata': 'library',
  'audio-visualizer': 'ui',
  'network-nas': 'network',
  'tray-release-memory': 'system',
  'touch-ui': 'ui',
  'car-ui': 'ui',
  'sync-resume': 'sync',
  'amber-ui': 'ui',
  'penpot-ui': 'ui',
  'cd-coverflow': 'ui',
}

function featureSection(id: string): SectionId {
  return FEATURE_SECTION[id] ?? 'system'
}

/** 当前分类下的实验功能卡片 */
const sectionFeatures = computed(() =>
  topFeatures.value.filter((f) => featureSection(f.id) === activeSection.value),
)

/** 分类内已开启数量（徽标）：资深用户一眼定位已启用的功能 */
function sectionEnabledCount(section: SectionId): number {
  return topFeatures.value.filter((f) => featureSection(f.id) === section && f.enabled).length
}

/** 当前分类是否有内容（部分平台部分分类为空，如非 Windows 的「系统与性能」） */
const sectionHasContent = computed(() => {
  const section = activeSection.value
  if (section === 'output') return canSelectOutputMode
  // 曲库维护恒有「重复曲目检测」；界面与模式恒有「模块化工作台」
  if (section === 'library' || section === 'ui') return true
  return sectionFeatures.value.length > 0
})

/**
 * 两个新界面（amber-ui / penpot-ui）互斥：开启其一后，另一方开关禁用，
 * 由 lab store 在 setEnabled 中自动关闭 rival。
 */
function isShellRivalDisabled(id: string): boolean {
  if (id !== 'amber-ui' && id !== 'penpot-ui') return false
  const rival = id === 'amber-ui' ? 'penpot-ui' : 'amber-ui'
  // 仅在 rival 已开启且当前未开启时禁用（允许随时关闭当前已开启的外壳）
  return !lab.isEnabled(id) && lab.isEnabled(rival)
}

/**
 * 统一的功能开关处理：开启 / 关闭某个实验功能。
 */
function onFeatureToggle(f: { id: string }, enabled: boolean): void {
  // 持久化开关：所有实验室功能都必须真正写入 lab store。
  // 缺了这一步，原生 checkbox 只改变自身视觉状态（看起来开了 / 关了），
  // 功能既不生效也无法关闭 —— 琥珀金界面关不掉、多主题界面无法启用即由此引起。
  void lab.setEnabled(f.id, enabled)
  if (f.id === 'enhanced-metadata' && enabled) {
    void refreshVerifyStatus()
  }
  if (f.id === 'network-nas' && !enabled) {
    nasServers.value = []
    nasServer.value = null
    nasNodes.value = []
    nasError.value = ''
    smbShares.value = []
    smbShare.value = null
    smbNodes.value = []
    smbError.value = ''
    webdavStack.value = []
    webdavCurrentUrl.value = ''
    webdavNodes.value = []
    webdavError.value = ''
  }
  if (f.id === 'ximalaya-xm' && !enabled) {
    ximalayaFile.value = ''
    ximalayaBusy.value = false
  }
  if (f.id === 'sync-resume') {
    if (enabled) {
      // 冷却策略由后端按曲库规模 / 收听习惯自动计算，界面不再暴露参数
      void refreshSyncResumePolicy()
      void refreshSyncDevices()
    } else {
      // 关闭实验功能：停止发现轮询并清空状态
      stopSyncPolling()
      syncDevices.value = null
    }
  }
}

/* ---------- 实验室·无网同步续播（sync-resume） ---------- */

/**
 * 触发后端重算冷却策略并注入播放器。
 * 冷却天数 / 作用域 / 有效收听时长全部使用内置逻辑，不在界面上暴露。
 */
async function refreshSyncResumePolicy(): Promise<void> {
  try {
    await syncResumePolicy()
  } catch {
    /* 后端不可用时不阻塞设备配对界面 */
  }
}

/** Phase 2 设备发现 / 配对状态 */
const syncDevices = ref<SyncOverview | null>(null)
const syncBusy = ref(false)
/** 轻提示被忽略后，仍可从设备面板重新打开接管弹窗 */
const syncPromptStore = useSyncPromptStore()
/** 广播被发现网络阻断时使用的对端 IP / 主机名 */
const syncHostDraft = ref('')
const syncLocalIpValue = ref<string | null>(null)
const syncIsDiscovering = computed(() => syncDevices.value?.discoveryRunning ?? false)
const syncConnectedPeerIds = computed(
  () => new Set(syncDevices.value?.connections.map((c) => c.peerId) ?? []),
)

/** 把后端真实失败原因带出来：配对失败往往是端口/防火墙/身份校验，笼统提示无法定位 */
function syncError(error: unknown): void {
  const message = normalizeError(error).message
  toastStore.error(t('lab.syncResume.syncFailedWithReason', { error: message }))
}

/** 刷新设备列表（静默失败：轮询/事件触发时不弹错误提示打扰用户） */
async function refreshSyncDevices(silent = false): Promise<void> {
  try {
    syncDevices.value = await syncOverview()
  } catch (error) {
    if (!silent) syncError(error)
  }
}

/** 接管入口复用同一个续播弹窗（封面 / 进度 / 双按钮），避免两套确认逻辑漂移 */
function takeoverSyncOffer(offer: SyncResumeOffer): void {
  syncPromptStore.showOffer(offer)
}

/**
 * 发现期间的设备刷新定时器。
 *
 * 后端在发现到新设备时会推送 `sync://peers-changed` 事件（实时），
 * 这里额外保留一个低频轮询兜底：
 *  - 兼容旧版本后端 / 事件因 WebView 生命周期丢失的情况；
 *  - 设备超过 TTL(30s) 离线后需要靠 overview 重新过滤（无事件触发）。
 */
let syncPollTimer: ReturnType<typeof setInterval> | null = null
let unlistenSyncPeers: UnlistenFn | undefined

function startSyncPolling(): void {
  if (syncPollTimer !== null) return
  syncPollTimer = setInterval(() => {
    if (syncDevices.value?.discoveryRunning || (syncDevices.value?.offers.length ?? 0) > 0) {
      void refreshSyncDevices(true)
    }
  }, 2000)
}

function stopSyncPolling(): void {
  if (syncPollTimer !== null) {
    clearInterval(syncPollTimer)
    syncPollTimer = null
  }
}

async function toggleSyncDiscovery(): Promise<void> {
  if (syncBusy.value) return
  syncBusy.value = true
  try {
    syncDevices.value = syncIsDiscovering.value
      ? await syncDiscoveryStop()
      : await syncDiscoveryStart()
    // 开启发现后启动轮询兜底；关闭则停止
    if (syncIsDiscovering.value) startSyncPolling()
    else stopSyncPolling()
  } catch (error) {
    syncError(error)
  } finally {
    syncBusy.value = false
  }
}

/**
 * 单播探测后直接发起连接：广播不可达时仍可通过手动 IP 完成 SAS 配对。
 * 对端也必须开启设备发现（UDP ack 由发现循环回应）。
 */
async function probeSyncPeer(): Promise<void> {
  const host = syncHostDraft.value.trim()
  if (!host || syncBusy.value) return
  syncBusy.value = true
  try {
    const peer = await syncProbePeer(host)
    const result = await syncConnect(peer.deviceId)
    if (result.status === 'waiting_peer') {
      // 发起方已自动确认；对端会弹出 6 位配对码，点确认即完成配对
      toastStore.info(t('lab.syncResume.waitingPeer', { name: peer.name }))
    } else {
      toastStore.success(
        t('lab.syncResume.probeSuccess', { name: peer.name, address: peer.address }),
      )
    }
    await refreshSyncDevices()
  } catch (error) {
    syncError(error)
  } finally {
    syncBusy.value = false
  }
}

async function connectSyncPeer(peerId: string): Promise<void> {
  if (syncBusy.value) return
  syncBusy.value = true
  try {
    const result = await syncConnect(peerId)
    if (result.status === 'waiting_peer') {
      toastStore.info(t('lab.syncResume.waitingPeer', { name: peerId }))
    }
    await refreshSyncDevices()
  } catch (error) {
    syncError(error)
  } finally {
    syncBusy.value = false
  }
}

async function disconnectSyncPeer(peerId: string): Promise<void> {
  if (syncBusy.value) return
  syncBusy.value = true
  try {
    await syncDisconnect(peerId)
    await refreshSyncDevices()
  } catch (error) {
    syncError(error)
  } finally {
    syncBusy.value = false
  }
}

async function forgetSyncPeer(peerId: string): Promise<void> {
  if (syncBusy.value) return
  syncBusy.value = true
  try {
    await syncForgetPairing(peerId)
    await refreshSyncDevices()
  } catch (error) {
    syncError(error)
  } finally {
    syncBusy.value = false
  }
}

/** 可视化波形样式选项 */
const VIZ_STYLES: { id: VizStyle; key: string }[] = [
  { id: 'bars', key: 'lab.audioVisualizer.styleBars' },
  { id: 'line', key: 'lab.audioVisualizer.styleLine' },
  { id: 'area', key: 'lab.audioVisualizer.styleArea' },
  { id: 'mirror', key: 'lab.audioVisualizer.styleMirror' },
]
/** 可视化显示密度选项 */
const VIZ_DENSITIES: { id: VizDensity; key: string }[] = [
  { id: 'sparse', key: 'lab.audioVisualizer.densitySparse' },
  { id: 'medium', key: 'lab.audioVisualizer.densityMedium' },
  { id: 'dense', key: 'lab.audioVisualizer.densityDense' },
]
/**
 * 可视化停靠位置选项：
 *  - sidebar / toolbar 为运行时测量真实布局得到的区域，四边贴合填满；
 *  - floating 为固定尺寸卡片，可拖动。
 */
const VIZ_DOCKS: { id: VizDock; key: string }[] = [
  { id: 'sidebar', key: 'lab.audioVisualizer.dockSidebar' },
  { id: 'toolbar', key: 'lab.audioVisualizer.dockToolbar' },
  { id: 'floating', key: 'lab.audioVisualizer.dockFloating' },
]

/** 切换停靠形态；离开自由浮动时清掉拖动坐标，回到贴合区域 */
function setVizDock(id: VizDock): void {
  vizDock.value = id
  if (id !== 'floating') vizPos.value = null
}

/** 颜色渐变预设 */
const VIZ_GRADIENTS: { id: VizGradient; key: string }[] = [
  { id: 'aurora', key: 'lab.audioVisualizer.gradAurora' },
  { id: 'sunset', key: 'lab.audioVisualizer.gradSunset' },
  { id: 'mono', key: 'lab.audioVisualizer.gradMono' },
  { id: 'neon', key: 'lab.audioVisualizer.gradNeon' },
  { id: 'ice', key: 'lab.audioVisualizer.gradIce' },
]
/** 线条粗细 */
const VIZ_LINE_WIDTHS: { id: VizLineWidth; key: string }[] = [
  { id: 'thin', key: 'lab.audioVisualizer.lineThin' },
  { id: 'normal', key: 'lab.audioVisualizer.lineNormal' },
  { id: 'thick', key: 'lab.audioVisualizer.lineThick' },
]
/** 动效速度 */
const VIZ_SPEEDS: { id: VizSpeed; key: string }[] = [
  { id: 'slow', key: 'lab.audioVisualizer.speedSlow' },
  { id: 'normal', key: 'lab.audioVisualizer.speedNormal' },
  { id: 'fast', key: 'lab.audioVisualizer.speedFast' },
]
/** 曲线形态（作用于 线条 / 面积） */
const VIZ_CURVES: { id: VizCurve; key: string }[] = [
  { id: 'smooth', key: 'lab.audioVisualizer.curveSmooth' },
  { id: 'straight', key: 'lab.audioVisualizer.curveStraight' },
  { id: 'stepped', key: 'lab.audioVisualizer.curveStepped' },
]

/** 当前组合命中的预设 id；null = 已手动微调（自定义） */
const activePreset = computed(() => matchVizPreset())

/** 风格预设缩略图：每个卡片一个小 canvas，复用 drawWith 实时渲染同一份当前音频（非静态图） */
const thumbCanvases = {} as Record<string, HTMLCanvasElement | null>
const thumbStops: Array<() => void> = []

/** 收集每个预设卡片的 canvas 引用（函数式 ref） */
function setThumbRef(el: unknown, id: string): void {
  thumbCanvases[id] = (el as HTMLCanvasElement | null) ?? null
}

/** 启动所有缩略图循环（按各自预设配置渲染同一份实时音频） */
function startThumbs(): void {
  stopThumbs()
  const dpr = window.devicePixelRatio || 1
  for (const p of VIZ_PRESETS) {
    const c = thumbCanvases[p.id]
    if (!c) continue
    c.width = Math.max(1, Math.round(c.clientWidth * dpr))
    c.height = Math.max(1, Math.round(c.clientHeight * dpr))
    thumbStops.push(startThumbLoop(c, p.config))
  }
}

/** 停止所有缩略图循环 */
function stopThumbs(): void {
  thumbStops.forEach((s) => s())
  thumbStops.length = 0
}

// 功能开启且卡片可见时启动；关闭或离场时停止，避免空转
watch(
  () => lab.isEnabled('audio-visualizer'),
  (on) => {
    if (on) void nextTick(startThumbs)
    else stopThumbs()
  },
)
onMounted(() => {
  if (lab.isEnabled('audio-visualizer')) void nextTick(startThumbs)
})
onUnmounted(stopThumbs)

/* ---------- 实验室·元数据补全：批量校验运行状态（重试按单曲进行） ---------- */
const verifyRunning = ref(false)
/** 校验完成事件的解绑句柄 */
let unlistenVerify: UnlistenFn | undefined

async function refreshVerifyStatus(): Promise<void> {
  const s = await metaVerifyStatus()
  verifyRunning.value = s.running
}

/** 预设列表（对象转数组，便于模板 v-for） */
// 进入实验室页时回显在线校验状态（失败项可在此重试）；
// 后台校验任务完成时实时刷新（library://meta-verify-done）
onMounted(async () => {
  if (lab.isEnabled('enhanced-metadata')) await refreshVerifyStatus()
  if (lab.isEnabled('sync-resume')) {
    void syncLocalIp().then((ip) => { syncLocalIpValue.value = ip })
    void refreshSyncDevices().then(() => {
      // 进入页面时若后端发现已在运行（上次开启后未关闭），恢复轮询与事件监听
      if (syncDevices.value?.discoveryRunning) startSyncPolling()
    })
  }
  if (isTauriRuntime()) {
    unlistenVerify = await listen('library://meta-verify-done', () => {
      void refreshVerifyStatus()
    })
    // 后端发现到新设备 → 立即刷新；这是"双端都显示未发现设备"的核心修复
    unlistenSyncPeers = await listen('sync://peers-changed', () => {
      void refreshSyncDevices(true)
    })
  }
})
onUnmounted(() => {
  unlistenVerify?.()
  unlistenSyncPeers?.()
  stopSyncPolling()
})

</script>

<template>
  <div class="lab">
    <div class="lab__intro">
      {{ t('lab.intro') }}
    </div>

    <!-- 二级分类子导航：按功能逻辑把长页收敛为短页；徽标 = 该分类已开启数量 -->
    <div class="lab__sections" role="tablist" :aria-label="t('lab.section.aria')">
      <button
        v-for="s in SECTIONS"
        :key="s.id"
        type="button"
        class="lab__section"
        :class="{ 'lab__section--active': activeSection === s.id }"
        role="tab"
        :aria-selected="activeSection === s.id"
        @click="activeSection = s.id"
      >
        {{ t(s.labelKey) }}
        <span v-if="sectionEnabledCount(s.id) > 0" class="lab__section-badge">
          {{ sectionEnabledCount(s.id) }}
        </span>
      </button>
    </div>

    <!-- 输出模式 / Bit-Perfect / DSD：设备相关、行为仍在打磨，先留在实验室 -->
    <div v-if="canSelectOutputMode && activeSection === 'output'" class="lab__card">
      <div class="lab__head">
        <div class="lab__meta">
          <div class="lab__name">{{ t('settings.outputModeTitle') }}</div>
          <div class="lab__desc">{{ t('settings.outputModeDesc') }}</div>
        </div>
      </div>
      <div class="lab__group">
        <div class="lab__group-title">{{ t('settings.outputModeLabel') }}</div>
        <div class="lab__modes">
          <button
            v-for="opt in outputModeOptions"
            :key="opt.value"
            class="lab__mode"
            :class="{ 'is-active': outputMode === opt.value }"
            :disabled="opt.disabled || outputModeBusy"
            :title="opt.hint"
            @click="selectOutputMode(opt.value)"
          >
            {{ opt.label }}
          </button>
        </div>
        <p v-if="isWindows() && !asioAvailable" class="lab__hint">
          {{ t('settings.outputModeAsioUnavailable') }}
        </p>
        <p class="lab__hint">{{ t('settings.outputModeHint') }}</p>
      </div>
      <div class="lab__group">
        <div class="lab__group-title">{{ t('settings.outputStatusTitle') }}</div>
        <p class="lab__hint">
          <template v-if="outputStatus && outputStatus.sampleRate > 0">
            {{
              t('settings.outputStatusFormat', {
                rate: outputStatus.sampleRate,
                bits: outputStatus.bitsPerSample,
                channels: outputStatus.channels,
              })
            }}
            ·
            {{
              outputStatus.bitPerfect
                ? t('settings.outputStatusBitPerfect')
                : t('settings.outputStatusNotBitPerfect')
            }}
            <template v-if="!outputStatus.bitPerfect && outputStatus.reason">
              （{{ outputStatus.reason }}）
            </template>
            <template v-if="outputStatus.device">
              · {{ t('settings.outputStatusDevice', { device: outputStatus.device }) }}
            </template>
            <template v-if="outputStatus.dop">
              ·
              {{
                t('settings.outputStatusDop', {
                  dsd: dsdName(outputStatus.dsdRate),
                  rate: outputStatus.sampleRate,
                })
              }}
            </template>
            <template v-if="outputStatus.activeMode !== 'shared'">
              · {{ t('settings.outputStatusFrames', { frames: outputStatus.framesWritten.toLocaleString() }) }}
            </template>
          </template>
          <template v-else>{{ t('settings.outputStatusIdle') }}</template>
        </p>
      </div>
      <div class="lab__group">
        <div class="lab__head lab__head--tight">
          <div class="lab__meta">
            <div class="lab__name lab__name--sub">{{ t('settings.dsdModeTitle') }}</div>
            <div class="lab__desc">{{ t('settings.dsdModeDesc') }}</div>
          </div>
          <label class="lab__switch">
            <input
              type="checkbox"
              class="switch"
              :checked="dsdMode === 'dop'"
              :disabled="dsdBusy || !dsdSupported"
              @change="onToggleDsd"
            />
          </label>
        </div>
        <p class="lab__hint">
          {{ dsdSupported ? t('settings.dsdModeHint') : t('settings.dsdModeUnsupported') }}
        </p>
      </div>
    </div>

    <!-- 从普通播放设置下沉的专业音频项：输出设备 / DSP / 淡化 / 归一化 / 信号链 -->
    <div v-if="activeSection === 'output'" class="lab__card">
      <AdvancedAudioSettings />
    </div>

    <!-- 模块化工作台（桌面小组件）：独立窗口开关，浏览器 / Android 退化为内嵌预览 -->
    <div v-if="activeSection === 'ui'" class="lab__card">
      <div class="lab__head">
        <div class="lab__meta">
          <div class="lab__name">{{ t('lab.workspace.title') }}</div>
          <div class="lab__desc">{{ t('lab.workspace.floatHint') }}</div>
        </div>
        <button class="lab__btn" @click="onToggleWorkspace">
          {{ workspaceWindow.isOpen.value ? t('lab.workspace.hide') : t('lab.workspace.show') }}
        </button>
      </div>
      <p v-if="workspaceOpenFailed" class="lab__hint">{{ t('lab.workspace.openFailed') }}</p>
      <div v-if="workspaceBrowserPreview" class="lab__group">
        <p class="lab__hint">{{ t('lab.workspace.browserPreviewHint') }}</p>
        <WorkspaceView />
      </div>
    </div>

    <!-- 重复曲目检测：元数据 + 音频指纹，仅提示不自动删除 -->
    <div v-if="activeSection === 'library'" class="lab__card">
      <div class="lab__head">
        <div class="lab__meta">
          <div class="lab__name">{{ t('duplicates.title') }}</div>
          <div class="lab__desc">{{ t('duplicates.desc') }}</div>
        </div>
        <button class="lab__btn" :disabled="duplicateScanning" @click="runDuplicateScan">
          {{ duplicateScanning ? t('duplicates.scanning') : t('duplicates.scan') }}
        </button>
      </div>

      <label class="dup-toggle">
        <input v-model="duplicateWithFingerprint" type="checkbox" class="switch" />
        <span class="lab__hint">{{ t('duplicates.withFingerprint') }}</span>
      </label>

      <p v-if="duplicateError" class="lab__hint">{{ duplicateError }}</p>
      <p
        v-else-if="duplicateReport && duplicateReport.groups.length === 0"
        class="lab__hint"
      >
        {{ t('duplicates.empty') }}
      </p>
      <template v-else-if="duplicateReport">
        <p class="lab__hint">
          {{ t('duplicates.groupCount', { count: duplicateReport.groups.length }) }}
        </p>
        <p v-if="duplicateReport.fingerprintLimited" class="lab__hint">
          {{ t('duplicates.limited') }}
        </p>
        <div
          v-for="(group, index) in duplicateReport.groups"
          :key="`dup-${index}`"
          class="dup-group"
        >
          <div class="dup-group__head">
            <span>{{ t('duplicates.groupLabel', { index: index + 1 }) }}</span>
            <span class="dup-group__meta">
              {{ duplicateReason(group.reason) }} · {{ t('duplicates.confidence') }}
              {{ Math.round(group.confidence * 100) }}%
            </span>
          </div>
          <ul class="dup-group__list">
            <li v-for="item in group.tracks" :key="item.id" class="dup-item">
              <span class="dup-item__title">{{ item.title }}</span>
              <span class="dup-item__meta">{{ item.artists.join(' / ') }} · {{ item.album }}</span>
              <span class="dup-item__meta">
                {{ item.format.toUpperCase() }} · {{ formatFileSize(item.fileSize) }}
              </span>
              <span class="dup-item__path" :title="item.filePath">{{ item.filePath }}</span>
            </li>
          </ul>
        </div>
      </template>
    </div>

    <div v-for="f in sectionFeatures" :key="f.id" class="lab__card">
      <div class="lab__head">
        <div class="lab__meta">
          <div class="lab__name">{{ t(f.nameKey) }}</div>
          <div class="lab__desc">{{ t(f.descriptionKey) }}</div>
        </div>

        <!-- 关闭 / 开启（Switch，与 SettingsView 原开关一致） -->
        <label class="lab__switch">
          <input
            type="checkbox"
            class="switch"
            :checked="f.enabled"
            :disabled="isShellRivalDisabled(f.id)"
            @change="onFeatureToggle(f, ($event.target as HTMLInputElement).checked)"
          />
        </label>
      </div>

      <div v-if="f.id === 'enhanced-metadata' && f.enabled" class="lab__group">
        <div class="lab__wallpaper-row">
          <span class="lab__group-title">{{ t('lab.metaVerify') }}</span>
          <span class="lab__hint">{{ verifyRunning ? t('lab.metaVerifyRunning') : t('lab.metaVerifyIdle') }}</span>
        </div>
        <p class="lab__hint">
          {{ t('lab.metaVerifyDesc') }}
        </p>
      </div>

      <!-- 无网同步续播：设备配对 / 续播（冷却策略按内置逻辑自动计算，不暴露选项） -->
      <div v-if="f.id === 'sync-resume' && f.enabled" class="lab__group">
        <!-- Phase 2：设备发现 / 6 位码配对 / 加密连接 -->
        <div class="lab__group">
            <div class="lab__group-title">{{ t('lab.syncResume.devicePairing') }}</div>
            <p class="lab__hint">{{ t('lab.syncResume.devicePairingHint') }}</p>

            <div class="lab__wallpaper-row">
              <span class="lab__hint">
                {{ t('lab.syncResume.localDevice') }}:
                <span class="lab__hint">{{ syncLocalIpValue ?? '—' }}</span>
                {{ syncDevices ? syncDevices.identity.deviceId.slice(0, 12) : t('lab.syncResume.statusIdle') }}
              </span>
              <button class="lab__mode" :disabled="syncBusy" @click="toggleSyncDiscovery">
                {{ t(syncIsDiscovering ? 'lab.syncResume.discoveryStop' : 'lab.syncResume.discoveryStart') }}
              </button>
            </div>
            <p class="lab__hint">
              {{ t(syncIsDiscovering ? 'lab.syncResume.statusDiscovering' : 'lab.syncResume.statusIdle') }}
            </p>

            <p v-if="!syncDevices || syncDevices.peers.length === 0" class="lab__hint">
              {{ t('lab.syncResume.noPeers') }}
            </p>
            <div class="lab__wallpaper-row">
              <input
                v-model="syncHostDraft"
                class="lab__number"
                type="text"
                :placeholder="t('lab.syncResume.hostPlaceholder')"
                @keyup.enter="probeSyncPeer"
              />
              <button
                class="lab__mode"
                :disabled="syncBusy || !syncHostDraft.trim()"
                @click="probeSyncPeer"
              >
                {{ t('lab.syncResume.probe') }}
              </button>
            </div>
            <p class="lab__hint">{{ t('lab.syncResume.probeHint') }}</p>
            <div
              v-for="peer in syncDevices?.peers ?? []"
              :key="peer.deviceId"
              class="lab__wallpaper-row"
            >
              <span class="lab__hint">{{ peer.name }} · {{ peer.deviceId.slice(0, 12) }}</span>
              <span
                v-if="syncConnectedPeerIds.has(peer.deviceId)"
                class="lab__hint lab__resume-badge"
                :title="t('lab.syncResume.deviceBadge')"
                :aria-label="t('lab.syncResume.iconLabel')"
              >
                <Icon name="sync-resume" :size="14" state="active" />
                {{ t('lab.syncResume.paired') }}
              </span>
              <button
                v-else
                class="lab__mode"
                :disabled="syncBusy"
                @click="connectSyncPeer(peer.deviceId)"
              >
                {{ t('lab.syncResume.connect') }}
              </button>
            </div>

            <div class="lab__group-title">{{ t('lab.syncResume.connections') }}</div>
            <p v-if="!syncDevices || syncDevices.connections.length === 0" class="lab__hint">
              {{ t('lab.syncResume.noConnections') }}
            </p>
            <div
              v-for="connection in syncDevices?.connections ?? []"
              :key="connection.peerId"
              class="lab__wallpaper-row"
            >
              <span class="lab__hint">{{ connection.peerName }} · {{ connection.address }}</span>
              <button
                class="lab__mode"
                :disabled="syncBusy"
                @click="disconnectSyncPeer(connection.peerId)"
              >
                {{ t('lab.syncResume.disconnect') }}
              </button>
              <button
                class="lab__mode"
                :disabled="syncBusy"
                @click="forgetSyncPeer(connection.peerId)"
              >
                {{ t('lab.syncResume.forget') }}
              </button>
            </div>

            <!-- 已到达但未处理的续播提议：轻提示 12 秒后消失，这里保留一个常驻接管入口 -->
            <template v-if="(syncDevices?.offers.length ?? 0) > 0">
              <div class="lab__group-title">{{ t('lab.syncResume.offers') }}</div>
              <div
                v-for="offer in syncDevices?.offers ?? []"
                :key="offer.offerId"
                class="lab__wallpaper-row"
              >
                <span class="lab__hint">
                  {{ offer.peerName }} · {{ offer.artists.join(' / ') }} - {{ offer.title }}
                  ({{ formatMs(offer.positionMs) }})
                </span>
                <button class="lab__mode" @click="takeoverSyncOffer(offer)">
                  {{ t('lab.syncResume.takeover') }}
                </button>
              </div>
            </template>
          </div>
      </div>

      <!-- 音频可视化：开启后实时渲染频谱，提供样式 / 密度 / 位置设置 -->
      <div v-else-if="f.id === 'audio-visualizer' && f.enabled" class="lab__group">
        <p class="lab__hint">{{ t('lab.audioVisualizer.desc') }}</p>

        <!-- 风格预设：带缩略图，按外观一眼选取；微调见下方「高级设置」 -->
        <div class="lab__group">
          <div class="lab__group-title">{{ t('lab.audioVisualizer.preset') }}</div>
          <div class="lab__presets">
            <button
              v-for="p in VIZ_PRESETS"
              :key="p.id"
              class="lab__style-preset"
              :class="{ 'lab__style-preset--active': activePreset === p.id }"
              :title="t(p.key)"
              @click="applyVizPreset(p.id)"
            >
              <canvas class="lab__style-preset-pv" :ref="(el) => setThumbRef(el, p.id)" />
              <span class="lab__style-preset-label">{{ t(p.key) }}</span>
            </button>
            <span v-if="!activePreset" class="lab__mode lab__mode--tag">
              {{ t('lab.audioVisualizer.presetCustom') }}
            </span>
          </div>
        </div>

        <div class="lab__group">
          <div class="lab__group-title">{{ t('lab.audioVisualizer.position') }}</div>
          <div class="lab__modes">
            <button
              v-for="a in VIZ_DOCKS"
              :key="a.id"
              class="lab__mode"
              :class="{ 'lab__mode--active': vizDock === a.id }"
              @click="setVizDock(a.id)"
            >
              {{ t(a.key) }}
            </button>
          </div>
          <p class="lab__hint">{{ t('lab.audioVisualizer.dragHint') }}</p>
          <button
            v-if="vizDock === 'floating' && vizPos"
            class="lab__btn"
            @click="vizPos = null"
          >
            {{ t('lab.audioVisualizer.resetPos') }}
          </button>
        </div>

        <!-- 高级设置：默认收起，避免一次铺开 21 个选项 -->
        <details class="lab__adv">
          <summary class="lab__adv-summary">{{ t('lab.audioVisualizer.advanced') }}</summary>
          <div class="lab__adv-body">
            <div class="lab__adv-group">
              <div class="lab__adv-group-title">{{ t('lab.audioVisualizer.advancedAppearance') }}</div>
              <div class="lab__group">
                <div class="lab__group-title">{{ t('lab.audioVisualizer.style') }}</div>
                <div class="lab__modes">
                  <button
                    v-for="s in VIZ_STYLES"
                    :key="s.id"
                    class="lab__mode"
                    :class="{ 'lab__mode--active': vizStyle === s.id }"
                    @click="vizStyle = s.id"
                  >
                    {{ t(s.key) }}
                  </button>
                </div>
              </div>

              <div class="lab__group">
                <div class="lab__group-title">{{ t('lab.audioVisualizer.density') }}</div>
                <div class="lab__modes">
                  <button
                    v-for="d in VIZ_DENSITIES"
                    :key="d.id"
                    class="lab__mode"
                    :class="{ 'lab__mode--active': vizDensity === d.id }"
                    @click="vizDensity = d.id"
                  >
                    {{ t(d.key) }}
                  </button>
                </div>
              </div>

              <div class="lab__group">
                <div class="lab__group-title">{{ t('lab.audioVisualizer.gradient') }}</div>
                <div class="lab__modes">
                  <button
                    v-for="g in VIZ_GRADIENTS"
                    :key="g.id"
                    class="lab__mode"
                    :class="{ 'lab__mode--active': vizGradient === g.id }"
                    @click="vizGradient = g.id"
                  >
                    {{ t(g.key) }}
                  </button>
                </div>
              </div>

              <div class="lab__group">
                <div class="lab__group-title">{{ t('lab.audioVisualizer.lineWidth') }}</div>
                <div class="lab__modes">
                  <button
                    v-for="l in VIZ_LINE_WIDTHS"
                    :key="l.id"
                    class="lab__mode"
                    :class="{ 'lab__mode--active': vizLineWidth === l.id }"
                    @click="vizLineWidth = l.id"
                  >
                    {{ t(l.key) }}
                  </button>
                </div>
              </div>
            </div>

            <div class="lab__adv-group">
              <div class="lab__adv-group-title">{{ t('lab.audioVisualizer.advancedMotion') }}</div>
              <div class="lab__group">
                <div class="lab__group-title">{{ t('lab.audioVisualizer.speed') }}</div>
                <div class="lab__modes">
                  <button
                    v-for="sp in VIZ_SPEEDS"
                    :key="sp.id"
                    class="lab__mode"
                    :class="{ 'lab__mode--active': vizSpeed === sp.id }"
                    @click="vizSpeed = sp.id"
                  >
                    {{ t(sp.key) }}
                  </button>
                </div>
              </div>

              <div class="lab__group">
                <div class="lab__group-title">{{ t('lab.audioVisualizer.curve') }}</div>
                <div class="lab__modes">
                  <button
                    v-for="c in VIZ_CURVES"
                    :key="c.id"
                    class="lab__mode"
                    :class="{ 'lab__mode--active': vizCurve === c.id }"
                    @click="vizCurve = c.id"
                  >
                    {{ t(c.key) }}
                  </button>
                </div>
              </div>
            </div>
          </div>
        </details>
      </div>

      <!-- 网络 NAS：DLNA 发现 / 浏览 / 搜索 + SMB / WebDAV 连接与目录浏览 -->
      <div v-else-if="f.id === 'network-nas' && f.enabled" class="lab__group lab-network">
        <p class="lab__hint">{{ t('lab.networkNas.intro') }}</p>
        <p v-if="isAndroid()" class="lab__hint">{{ t('lab.networkNas.androidHint') }}</p>

        <div class="lab__modes">
          <button
            class="lab__mode"
            :class="{ 'is-active': nasMode === 'dlna' }"
            @click="nasMode = 'dlna'"
          >
            {{ t('lab.networkNas.dlna') }}
          </button>
          <button
            class="lab__mode"
            :class="{ 'is-active': nasMode === 'smb' }"
            @click="nasMode = 'smb'"
          >
            {{ t('lab.networkNas.smb') }}
          </button>
          <button
            class="lab__mode"
            :class="{ 'is-active': nasMode === 'webdav' }"
            @click="nasMode = 'webdav'"
          >
            {{ t('lab.networkNas.webdav') }}
          </button>
        </div>

        <template v-if="nasMode === 'dlna'">
          <div class="lab__wallpaper-row">
            <button class="lab__btn" :disabled="nasBusy" @click="nasDiscover">
              {{ t('lab.networkNas.discover') }}
            </button>
            <span class="lab__hint">{{ t('lab.networkNas.discoverHint') }}</span>
          </div>
          <p v-if="nasError" class="lab-network__error">{{ nasError }}</p>

          <label class="lab-network__field">
            <span>{{ t('lab.networkNas.server') }}</span>
            <select
              class="lab-network__input"
              :value="nasServer?.id ?? ''"
              :disabled="nasBusy || nasServers.length === 0"
              :aria-label="t('lab.networkNas.server')"
              @change="onNasServerChange"
            >
              <option value="" disabled>{{ t('lab.networkNas.selectServer') }}</option>
              <option v-for="server in nasServers" :key="server.id" :value="server.id">
                {{ server.name }} ({{ server.host }})
              </option>
            </select>
          </label>
          <p v-if="nasServers.length === 0 && !nasBusy" class="lab__hint">
            {{ t('lab.networkNas.noServers') }}
          </p>

          <div v-if="nasServer" class="lab-network__toolbar">
            <button class="lab__btn" :disabled="nasBusy" @click="nasBack">
              {{ t('lab.networkNas.back') }}
            </button>
            <input
              v-model="nasSearch"
              class="lab-network__input"
              type="search"
              :placeholder="t('lab.networkNas.searchPlaceholder')"
              :aria-label="t('lab.networkNas.searchPlaceholder')"
              @keyup.enter="nasSearchRun"
            />
            <button
              class="lab__btn"
              :disabled="nasBusy || !nasSearch.trim()"
              @click="nasSearchRun"
            >
              {{ t('lab.networkNas.search') }}
            </button>
          </div>

          <div class="lab-network__list">
            <button
              v-for="node in nasNodes"
              :key="node.uri"
              class="lab-network__item"
              :disabled="nasBusy"
              @click="nasOpen(node)"
            >
              <span class="lab-network__title">{{ node.title || node.uri }}</span>
              <span class="lab-network__meta">
                {{ [node.artist, node.album].filter(Boolean).join(' · ') }}
                {{ node.durationMs ? formatNetworkDuration(node.durationMs) : '' }}
              </span>
              <span class="lab-network__action">
                {{ nasPlayingUri === node.uri
                  ? t('lab.networkNas.playingNow')
                  : node.browsable
                    ? t('lab.networkNas.open')
                    : t('lab.networkNas.play') }}
              </span>
            </button>
            <p v-if="nasNodes.length === 0 && !nasBusy" class="lab__hint">
              {{ t('lab.networkNas.empty') }}
            </p>
          </div>
        </template>

        <template v-else-if="nasMode === 'smb'">
          <div class="lab-network__grid">
            <label class="lab-network__field">
              <span>{{ t('lab.networkNas.host') }}</span>
              <input
                v-model="smbHost"
                class="lab-network__input"
                type="text"
                autocomplete="off"
                :placeholder="t('lab.networkNas.hostPlaceholder')"
                :aria-label="t('lab.networkNas.host')"
              />
            </label>
            <label class="lab-network__field">
              <span>{{ t('lab.networkNas.port') }}</span>
              <input
                v-model.number="smbPort"
                class="lab-network__input"
                type="number"
                min="1"
                max="65535"
                :aria-label="t('lab.networkNas.port')"
              />
            </label>
            <label class="lab-network__field">
              <span>{{ t('lab.networkNas.username') }}</span>
              <input
                v-model="smbUsername"
                class="lab-network__input"
                type="text"
                autocomplete="username"
                :placeholder="t('lab.networkNas.usernamePlaceholder')"
                :aria-label="t('lab.networkNas.username')"
              />
            </label>
            <label class="lab-network__field">
              <span>{{ t('lab.networkNas.password') }}</span>
              <input
                v-model="smbPassword"
                class="lab-network__input"
                type="password"
                autocomplete="current-password"
                :placeholder="t('lab.networkNas.passwordPlaceholder')"
                :aria-label="t('lab.networkNas.password')"
              />
            </label>
          </div>
          <div class="lab__wallpaper-row">
            <button
              class="lab__btn"
              :disabled="smbBusy || !smbHost.trim()"
              @click="smbConnectRun"
            >
              {{ t('lab.networkNas.connect') }}
            </button>
            <button
              class="lab__btn"
              :disabled="smbBusy || !smbShare"
              @click="smbScanRun"
            >
              {{ t('lab.networkNas.scan') }}
            </button>
            <span class="lab__hint">{{ t('lab.networkNas.connectHint') }}</span>
          </div>
          <p v-if="smbError" class="lab-network__error">{{ smbError }}</p>

          <label class="lab-network__field">
            <span>{{ t('lab.networkNas.share') }}</span>
            <select
              class="lab-network__input"
              :value="smbShare?.id ?? ''"
              :disabled="smbBusy || smbShares.length === 0"
              :aria-label="t('lab.networkNas.share')"
              @change="onSmbShareChange"
            >
              <option value="" disabled>{{ t('lab.networkNas.selectShare') }}</option>
              <option v-for="share in smbShares" :key="share.id" :value="share.id">
                {{ share.name }}
              </option>
            </select>
          </label>

          <div v-if="smbShare" class="lab-network__toolbar">
            <button class="lab__btn" :disabled="smbBusy" @click="smbBack">
              {{ t('lab.networkNas.back') }}
            </button>
            <span class="lab__hint">{{ smbPath || t('lab.networkNas.root') }}</span>
          </div>

          <div class="lab-network__list">
            <button
              v-for="node in smbNodes"
              :key="node.uri"
              class="lab-network__item"
              :disabled="smbBusy"
              @click="smbOpen(node)"
            >
              <span class="lab-network__title">{{ node.title || node.uri }}</span>
              <span class="lab-network__meta">{{ node.mime }}</span>
              <span class="lab-network__action">
                {{ smbPlayingUri === node.uri
                  ? t('lab.networkNas.playingNow')
                  : node.browsable
                    ? t('lab.networkNas.open')
                    : t('lab.networkNas.play') }}
              </span>
            </button>
            <p v-if="smbNodes.length === 0 && !smbBusy" class="lab__hint">
              {{ t('lab.networkNas.empty') }}
            </p>
          </div>
        </template>

        <template v-else>
          <div class="lab-network__grid">
            <label class="lab-network__field lab-network__field--wide">
              <span>{{ t('lab.networkNas.webdavUrl') }}</span>
              <input
                v-model="webdavUrl"
                class="lab-network__input"
                type="url"
                autocomplete="off"
                :placeholder="t('lab.networkNas.webdavUrlPlaceholder')"
                :aria-label="t('lab.networkNas.webdavUrl')"
              />
            </label>
            <label class="lab-network__field">
              <span>{{ t('lab.networkNas.username') }}</span>
              <input
                v-model="webdavUsername"
                class="lab-network__input"
                type="text"
                autocomplete="username"
                :placeholder="t('lab.networkNas.usernamePlaceholder')"
                :aria-label="t('lab.networkNas.username')"
              />
            </label>
            <label class="lab-network__field">
              <span>{{ t('lab.networkNas.password') }}</span>
              <input
                v-model="webdavPassword"
                class="lab-network__input"
                type="password"
                autocomplete="current-password"
                :placeholder="t('lab.networkNas.passwordPlaceholder')"
                :aria-label="t('lab.networkNas.password')"
              />
            </label>
          </div>
          <label class="lab-network__check">
            <input v-model="webdavAllowInsecure" type="checkbox" />
            <span>{{ t('lab.networkNas.webdavAllowInsecure') }}</span>
          </label>
          <div class="lab__wallpaper-row">
            <button
              class="lab__btn"
              :disabled="webdavBusy || !webdavUrl.trim()"
              @click="webdavConnectRun"
            >
              {{ t('lab.networkNas.webdavConnect') }}
            </button>
            <button
              class="lab__btn"
              :disabled="webdavBusy || !webdavUrl.trim()"
              @click="webdavScanRun"
            >
              {{ t('lab.networkNas.scan') }}
            </button>
            <span class="lab__hint">{{ t('lab.networkNas.webdavHint') }}</span>
          </div>
          <p v-if="webdavError" class="lab-network__error">{{ webdavError }}</p>

          <div v-if="webdavCurrentUrl" class="lab-network__toolbar">
            <button class="lab__btn" :disabled="webdavBusy" @click="webdavBack">
              {{ t('lab.networkNas.back') }}
            </button>
            <span class="lab__hint">{{ webdavCurrentUrl }}</span>
          </div>

          <div class="lab-network__list">
            <button
              v-for="node in webdavNodes"
              :key="node.uri"
              class="lab-network__item"
              :disabled="webdavBusy"
              @click="webdavOpen(node)"
            >
              <span class="lab-network__title">{{ node.title || node.uri }}</span>
              <span class="lab-network__meta">{{ node.mime }}</span>
              <span class="lab-network__action">
                {{ webdavPlayingUri === node.uri
                  ? t('lab.networkNas.playingNow')
                  : node.browsable
                    ? t('lab.networkNas.open')
                    : t('lab.networkNas.play') }}
              </span>
            </button>
            <p v-if="webdavNodes.length === 0 && !webdavBusy" class="lab__hint">
              {{ t('lab.networkNas.empty') }}
            </p>
          </div>
        </template>
      </div>

      <!-- 喜马拉雅 XM：用户自行选择本地 .xm 缓存，本地解密为临时 M4A 后播放 -->
      <div v-else-if="f.id === 'ximalaya-xm' && f.enabled" class="lab__group">
        <p class="lab__hint">{{ t('lab.ximalayaXm.intro') }}</p>
        <div class="lab__wallpaper-row">
          <button class="lab__btn" :disabled="ximalayaBusy" @click="playXimalayaFile">
            {{ ximalayaBusy ? t('lab.ximalayaXm.loading') : t('lab.ximalayaXm.select') }}
          </button>
          <span v-if="ximalayaFile" class="lab__hint" :title="ximalayaFile">
            {{ t('lab.ximalayaXm.selected', { name: displayFileName(ximalayaFile) }) }}
          </span>
        </div>
      </div>

      <!-- 未实现的占位功能提示（已实现 / 已毕业的功能已排除） -->
      <div
        v-else-if="
          f.id !== 'equalizer' &&
          f.id !== 'enhanced-metadata' &&
          f.id !== 'audio-visualizer' &&
          f.id !== 'tray-release-memory' &&
          f.id !== 'network-nas' &&
          f.id !== 'ximalaya-xm'
        "
        class="lab__wip"
      >
        {{ t('lab.wip') }}
      </div>
    </div>

    <!-- 分类空态：如非 Windows 平台的「系统与性能」 -->
    <p v-if="!sectionHasContent" class="lab__hint">{{ t('lab.section.empty') }}</p>
  </div>
</template>

<style scoped>
.lab {
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.lab__intro {
  color: var(--color-text-secondary, #9aa4b2);
  font-size: 13px;
  line-height: 1.5;
}

/* 二级分类子导航：chip 行，激活态用品牌色描边 + 选中背景 */
.lab__sections {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.lab__section {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 6px 12px;
  font-size: 12.5px;
  line-height: 1.4;
  color: var(--color-text-secondary, #9aa4b2);
  background-color: transparent;
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.08));
  border-radius: 999px;
  cursor: pointer;
  transition: var(--transition-colors, color 0.15s ease, border-color 0.15s ease);
}

.lab__section:hover {
  color: var(--color-text-primary, inherit);
  border-color: var(--color-brand, currentColor);
}

.lab__section:focus-visible {
  outline: none;
  box-shadow: var(--shadow-focus, 0 0 0 2px var(--color-brand, currentColor));
}

.lab__section--active {
  font-weight: 600;
  color: var(--color-brand, inherit);
  background-color: var(--color-bg-selected, transparent);
  border-color: var(--color-brand, currentColor);
}

/* 已开启数量徽标：提示该分类下有正在生效的功能 */
.lab__section-badge {
  min-width: 16px;
  padding: 0 5px;
  font-size: 11px;
  line-height: 16px;
  text-align: center;
  color: var(--color-text-primary, inherit);
  background-color: var(--color-bg-hover, rgba(255, 255, 255, 0.1));
  border-radius: 999px;
}
.dup-toggle {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 8px;
}

.dup-group {
  margin-top: 10px;
  padding: 10px 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
}

.dup-group__head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 6px;
  font-size: 12.5px;
  font-weight: 600;
}

.dup-group__meta {
  font-weight: 400;
  color: var(--text-muted);
}

.dup-group__list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.dup-item {
  display: grid;
  grid-template-columns: minmax(120px, 1.4fr) minmax(120px, 1.2fr) 110px;
  gap: 8px;
  font-size: 12px;
  color: var(--text-muted);
}

.dup-item__title {
  color: var(--text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.dup-item__path {
  grid-column: 1 / -1;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 11px;
  opacity: 0.75;
  word-break: break-all;
}

.lab__card {
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.08));
  border-radius: 10px;
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.lab__head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}
.lab__name {
  font-weight: 600;
}
.lab__desc {
  color: var(--color-text-secondary, #9aa4b2);
  font-size: 12px;
  margin-top: 4px;
}
/* 关闭 / 开启（Switch，与 SettingsView 一致） */
.lab__switch {
  display: inline-flex;
  flex: 0 0 auto;
  align-items: center;
  margin-top: 2px;
}

/* 开关（与 SettingsView .switch 保持一致） */
.switch {
  position: relative;
  flex: 0 0 auto;
  width: 38px;
  height: 22px;
  margin: 0;
  appearance: none;
  -webkit-appearance: none;
  background-color: var(--color-bg-hover, rgba(255, 255, 255, 0.06));
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.14));
  border-radius: 999px;
  cursor: pointer;
  transition: background-color 0.2s ease;
}
.switch::after {
  content: '';
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  background-color: var(--color-text-inverse, #fff);
  border-radius: 999px;
  transition: transform 0.2s ease;
}
.switch:checked {
  background-color: var(--color-brand-solid, #7a95ff);
  border-color: var(--color-brand-solid, #7a95ff);
}
.switch:checked::after {
  transform: translateX(16px);
}
.switch:disabled {
  cursor: not-allowed;
}
.switch:focus-visible {
  outline: 2px solid var(--color-focus-ring, #7a95ff);
  outline-offset: 2px;
}
.lab__theme {
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.lab__submodule {
  display: flex;
  flex-direction: column;
  gap: 12px;
  margin-top: 4px;
  padding-top: 14px;
  border-top: 1px dashed var(--color-border, rgba(255, 255, 255, 0.12));
}
.lab__group {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.lab__group-title {
  font-size: 12px;
  font-weight: 600;
  color: var(--color-text-secondary, #9aa4b2);
}
.lab__modes {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
}
.lab__mode {
  font-size: 12px;
  padding: 6px 12px;
  border-radius: 999px;
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.14));
  background: transparent;
  color: var(--color-text-primary, #fff);
  cursor: pointer;
}
.lab__mode:hover:not(:disabled) {
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.12));
}
.lab__mode--active {
  border-color: var(--color-brand, #7a95ff);
  color: var(--color-brand, #7a95ff);
}
.lab__mode--todo {
  opacity: 0.45;
  cursor: not-allowed;
}
/* 数字输入（无网同步续播：冷却天数 / 有效收听时长秒数） */
.lab__number {
  width: 84px;
  padding: 4px 8px;
  border-radius: 6px;
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.14));
  background: var(--color-bg-secondary, rgba(255, 255, 255, 0.04));
  color: var(--color-text-primary, #fff);
  font-size: 12px;
  text-align: right;
}
.lab__number:focus {
  outline: none;
  border-color: var(--color-brand, #7a95ff);
}
/* 「自定义」标签：只是状态提示，不可点击 */
.lab__mode--tag {
  cursor: default;
  border-style: dashed;
  color: var(--color-text-secondary, #9aa4b2);
}
/* 高级设置：默认收起，展开后与普通分组同构 */
.lab__adv {
  border-top: 1px solid var(--color-border, rgba(255, 255, 255, 0.12));
  padding-top: 10px;
}
.lab__adv-summary {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  font-weight: 600;
  color: var(--color-text-secondary, #9aa4b2);
  cursor: pointer;
  list-style: none;
  user-select: none;
}
.lab__adv-summary::-webkit-details-marker {
  display: none;
}
.lab__adv-summary::after {
  content: '▾';
  font-size: 10px;
  transition: transform 0.15s ease;
}
.lab__adv[open] .lab__adv-summary::after {
  transform: rotate(180deg);
}
.lab__adv-body {
  display: flex;
  flex-direction: column;
  gap: 0;
  padding-top: 12px;
}
.lab__adv-group {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.lab__adv-group + .lab__adv-group {
  margin-top: 14px;
  padding-top: 14px;
  border-top: 1px dashed var(--color-border, rgba(255, 255, 255, 0.12));
}
.lab__adv-group-title {
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.04em;
  color: var(--color-text-secondary, #9aa4b2);
}
.lab__hint {
  margin: 0;
  font-size: 12px;
  color: var(--color-text-secondary, #9aa4b2);
}
.lab__resume-badge {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.lab__warn {
  color: #fbbf24;
}
.lab__swatches {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
}
.lab__swatch {
  width: 26px;
  height: 26px;
  border-radius: 50%;
  border: 2px solid transparent;
  cursor: pointer;
  padding: 0;
}
.lab__swatch--active {
  border-color: var(--color-text-primary, #fff);
}
.lab__custom {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  color: var(--color-text-secondary, #9aa4b2);
}
.lab__wip {
  font-size: 12px;
  color: var(--color-text-secondary, #9aa4b2);
}
.lab__wallpaper {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding-top: 2px;
}
.lab__wallpaper-row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.lab__wallpaper-state {
  font-size: 12px;
  color: var(--color-text-secondary, #9aa4b2);
}
.lab__radio--sm .lab__radio-item {
  padding: 3px 10px;
  font-size: 12px;
}
.lab__btn {
  font-size: 12px;
  padding: 5px 12px;
  border-radius: 6px;
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.14));
  background: transparent;
  color: var(--color-text-primary, #fff);
  cursor: pointer;
}
.lab__btn:hover:not(:disabled) {
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.12));
}
.lab__btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
.lab__btn--danger {
  color: #f87171;
  border-color: rgba(248, 113, 113, 0.4);
}
/* 实验室·网络 NAS 面板 */
.lab-network {
  gap: 10px;
}
.lab-network__grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
  gap: 8px;
}
.lab-network__field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 12px;
  color: var(--color-text-secondary, #9aa4b2);
}
.lab-network__field--wide {
  grid-column: 1 / -1;
}
.lab-network__check {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--color-text-secondary, #9aa4b2);
  cursor: pointer;
}
.lab-network__input {
  width: 100%;
  box-sizing: border-box;
  font-size: 12px;
  padding: 6px 8px;
  border-radius: 6px;
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.14));
  background: var(--color-bg-elevated, rgba(255, 255, 255, 0.04));
  color: var(--color-text-primary, #fff);
}
.lab-network__toolbar {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.lab-network__toolbar .lab-network__input {
  flex: 1 1 180px;
}
.lab-network__list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  max-height: 280px;
  overflow-y: auto;
}
.lab-network__item {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: 2px 10px;
  text-align: left;
  padding: 7px 10px;
  border-radius: 6px;
  border: 1px solid transparent;
  background: var(--color-bg-elevated, rgba(255, 255, 255, 0.04));
  color: var(--color-text-primary, #fff);
  cursor: pointer;
}
.lab-network__item:hover:not(:disabled) {
  border-color: var(--color-brand, #7a95ff);
}
.lab-network__item:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}
.lab-network__title {
  font-size: 13px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.lab-network__meta {
  grid-column: 1;
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
}
.lab-network__action {
  grid-column: 2;
  grid-row: 1 / span 2;
  align-self: center;
  font-size: 11px;
  color: var(--color-brand, #7a95ff);
  white-space: nowrap;
}
.lab-network__error {
  font-size: 12px;
  color: #f87171;
}
/* 输出模式三选一（共享 / WASAPI 独占 / ASIO） */
.lab__modes {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
}
.lab__mode {
  font-size: 12px;
  padding: 6px 14px;
  border-radius: 6px;
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.14));
  background: transparent;
  color: var(--color-text-primary, #fff);
  cursor: pointer;
}
.lab__mode:hover:not(:disabled) {
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.12));
}
.lab__mode.is-active {
  border-color: var(--color-brand, #7a95ff);
  background: var(--color-brand-subtle, rgba(122, 149, 255, 0.16));
}
.lab__mode:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.lab__head--tight {
  margin-top: 2px;
}
.lab__name--sub {
  font-size: 13px;
}
.lab__presets {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
}
.lab__preset {
  position: relative;
  width: 84px;
  height: 46px;
  border-radius: 8px;
  border: 2px solid transparent;
  cursor: pointer;
  overflow: hidden;
  background-color: var(--color-bg-base, #1a1d24);
}
.lab__preset--active {
  border-color: var(--color-brand, #7a95ff);
}
.lab__preset-label {
  position: absolute;
  left: 6px;
  bottom: 4px;
  font-size: 11px;
  font-weight: 600;
  color: #fff;
  text-shadow: 0 1px 2px rgba(0, 0, 0, 0.6);
}
.lab__preset--chip {
  width: auto;
  height: auto;
  min-width: 56px;
  padding: 7px 12px;
  font-size: 12px;
  background: transparent;
  color: var(--color-text-primary, #fff);
}
.lab__preset--chip .lab__preset-label {
  position: static;
}
/* 音频可视化·风格预设卡片（缩略图 + 名称） */
.lab__style-preset {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  width: 78px;
  padding: 8px 6px 6px;
  border-radius: 12px;
  border: 1px solid var(--color-border, rgba(255, 255, 255, 0.14));
  background: transparent;
  color: var(--color-text-primary, #fff);
  cursor: pointer;
}
.lab__style-preset--active {
  border-color: var(--color-brand, #7a95ff);
  color: var(--color-brand, #7a95ff);
}
.lab__style-preset-pv {
  display: block;
  width: 72px;
  height: 32px;
  border-radius: 6px;
  overflow: hidden;
  background: var(--color-bg-base, #1a1d24);
}
.lab__style-preset-pv svg {
  display: block;
  width: 100%;
  height: 100%;
}
.lab__style-preset-label {
  font-size: 11px;
  font-weight: 600;
}

/* 实验室·均衡器 */
.lab__eq {
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.lab__link {
  margin-left: 8px;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--color-primary, #5b8cff);
  font-size: 12px;
  cursor: pointer;
}
.lab__link:hover {
  text-decoration: underline;
}
.lab__bands {
  display: flex;
  gap: 10px;
  /* 10 段竖向并排；容器过窄时横向滚动，避免滑块被挤压变形 */
  overflow-x: auto;
  padding: 4px 0 6px;
}
.lab__band {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  /* 等分宽度，窄屏下不低于可拖动宽度 */
  flex: 1 1 0;
  min-width: 32px;
}
.lab__slider {
  /*
   * 竖向滑块（EQ 惯例：向上拖 = 提升增益）。
   *
   * 仅使用标准的 `writing-mode`：它把 range 的行内轴转为垂直方向。默认行内轴
   * 自上而下，即**最小值在上**，与 EQ 惯例相反，故再用 `direction: rtl` 反转
   * 行内轴，使**最大值在上**。不再使用已废弃的 `appearance: slider-vertical`。
   */
  writing-mode: vertical-lr;
  direction: rtl;
  width: 22px;
  height: 150px;
  accent-color: var(--color-primary, #5b8cff);
  cursor: pointer;
}
.lab__band-freq {
  font-size: 11px;
  color: var(--color-text-secondary, #9aa4b2);
}
.lab__band-gain {
  font-size: 11px;
  /* 等宽数字：拖动时数值不跳动 */
  font-variant-numeric: tabular-nums;
  color: var(--color-text-secondary, #9aa4b2);
}

/* ---- Android 原生悬浮歌词外观配置 ---- */
.fl-settings {
  display: flex;
  flex-direction: column;
  gap: var(--space-3, 12px);
  margin-top: var(--space-3, 12px);
  padding: var(--space-3, 12px);
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.08));
  border-radius: var(--radius-md, 10px);
  background-color: var(--color-bg-surface, rgba(255, 255, 255, 0.02));
}
.fl-settings__row {
  display: grid;
  grid-template-columns: 84px 1fr 56px;
  align-items: center;
  gap: var(--space-3, 12px);
  font-size: var(--font-size-sm, 13px);
  color: var(--color-text-primary, #e6e9ef);
}
.fl-settings__label {
  white-space: nowrap;
}
.fl-settings__val {
  text-align: right;
  font-variant-numeric: tabular-nums;
  color: var(--color-text-secondary, #9aa4b2);
}
.fl-settings__row input[type='range'] {
  width: 100%;
  accent-color: var(--color-accent, #4f8cff);
}
.fl-settings__row input[type='color'] {
  width: 40px;
  height: 26px;
  padding: 0;
  border: 1px solid var(--color-border-subtle, rgba(255, 255, 255, 0.12));
  border-radius: var(--radius-sm, 6px);
  background: transparent;
  cursor: pointer;
}

/* --------------------------------------------------------------------------
   窄屏适配：LabView 是内嵌在「设置 → 高级」里的长配置页，触屏外壳与窄档桌面
   下内容区可能只有 300~480px。原本各 flex 行虽会 wrap，但子导航 chip 会堆成
   多行、网络表单 minmax(150px) 会挤压、长按钮文字会撑破行宽。此处统一收紧。
   -------------------------------------------------------------------------- */
@media (max-width: 640px) {
  .lab {
    gap: 10px;
  }

  /* 六个子导航改为横向滚动的单行 chip，避免堆三行吃掉首屏 */
  .lab__sections {
    flex-wrap: nowrap;
    overflow-x: auto;
    scrollbar-width: none;
    -webkit-overflow-scrolling: touch;
    padding-bottom: 2px;
  }
  .lab__sections::-webkit-scrollbar {
    display: none;
  }
  .lab__section {
    flex: 0 0 auto;
    white-space: nowrap;
  }

  /* 网络表单单列：150px 的 auto-fit 在窄内容区会挤成两列小输入框 */
  .lab-network__grid {
    grid-template-columns: minmax(0, 1fr);
  }
  .lab-network__toolbar .lab-network__input {
    flex-basis: 100%;
  }

  /* 行布局元素允许收缩，长按钮文字省略而不是撑破容器 */
  .lab__wallpaper-row {
    gap: 6px;
  }
  .lab__wallpaper-row > * {
    min-width: 0;
  }
  .lab__btn,
  .lab__mode,
  .lab__section {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* 触屏热区下限：配置按钮保持 ≥40px 高，避免小屏误触 */
  .lab__btn,
  .lab__mode {
    min-height: 40px;
  }
}

/* 极窄内容区（如右面板内嵌 + 折叠侧栏叠加）：进一步降密度 */
@media (max-width: 420px) {
  .lab__intro {
    font-size: 12px;
  }
  .lab__modes {
    gap: 6px;
  }
  .lab-network__grid {
    gap: 6px;
  }
}
</style>
