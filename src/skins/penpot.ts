/**
 * 多主题新界面（实验室：penpot-ui）—— 令牌注入
 *
 * 来源：design/TPlayer_Penpot_交付包.zip（Multi-Theme Penpot Design System）。
 * 设计原则：主题 = 中性色 + 品牌色解耦；4 个品牌色（Mint/Sky/Coral/Lavender）
 * × 明暗（沿用应用既有的 <html data-theme="light|dark">）= 8 套主题。
 * accent 不随明暗变化——accentStrong / onAccent / accentSoft 随明暗切换。
 *
 * 实现方式与 skins/amber.ts 同构：向 <html> 注入一段覆盖语义令牌的 <style>，
 * 打 data-penpot-ui（总开关）+ data-ptheme（品牌色）两个标记；关闭开关时整段
 * 移除，恢复原界面零残留。全部令牌经 CSS 变量映射到应用的语义 token
 * （--color-bg-base / --color-brand / --radius-* 等），组件层零硬编码色值，
 * 既有界面自动获得新主题外观；结构性布局改造由后续组件条件渲染承担。
 *
 * 门控：isFeatureEnabled('penpot-ui')（lab 开关，默认关闭）。
 */

/** 品牌色标识 */
export type PenpotBrand = 'mint' | 'sky' | 'coral' | 'lavender'

export const PENPOT_BRANDS: readonly {
  id: PenpotBrand
  nameKey: string
  swatch: string
}[] = [
  { id: 'mint', nameKey: 'lab.penpotUi.brandMint', swatch: '#4FB883' },
  { id: 'sky', nameKey: 'lab.penpotUi.brandSky', swatch: '#3B9AE1' },
  { id: 'coral', nameKey: 'lab.penpotUi.brandCoral', swatch: '#F27A5E' },
  { id: 'lavender', nameKey: 'lab.penpotUi.brandLavender', swatch: '#8B7FB8' },
]

const BRAND_STORAGE_KEY = 'tplayer.lab.penpot-ui.brand'
const PENPOT_STYLE_ID = 'tplayer-penpot-ui'

/** 单套主题的中性色 + 品牌色（与交付包 §1 色彩表逐值对应） */
interface PenpotTokens {
  bg: string
  surface: string
  surface2: string
  border: string
  /** border 加深/提亮一档（应用有 --color-border-strong，交付包未定义，按主题推导） */
  borderStrong: string
  text: string
  text2: string
  accent: string
  accentStrong: string
  onAccent: string
  accentSoft: string
}

