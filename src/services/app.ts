/**
 * 应用级服务：打开外部网址（TPlayer 官网入口）
 *
 * 为什么不用 `<a href>` / `window.open`：
 *  - Tauri v2 会拦截 WebView 内的外部导航（防止应用被诱导到任意站点）；
 *  - 因此打开官网必须走后端，由系统默认浏览器接管（见 src-tauri/src/website.rs）。
 * 浏览器预览环境（vite dev）没有后端，降级为 window.open。
 */
import { callCommand, isTauriRuntime } from './ipc'

/**
 * 官方网站地址（与后端 `website::WEBSITE_URL` 保持一致）。
 * 用 https：Android release 默认禁明文流量，http 外链在部分系统/浏览器上会被拦截。
 */
export const WEBSITE_URL = 'https://tplayer.gleckes.cn'

/**
 * 手动下载入口（应用内自动更新失败时的回退引导）。
 * 这些常量随官网发布页维护，官网「下载」区块给出同样的链接与提取码；
 * 集中放在此处避免多处硬编码导致不一致。
 */
export const DOWNLOAD_LINKS = {
  /** 官网下载页（含本站直链 + 网盘 + SHA256 清单） */
  site: 'https://tplayer.gleckes.cn/#download',
  /** 夸克网盘（全部平台安装包，提取码 hpZK） */
  quark: 'https://pan.quark.cn/s/d97bb605120e?pwd=hpZK',
  /** 百度网盘（备用线路，提取码 kpt4） */
  baidu: 'https://pan.baidu.com/s/1W-tF2VYUL697K6sRxQDnxA?pwd=kpt4',
} as const

/** 用系统默认浏览器打开外部网址（后端仅允许 http / https） */
export async function openExternalUrl(url: string): Promise<void> {
  if (!isTauriRuntime()) {
    window.open(url, '_blank', 'noopener,noreferrer')
    return
  }
  await callCommand<void>('open_external_url', { url })
}

/** 打开 TPlayer 官网 */
export async function openWebsite(): Promise<void> {
  await openExternalUrl(WEBSITE_URL)
}

/**
 * 取走「双击音频文件打开」传入的路径（后端捕获启动参数，取走即清空）。
 * 非 Tauri 环境返回空数组。
 */
export async function takeOpenFiles(): Promise<string[]> {
  if (!isTauriRuntime()) return []
  return callCommand<string[]>('open_files_take')
}

/** 上报当前曲目封面到 Windows 系统媒体中心（锁屏/任务栏缩略图）。非 Windows/非 Tauri 静默跳过。 */
export async function smtcSetThumbnail(coverPath: string | null): Promise<void> {
  if (!isTauriRuntime() || !coverPath) return
  await callCommand('smtc_set_thumbnail', { path: coverPath })
}

/** 打开手动下载入口（官网下载页 / 网盘）。供自动更新失败时引导用户手动获取安装包。 */
export async function openDownloadLink(target: keyof typeof DOWNLOAD_LINKS): Promise<void> {
  await openExternalUrl(DOWNLOAD_LINKS[target])
}

/**
 * 写一行前端诊断日志到后端 playback.log / 终端。
 * 用于把「界面卡顿」与播放链路日志放在同一时间轴上定位；非 Tauri 环境静默忽略。
 */
export async function debugLog(message: string): Promise<void> {
  if (!isTauriRuntime()) return
  await callCommand<void>('debug_log', { message })
}

export const appService = {
  openExternalUrl,
  openWebsite,
  openDownloadLink,
  takeOpenFiles,
  smtcSetThumbnail,
  debugLog,
}
