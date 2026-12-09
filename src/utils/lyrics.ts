/**
 * 悬浮歌词单行归一工具。
 *
 * 桌面（Windows / macOS / Linux）、Android 原生悬浮窗、浏览器兜底浮层共用，
 * 避免某平台漏做换行折叠后出现两行。LRC / 在线歌词可能把翻译或尾注塞进同一句，
 * 直接渲染会把悬浮歌词撑成多行；这里统一折叠所有换行与连续空白。
 */
export function toSingleLineLyric(text: string | null | undefined): string {
  if (!text) return ''
  return text.replace(/[\r\n]+/gu, ' ').replace(/\s+/gu, ' ').trim()
}
