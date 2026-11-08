/**
 * Android 媒体库目录访问（SAF）服务。
 *
 * 桌面版：settings.libraryDirs 存绝对路径白名单，后端递归 read_dir 扫描。
 * Android：分区存储下公共目录不可遍历，改由系统目录选择器授权 treeUri，
 * Kotlin 插件把音频镜像到应用内部缓存目录，前端把该目录加入白名单后
 * 仍复用既有 library_scan / rodio 链路。
 */
import { callCommand } from './ipc'
import { isAndroid, STORAGE_KEY_PREFIX } from '../utils/platform'

export interface SafRoot {
  treeUri: string
  displayName: string
  rootPath: string
  fileCount: number
}

export interface SafSyncResult {
  roots: SafRoot[]
  fileCount: number
}

/**
 * 目录选择 / 镜像可能很慢，但**不能无限等待**。
 *
 * 过去这里用 `timeoutMs: 0`（永不超时）：一旦插件侧异常或系统选择器被回收，
 * 前端 Promise 永久挂起，按钮一直禁用、界面毫无变化，用户感知就是「黑屏 / 卡死」。
 * 现在给 10 分钟上限；超时只解除前端等待（后端任务不取消），迟到结果仍会由
 * 下一次扫描纠正，但至少状态能回到可操作态并给出明确错误。
 */
const SYNC_TIMEOUT = { timeoutMs: 10 * 60 * 1000 } as const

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

/** 系统目录选择器被用户主动取消（Kotlin 侧 reject 的文案） */
export function isPickerCancelled(error: unknown): boolean {
  const raw = error instanceof Error ? error.message : String(error ?? '')
  return /cancelled|canceled|user cancel/i.test(raw)
}

/** 打开系统目录选择器并完成首次镜像；用户取消返回 null，真实错误抛出供 UI 提示 */
export async function pickLibraryTree(): Promise<SafRoot | null> {
  if (!isAndroid()) return null
  try {
    const root = await callCommand<SafRoot>('android_pick_library_tree', undefined, SYNC_TIMEOUT)
    rememberTree(root.rootPath, root.treeUri)
    return root
  } catch (error) {
    // 取消是正常路径；其余（授权被回收、插件异常、镜像失败）过去被静默吞掉，
    // 用户只看到「点了没反应」，现在交回调用方给出明确提示。
    if (isPickerCancelled(error)) return null
    throw error
  }
}

/** 重新同步所有已授权目录树，返回最新镜像目录列表 */
export async function syncLibraryTrees(): Promise<SafSyncResult> {
  const result = await callCommand<SafSyncResult>('android_sync_library', undefined, SYNC_TIMEOUT)
  for (const root of result.roots) rememberTree(root.rootPath, root.treeUri)
  return result
}

/** 撤销目录树授权并清理镜像缓存 */
export async function releaseLibraryTree(treeUri: string): Promise<void> {
  await callCommand<void>('android_release_library_tree', { treeUri }, SYNC_TIMEOUT)
}
