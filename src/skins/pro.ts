/**
 * 现代新界面（设置页「界面主题」：pro）—— 令牌注入
 *
 * 与 skins/amber.ts、skins/penpot.ts 同构：向 <html> 打 data-ui="pro" 标记并
 * 把 ui-pro/modern.css 作为 <style> 注入 head；关闭时整段移除，零残留。
 *
 * 为什么不用 App.vue 的 @import：modern.css 的选择器以 html[data-ui='pro'] 为根，
 * 放在 <style scoped> 里会被 Vue 加上 [data-v-*] 作用域，既匹配不到 <html>，
 * 也匹配不到子组件里的 .u-pro-* 原子类。动态注入到 head（无 scoped）才能生效。
 *
 * ui-pro 的 ModernShell 组件本身仍只在 pro 主题激活时由 App.vue 渲染；
 * 本文件只负责外观令牌与原子类，与外壳渲染职责分离。
 */

import proCss from '../ui-pro/modern.css?raw'

const PRO_STYLE_ID = 'tplayer-pro-ui'

/** 应用 / 撤销现代界面令牌（enabled=false 时完全还原，等价于未开启过） */
export function applyProUi(enabled: boolean): void {
  const root = document.documentElement
  const styleEl = document.getElementById(PRO_STYLE_ID) as HTMLStyleElement | null
  if (!enabled) {
    root.removeAttribute('data-ui')
    if (styleEl) styleEl.remove()
    return
  }
  root.setAttribute('data-ui', 'pro')
  if (styleEl) {
    styleEl.textContent = proCss
  } else {
    const el = document.createElement('style')
    el.id = PRO_STYLE_ID
    el.textContent = proCss
    document.head.appendChild(el)
  }
}
