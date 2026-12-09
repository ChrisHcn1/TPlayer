/**
 * Android 媒体库目录服务。
 *
 * 桌面版：settings.libraryDirs 存绝对路径白名单，后端递归 read_dir 扫描。
 * 授权：**一次性全局授权**——安装后首次启动（或新设备首次加载）由 native 层完成
 * 一次，之后不再自动弹出任何授权提示；权限已授予时所有目录操作完全无中断。
 * 不再有「按目录逐一申请/撤销授权」的概念，本服务内所有方法都不触发授权弹窗。
 *
 * 目录：默认调用 Android 系统自身的目录选择器（DocumentsUI）选目录，交互与系统
 * 文件管理器一致；无 DocumentsUI 的车机 / 精简 ROM 自动回退应用内目录浏览器。
 * 系统选择器只负责「选哪个目录」，不申请逐目录授权、不复制文件。
 * 直接把用户所选目录的真实绝对路径加入白名单；Rust 扫描与解码
 *（lofty / symphonia / 进程内 ffmpeg）都直接读原文件，
 * **不再复制（镜像）到应用内部存储**。
 */
import { callCommand } from './ipc'
import { isAndroid, STORAGE_KEY_PREFIX } from '../utils/platform'

export interface SafRoot {
  treeUri: string
  displayName: string
  rootPath: string
  fileCount: number
  /** A-03：目录暂不可读（未挂载 / 权限瞬时丢失）——保留在清单中，不删除 */
  unreadable?: boolean
}

export interface SafSyncResult {
  roots: SafRoot[]
  fileCount: number
}

export interface StorageRoot {
  path: string
  name: string
  removable: boolean
}

export interface ChildDir {
  name: string
  path: string
  hasChildren: boolean
}

/** Android 存储访问能力（按 SDK 版本分层）。 */
export interface StorageAccessInfo {
  sdkInt: number
  /** "legacy"(<29) | "scoped-legacy-read"(==29, Android 10) | "scoped-manage"(>=30) */
  mode: 'legacy' | 'scoped-legacy-read' | 'scoped-manage' | string
  readGranted: boolean
  allFilesGranted: boolean
  canRequestAllFiles: boolean
}

export interface AllFilesAccessResult {
  granted: boolean
  /** 该权限在当前系统版本是否适用（仅 Android 11+ 为 true） */
  applicable?: boolean
}

/**
 * 目录选择 / 镜像可能很慢，但**不能无限等待**。
 *
 * 过去这里用 `timeoutMs: 0`（永不超时）：一旦插件侧异常或系统选择器被回收，
 * 前端 Promise 永久挂起，按钮一直禁用、界面毫无变化，用户感知就是「黑屏 / 卡死」。
 * 现在给 30 分钟上限；超时只解除前端等待（后端任务不取消），迟到结果仍会由
 * 下一次扫描纠正，但至少状态能回到可操作态并给出明确错误。
 * 目录里包含 SACD ISO（单张可达数 GB）时镜像明显更久，10 分钟容易误判为卡死。
 */
const SYNC_TIMEOUT = { timeoutMs: 30 * 60 * 1000 } as const

const TREE_MAP_KEY = `${STORAGE_KEY_PREFIX}.saf.treeMap`

type TreeMap = Record<string, string>

function readTreeMap(): TreeMap {
  try {
    const raw = localStorage.getItem(TREE_MAP_KEY)
    return raw ? (JSON.parse(raw) as TreeMap) : {}
  } catch {
    return {}
  }
}

function writeTreeMap(map: TreeMap): void {
  try {
    localStorage.setItem(TREE_MAP_KEY, JSON.stringify(map))
  } catch {
    // 存储不可用时不影响本次会话使用
  }
}

/** 记住「镜像目录 → treeUri」，移除目录时据此撤销系统授权 */
export function rememberTree(rootPath: string, treeUri: string): void {
  const map = readTreeMap()
  map[rootPath] = treeUri
  writeTreeMap(map)
}

export function treeUriFor(rootPath: string): string | null {
  return readTreeMap()[rootPath] ?? null
}

export function forgetTree(rootPath: string): string | null {
  const map = readTreeMap()
  const uri = map[rootPath] ?? null
  if (uri) {
    delete map[rootPath]
    writeTreeMap(map)
  }
  return uri
}

/** 重新同步「已选目录清单」，返回最新目录列表（不触发任何授权流程） */
export async function syncLibraryTrees(): Promise<SafSyncResult> {
  const result = await callCommand<SafSyncResult>('android_sync_library', undefined, SYNC_TIMEOUT)
  for (const root of result.roots) rememberTree(root.rootPath, root.treeUri)
  return result
}

/** 同步原生侧「已选目录清单」（不撤销任何全局权限、不删除用户文件） */
export async function releaseLibraryTree(treeUri: string): Promise<void> {
  await callCommand<void>('android_release_library_tree', { treeUri }, SYNC_TIMEOUT)
}

