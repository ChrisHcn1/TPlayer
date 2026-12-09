/**
 * 确定性渐变占位封面
 *
 * 用途：曲目/专辑/艺术家**没有真实封面**时，用它取代通用灰色默认图标，
 * 让网格、播放条、CD 封面流等位置仍有一张可辨识、能区分相邻曲目的图。
 * 原先只存在于 web 预览 mock（`services/web/library.ts`），现抽为共享 util，
 * 桌面/移动端后端无封面时回落到同一观感。
 *
 * 约束：
 *  - 纯函数、零依赖、离线可用（输出 `data:image/svg+xml`，不发 IPC、不落盘）；
 *  - 同 seed 永远得到同一张图（否则列表滚动、重进页面时封面会闪变）；
 *  - seed 用专辑名可让同专辑曲目共用配色，模拟「一张专辑封面」。
 */

export function syntheticCover(seed: string, labelSource: string): string {
  let hash = 0
  for (let i = 0; i < seed.length; i += 1) {
    hash = (hash * 31 + seed.charCodeAt(i)) >>> 0
  }
  const hue1 = hash % 360
  const hue2 = (hue1 + 40 + (hash % 50)) % 360
  const initial = (labelSource.trim()[0] ?? '♪').toUpperCase()
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200" viewBox="0 0 200 200">` +
    `<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">` +
    `<stop offset="0" stop-color="hsl(${hue1},52%,52%)"/>` +
    `<stop offset="1" stop-color="hsl(${hue2},58%,34%)"/>` +
    `</linearGradient></defs>` +
    `<rect width="200" height="200" fill="url(#g)"/>` +
    `<text x="100" y="100" dy="0.36em" text-anchor="middle" font-family="Segoe UI,sans-serif" ` +
    `font-size="92" font-weight="600" fill="rgba(255,255,255,0.92)">${escapeSvgText(initial)}</text></svg>`
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`
}

/** SVG 文本是纯字符串，`&` / `<` 会被当作标签解析（标题首字母恰为 `&` 时整张图损坏） */
function escapeSvgText(value: string): string {
  return value.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}
