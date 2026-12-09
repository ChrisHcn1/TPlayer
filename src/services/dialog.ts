/**
 * 系统对话框服务：仅做运行时选择，组件不得直接 import @tauri-apps/plugin-dialog（§7 约束 6）。
 * 浏览器环境没有原生目录选择器，返回 null，由调用方降级为文本输入。
 */
import { isTauriRuntime } from './ipc'
import { t } from '../i18n'
import { isAndroid } from '../utils/platform'

/** 选择一张本地图片（实验室·窗口底纹「自定义壁纸」用）；取消或非 Tauri 环境返回 null */
export async function pickImageFile(): Promise<string | null> {
  if (!isTauriRuntime()) return null
  try {
    const { open } = await import('@tauri-apps/plugin-dialog')
    const selected = await open({
      multiple: false,
      filters: [{ name: t('dialog.filterImages'), extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp'] }],
    })
    return typeof selected === 'string' ? selected : null
  } catch {
    return null
  }
}

/**
 * 选择一个目录；取消或非 Tauri 环境返回 null。
 * Android 的 plugin-dialog 只实现了 ACTION_GET_CONTENT（单文件），无法选目录，
 * 曲库目录由 services/androidLibrary 的 SAF 树选择器负责，这里直接返回 null。
 */
export async function pickDirectory(): Promise<string | null> {
  if (!isTauriRuntime() || isAndroid()) return null
  try {
    const { open } = await import('@tauri-apps/plugin-dialog')
    const selected = await open({ directory: true, multiple: false })
    return typeof selected === 'string' ? selected : null
  } catch {
    return null
  }
}

/** 选择一个或多个音频文件（返回绝对路径）；取消或非 Tauri 环境返回 null */
export async function pickAudioFiles(): Promise<string[] | null> {
  if (!isTauriRuntime()) return null
  try {
    const { open } = await import('@tauri-apps/plugin-dialog')
    const selected = await open({
      multiple: true,
      filters: [
        {
          name: t('dialog.filterAudio'),
          extensions: [
            'mp3', 'flac', 'wav', 'wave', 'ogg', 'aac', 'm4a', 'opus', 'wma', 'aif', 'aiff',
            'aifc', 'caf', 'au', 'snd', 'ape', 'wv', 'tta', 'tak', 'dsf', 'dff', 'dts',
            'thd', 'mlp', 'cue', 'iso',
          ],
        },
      ],
    })
    if (selected === null) return null
    return Array.isArray(selected) ? selected : [selected]
  } catch {
    return null
  }
}

/** 选择一个喜马拉雅 `.xm` 缓存文件；取消或非 Tauri 环境返回 null */
export async function pickXimalayaFile(): Promise<string | null> {
  if (!isTauriRuntime()) return null
  try {
    const { open } = await import('@tauri-apps/plugin-dialog')
    const selected = await open({
      multiple: false,
      filters: [{ name: t('lab.ximalayaXm.fileFilter'), extensions: ['xm'] }],
    })
    return typeof selected === 'string' ? selected : null
  } catch {
    return null
  }
}

/** 选择 M3U / M3U8 / PLS 歌单文件（歌单导入用）；取消或非 Tauri 环境返回 null */
export async function pickPlaylistFile(): Promise<string | null> {
  if (!isTauriRuntime() || isAndroid()) return null
  try {
    const { open } = await import('@tauri-apps/plugin-dialog')
    const selected = await open({
      multiple: false,
      directory: false,
      filters: [{ name: t('dialog.filterPlaylist'), extensions: ['m3u', 'm3u8', 'pls'] }],
    })
    return typeof selected === 'string' ? selected : null
  } catch {
    return null
  }
}

/** 选择歌单导出目标路径（M3U/PLS）；取消或非 Tauri 环境返回 null */
export async function savePlaylistFile(defaultName: string, kind: 'm3u' | 'pls'): Promise<string | null> {
  if (!isTauriRuntime() || isAndroid()) return null
  try {
    const { save } = await import('@tauri-apps/plugin-dialog')
    const selected = await save({
      defaultPath: defaultName,
      filters: [{ name: t('dialog.filterPlaylist'), extensions: [kind] }],
    })
    return typeof selected === 'string' ? selected : null
  } catch {
    return null
  }
}

/** 选择解码组件依赖包（zip）；Android 已内置无损解码，不再提供该能力 */
export async function pickDepsPackage(): Promise<string | null> {
  if (!isTauriRuntime() || isAndroid()) return null
  try {
    const { open } = await import('@tauri-apps/plugin-dialog')
    const selected = await open({
      multiple: false,
      directory: false,
      filters: [{ name: t('dialog.filterDeps'), extensions: ['zip'] }],
    })
    return typeof selected === 'string' ? selected : null
  } catch {
    return null
  }
}