/** 列出本机与外置存储卷（含 U 盘 / 移动硬盘），作为目录选择器的根。 */
export async function listStorageRoots(): Promise<StorageRoot[]> {
  const result = await callCommand<{ roots: StorageRoot[] }>('android_list_storage_roots', undefined, SYNC_TIMEOUT)
  return result.roots ?? []
}

/** 列出某个目录下的直接子目录（一层），供逐级浏览。 */
export async function listChildDirs(parent: string): Promise<ChildDir[]> {
  const result = await callCommand<{ dirs: ChildDir[] }>('android_list_child_dirs', { parent }, SYNC_TIMEOUT)
  return result.dirs ?? []
}

/** 把用户勾选的多个本地目录加入曲库（直接使用真实路径，不复制），返回各自的根信息。 */
export async function importLocalDirs(dirs: string[]): Promise<SafRoot[]> {
  const result = await callCommand<{ roots: SafRoot[] }>('android_import_local_dirs', { dirs }, SYNC_TIMEOUT)
  for (const root of result.roots ?? []) rememberTree(root.rootPath, root.treeUri)
  return result.roots ?? []
}

/** 常见音乐目录名（小写比较）；只认这些已知名字，绝不整盘扫描。 */
const DEFAULT_MUSIC_DIR_NAMES = ['music', 'songs', 'my music', '音乐', '歌曲']

/**
 * Android 首次启动自动发现音乐目录。
 *
 * 仅在 settings.libraryDirs 为空时调用：列出主存储卷的直接子目录，挑出常见音乐目录名
 * （Music / Songs / 音乐 等）后直接导入真实路径。不存在则不导入——
 * `android_import_local_dirs` 只把本次成功导入的目录**并集**进原生清单
 *（A-03 已改覆盖为并集），传空列表会被命令直接拒绝、不影响历史记录。
 */
export async function discoverDefaultMusicDirs(): Promise<SafRoot[]> {
  if (!isAndroid()) return []
  const roots = await listStorageRoots()
  const primary = roots.find((r) => !r.removable) ?? roots[0]
  if (!primary) return []
  const children = await listChildDirs(primary.path)
  const matched = children.filter((child) =>
    DEFAULT_MUSIC_DIR_NAMES.includes(child.name.trim().toLowerCase()),
  )
  if (matched.length === 0) return []
  return await importLocalDirs(matched.map((child) => child.path))
}

/** 只读查询存储访问能力/权限状态（按 Android 版本分层），不触发任何授权弹窗。 */
export async function getStorageAccessInfo(): Promise<StorageAccessInfo | null> {
  if (!isAndroid()) return null
  try {
    return await callCommand<StorageAccessInfo>('android_storage_access_info')
  } catch {
    return null
  }
}

/** 系统目录选择器（DocumentsUI）是否可用；车机 / 精简 ROM 常裁掉该组件。 */
export interface SystemPickerAvailability {
  available: boolean
}

/** 只读查询系统目录选择器是否可用，异常时按「不可用」处理以便前端直接回退。 */
export async function systemPickerAvailable(): Promise<boolean> {
  try {
    const result = await callCommand<SystemPickerAvailability>('android_system_picker_available')
    return result.available === true
  } catch {
    return false
  }
}

/** 打开 Android 系统自带的目录选择器，返回所选目录的真实路径信息。 */
export async function pickLibraryTree(): Promise<SafRoot> {
  return await callCommand<SafRoot>('android_pick_library_tree', undefined, SYNC_TIMEOUT)
}

function errorText(cause: unknown): string {
  if (typeof cause === 'string') return cause
  const message = (cause as { message?: unknown } | null)?.message
  return typeof message === 'string' ? message : String(cause ?? '')
}

/** 用户在系统选择器里按了返回：静默，不提示错误。 */
export function isPickerCancelled(cause: unknown): boolean {
  return /picker cancelled/i.test(errorText(cause))
}

/** 无 DocumentsUI / 该 provider 无法映射真实路径：自动回退应用内目录浏览器。 */
export function isSystemPickerUnavailable(cause: unknown): boolean {
  return /system picker unavailable|unsupported tree uri|unreadable tree dir|picker already open|failed to open system picker/i.test(
    errorText(cause),
  )
}

/**
 * 用户主动打开系统存储权限设置（设置页手动兜底入口，**仅在用户点击时调用**）。
 * 首次启动的一次性全局授权不经过这里；目录选择器不调用本方法。
 * Android 11+ 打开「所有文件访问」，Android 10 及以下打开应用权限页。
 */
export async function requestAllFilesAccess(): Promise<AllFilesAccessResult> {
  const result = await callCommand<AllFilesAccessResult>('android_request_all_files_access', undefined, SYNC_TIMEOUT)
  return { granted: result.granted === true, applicable: result.applicable !== false }
}