/** 4 品牌 × 明暗 的交付包色值表（§1.1 浅色 / §1.2 深色） */
const THEME_TABLE: Record<'light' | 'dark', Record<PenpotBrand, PenpotTokens>> = {
  light: {
    mint: {
      bg: '#F7F7F5', surface: '#FFFFFF', surface2: '#F0F0ED', border: '#E8E8E4',
      borderStrong: '#D9D9D4', text: '#3A3A3A', text2: '#9A9A9A',
      accent: '#4FB883', accentStrong: '#3FA96C', onAccent: '#FFFFFF', accentSoft: '#E8F5EE',
    },
    sky: {
      bg: '#F5F8FC', surface: '#FFFFFF', surface2: '#EDF2F9', border: '#E1E9F3',
      borderStrong: '#CBD8EA', text: '#33445A', text2: '#96A3B5',
      accent: '#3B9AE1', accentStrong: '#2A7DC0', onAccent: '#FFFFFF', accentSoft: '#E6F1FB',
    },
    coral: {
      bg: '#FBF8F5', surface: '#FFFFFF', surface2: '#F5EEE9', border: '#EFE5DE',
      borderStrong: '#E4D2C7', text: '#403936', text2: '#A89C96',
      accent: '#F27A5E', accentStrong: '#DE5F42', onAccent: '#FFFFFF', accentSoft: '#FDECE7',
    },
    lavender: {
      bg: '#F6F5F8', surface: '#FFFFFF', surface2: '#EFEDF4', border: '#E5E1EE',
      borderStrong: '#D3CDDD', text: '#3E3B47', text2: '#9A97A5',
      accent: '#8B7FB8', accentStrong: '#6F63A0', onAccent: '#FFFFFF', accentSoft: '#EFECF7',
    },
  },
  dark: {
    mint: {
      bg: '#14161A', surface: '#1E2127', surface2: '#282C34', border: '#333843',
      borderStrong: '#3E4450', text: '#E8EAED', text2: '#8B8F9A',
      accent: '#4FB883', accentStrong: '#63C996', onAccent: '#14161A', accentSoft: '#1B3025',
    },
    sky: {
      bg: '#11151A', surface: '#1B2027', surface2: '#262D36', border: '#323B46',
      borderStrong: '#3D4854', text: '#E7EDF5', text2: '#8D9AA9',
      accent: '#3B9AE1', accentStrong: '#63B2EC', onAccent: '#11151A', accentSoft: '#162736',
    },
    coral: {
      bg: '#1A1614', surface: '#241E1B', surface2: '#302824', border: '#40332C',
      borderStrong: '#4C3E36', text: '#F2EBE7', text2: '#A89A92',
      accent: '#F27A5E', accentStrong: '#F79780', onAccent: '#1A1614', accentSoft: '#33211B',
    },
    lavender: {
      bg: '#16151A', surface: '#201F27', surface2: '#2B2934', border: '#37343F',
      borderStrong: '#43404C', text: '#EDEAF2', text2: '#9A97A5',
      accent: '#8B7FB8', accentStrong: '#A79CD2', onAccent: '#16151A', accentSoft: '#262234',
    },
  },
}

/** 把一套主题色值编译为覆盖应用语义 token 的 CSS 块 */
function themeBlock(brand: PenpotTokens, mode: 'light' | 'dark'): string {
  const dark = mode === 'dark'
  // 交付包未定义 overlay / input 等派生色，按各自 bg 的 rgb 分量推导
  const rgb = hexRgb(brand.bg)
  const hoverBg = dark ? 'rgba(255, 255, 255, 0.06)' : 'rgba(15, 17, 21, 0.05)'
  const activeBg = dark ? 'rgba(255, 255, 255, 0.1)' : 'rgba(15, 17, 21, 0.09)'
  const borderSubtle = dark ? 'rgba(255, 255, 255, 0.06)' : 'rgba(15, 17, 21, 0.06)'
  // 浅色按交付包 §0.2 用柔和投影表达层级；深色阴影失效，沿用应用默认（描边 + 提亮）
  const lightShadows = dark
    ? ''
    : `
  --shadow-elevation-1: 0 1px 2px rgba(20, 22, 26, 0.05);
  --shadow-elevation-2: 0 2px 12px rgba(20, 22, 26, 0.06);
  --shadow-elevation-3: 0 8px 24px rgba(20, 22, 26, 0.1);
  --shadow-elevation-4: 0 16px 48px rgba(20, 22, 26, 0.16);`
  return `
  --color-bg-base: ${brand.bg};
  --color-bg-surface: ${brand.surface};
  --color-bg-elevated: ${brand.surface2};
  --color-bg-sidebar: ${dark ? brand.surface : brand.surface2};
  --color-bg-input: ${dark ? `rgba(${rgb}, 0.55)` : brand.surface};
  --color-bg-hover: ${hoverBg};
  --color-bg-active: ${activeBg};
  --color-bg-selected: ${brand.accentSoft};
  --color-bg-scrim: ${dark ? `rgba(${rgb}, 0.55)` : 'rgba(15, 17, 21, 0.28)'};
  --color-overlay: ${dark ? `rgba(${rgb}, 0.72)` : 'rgba(15, 17, 21, 0.36)'};
  --color-overlay-strong: ${dark ? `rgba(${rgb}, 0.88)` : 'rgba(15, 17, 21, 0.56)'};
  --color-border-subtle: ${borderSubtle};
  --color-border: ${brand.border};
  --color-border-strong: ${brand.borderStrong};
  --color-text-primary: ${brand.text};
  --color-text-secondary: ${brand.text2};
  --color-text-tertiary: ${brand.text2};
  --color-text-inverse: ${brand.bg};
  --color-brand: ${brand.accent};
  --color-brand-solid: ${brand.accent};
  --color-brand-hover: ${brand.accentStrong};
  --color-brand-active: ${brand.accentStrong};
  --color-brand-subtle: ${brand.accentSoft};
  --color-on-brand: ${brand.onAccent};
  --color-focus-ring: ${brand.accent};${lightShadows}
}`
}

