/**
 * 桌面小组件布局持久化服务（appDataDir/layout.json）
 *
 * 约束（与 services/ipc.ts 一致）：
 *  - 命令调用一律经 callCommand 走后端，前端不直接 import @tauri-apps/api 的 invoke；
 *  - 非 Tauri 环境（浏览器预览 / Android）安全降级：读返回 null、写直接跳过。
 *
 * 为什么不直接用 localStorage：
 *  - 桌面小组件是**多个独立 WebView 窗口**共用的布局，localStorage 只绑定单个
 *    渲染进程的文件域，多窗口下并不可靠（WebView2 各自的 user data 目录）；
 *  - 布局文件放在 appDataDir 后由后端统一持有，任何窗口都能读写同一份布局，
 *    也是「恢复上次摆放」的唯一可靠来源。
 *
 * Tauri v2 的命令参数按 **Rust 形参名** 取值：后端 `save_layout(app, payload)`
 * 的结构体形参名为 `payload`，因此必须写成 `{ payload: { ... } }`，
 * 平铺字段会被后端拒绝（invalid args 'payload' ... missing required key payload）。
 */
import { callCommand, isTauriRuntime } from './ipc'

/** 布局文件版本（与后端 LAYOUT_FILE_VERSION 对齐） */
export const LAYOUT_VERSION = 1

/** 布局文件里的单个桌面小组件 */
export interface LayoutWidget {
  /** 实例 id（与窗口 label 一一对应） */
  id: string
  /** 模块类型（决定渲染哪个内容组件） */
  type: string
  /** 屏幕逻辑坐标（CSS px） */
  x: number
  y: number
  width: number
  height: number
  /** 层级（越大越靠上） */
  zIndex: number
  /** 是否显示：X 按钮只隐藏不删除，记录仍在布局里 */
  visible: boolean
}

/** 布局文件整体结构 */
export interface LayoutFile {
  version: number
  widgets: LayoutWidget[]
  /** 最后写入时间（毫秒时间戳）：与本地缓存比较新旧，避免旧数据覆盖新布局 */
  updatedAt: number
}

/**
 * 写入布局。
 *
 * 失败时静默：布局落盘失败不应打断拖拽 / 隐藏等交互，本地缓存仍是兜底。
 */
export async function saveWidgetLayout(widgets: LayoutWidget[]): Promise<void> {
  if (!isTauriRuntime()) return
  await callCommand('save_layout', {
    payload: { version: LAYOUT_VERSION, widgets },
  })
}

/**
 * 读取布局。
 *
 * 文件不存在 / 内容损坏 / 版本高于当前实现时后端返回 null，
 * 调用方据此回退到本地缓存（绝不当作「空布局」覆盖用户摆放）。
 */
export async function loadWidgetLayout(): Promise<LayoutFile | null> {
  if (!isTauriRuntime()) return null
  try {
    const file = await callCommand<LayoutFile | null>('load_layout')
    if (!file || !Array.isArray(file.widgets)) return null
    return file
  } catch {
    return null
  }
}
