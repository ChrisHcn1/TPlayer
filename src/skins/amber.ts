/**
 * 琥珀金新界面（实验室：amber-ui）—— 令牌注入
 *
 * 新设计语言：专业音频机的琥珀金 + 深灰。金色只用于「音质徽标」与「当前播放」。
 * 实现方式与皮肤包（skins.ts/applyDom）同构：向 <html> 注入一段覆盖语义令牌的
 * <style> 并打 data-amber-ui 标记；关闭开关时整段移除，恢复原界面零残留。
 *
 * 覆盖范围（仅外观层）：
 *  - 品牌色系（brand/brand-solid/hover/active/subtle/on-brand）→ 琥珀金；
 *  - 选中态背景 / 焦点环 → 金色基调；
 *  - DSD 音质徽标专用变量 --q-dsd-bg / --q-dsd-fg（audio-quality.ts 经 var() 引用）
 *    → 金色徽标 + 深字。
 *
 * 结构性布局（筛选芯片 / 格式列 / 4 tab / 卡片式播放页等）由各组件按
 * isFeatureEnabled('amber-ui') 条件渲染，不在本文件职责内。
 */

const AMBER_STYLE_ID = 'tplayer-amber-ui'

/** 暗色主题（:root 默认）：琥珀金 + 深灰 */
const AMBER_DARK_CSS = `
html[data-amber-ui] {
  --color-brand: #f0b254;
  --color-brand-solid: #e09e32;
  --color-brand-hover: #f4bd66;
  --color-brand-active: #d29427;
  --color-brand-subtle: rgba(240, 178, 84, 0.16);
  --color-on-brand: #221a08;
  --color-bg-selected: rgba(240, 178, 84, 0.16);
  --color-focus-ring: #f0b254;
  --q-dsd-bg: #f0b254;
  --q-dsd-fg: #221a08;
  /* 卡片式播放页的淡金辉光（radial-gradient 用），关闭开关随整段样式移除 */
  --amber-glow: rgba(240, 178, 84, 0.1);
}
`

/** 浅色主题：琥珀金加深保证对比度 */
const AMBER_LIGHT_CSS = `
html[data-amber-ui][data-theme='light'] {
  --color-brand: #b97a10;
  --color-brand-solid: #d29427;
  --color-brand-hover: #a86e0c;
  --color-brand-active: #96620a;
  --color-brand-subtle: rgba(224, 158, 50, 0.14);
  --color-on-brand: #ffffff;
  --color-bg-selected: rgba(224, 158, 50, 0.14);
  --color-focus-ring: #d29427;
  --q-dsd-bg: #e09e32;
  --q-dsd-fg: #221a08;
  --amber-glow: rgba(224, 158, 50, 0.1);
}
`

const AMBER_CSS = AMBER_DARK_CSS + AMBER_LIGHT_CSS

/** 应用 / 撤销琥珀金令牌（enabled=false 时完全还原，等价于未开启过） */
export function applyAmberUi(enabled: boolean): void {
  const root = document.documentElement
  const styleEl = document.getElementById(AMBER_STYLE_ID) as HTMLStyleElement | null
  if (!enabled) {
    root.removeAttribute('data-amber-ui')
    if (styleEl) styleEl.remove()
    return
  }
  root.setAttribute('data-amber-ui', '')
  if (styleEl) {
    styleEl.textContent = AMBER_CSS
  } else {
    const el = document.createElement('style')
    el.id = AMBER_STYLE_ID
    el.textContent = AMBER_CSS
    document.head.appendChild(el)
  }
}