/** #RRGGBB → "r, g, b"（仅注入期使用，非法值兜底为深灰） */
function hexRgb(hex: string): string {
  const m = /^#([0-9a-f]{6})$/i.exec(hex)
  if (!m) return '20, 22, 26'
  const n = parseInt(m[1], 16)
  return `${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}`
}

/** 组装完整样式：4 品牌深色块（默认）+ 4 品牌浅色块 + 圆角体系 */
function buildPenpotCss(): string {
  const parts = ['html[data-penpot-ui] {\n  /* 交付包 §2：圆角 card16 / cardLg20 / control10 / thumb8 / pill */\n  --radius-xs: 6px;\n  --radius-sm: 8px;\n  --radius-md: 10px;\n  --radius-lg: 16px;\n  --radius-xl: 20px;\n  --radius-full: 999px;\n}']
  for (const b of PENPOT_BRANDS) {
    // 深色为默认（应用 :root 即暗色）；浅色块以 [data-theme='light'] 提权覆盖。
    // 注意：themeBlock() 自带完整的 `{ ... }`，此处不能再补一个 `}`：
    // 多出来的右花括号会让浏览器只解析前两条规则，其余品牌色全部失效。
    parts.push(
      `html[data-penpot-ui][data-ptheme='${b.id}'] {${themeBlock(THEME_TABLE.dark[b.id], 'dark')}`,
      `html[data-penpot-ui][data-ptheme='${b.id}'][data-theme='light'] {${themeBlock(THEME_TABLE.light[b.id], 'light')}`,
    )
  }
  return parts.join('\n')
}

/** 读取当前品牌色（默认 Mint 新芽绿） */
export function getPenpotBrand(): PenpotBrand {
  try {
    const v = localStorage.getItem(BRAND_STORAGE_KEY)
    if (v && PENPOT_BRANDS.some((b) => b.id === v)) return v as PenpotBrand
  } catch {
    /* 存储不可用时用默认值 */
  }
  return 'mint'
}

/** 切换品牌色：持久化，并在功能开启时立即生效 */
export function setPenpotBrand(brand: PenpotBrand): void {
  try {
    localStorage.setItem(BRAND_STORAGE_KEY, brand)
  } catch {
    /* 忽略 */
  }
  if (document.documentElement.hasAttribute('data-penpot-ui')) {
    document.documentElement.setAttribute('data-ptheme', brand)
  }
}

/** 应用 / 撤销多主题令牌（enabled=false 时完全还原，等价于未开启过） */
export function applyPenpotUi(enabled: boolean): void {
  const root = document.documentElement
  const styleEl = document.getElementById(PENPOT_STYLE_ID) as HTMLStyleElement | null
  if (!enabled) {
    root.removeAttribute('data-penpot-ui')
    root.removeAttribute('data-ptheme')
    if (styleEl) styleEl.remove()
    return
  }
  root.setAttribute('data-penpot-ui', '')
  root.setAttribute('data-ptheme', getPenpotBrand())
  const css = buildPenpotCss()
  if (styleEl) {
    styleEl.textContent = css
  } else {
    const el = document.createElement('style')
    el.id = PENPOT_STYLE_ID
    el.textContent = css
    document.head.appendChild(el)
  }
}
