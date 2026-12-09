/**
 * 皮肤视觉应用层（统一皮肤管理系统的底层呈现）
 *
 * 把「强调色 / 窗口底纹 / 自定义壁纸」的 DOM 注入逻辑从实验室迁移到正式皮肤系统。
 * 这里只负责「把状态画到 <html> 上」，不持有任何持久化状态——状态由 stores/skins.ts 持有。
 *
 * 呈现契约（与 assets/styles/lab-backdrop.css 对齐）：
 * - 强调色：覆盖 --color-brand 一族 CSS 变量；null 时清除回落默认；
 * - 窗口底纹：在 <html data-backdrop="<mode>"> 时由 CSS 命中半透明表层；
 * - 渐变 / 纹理 / 壁纸：分别写入 --lab-gradient / --lab-texture / --lab-wallpaper-image 变量。
 */
import {
  labClearDailyWallpaper,
  labFetchDailyWallpaper,
  labImportWallpaper,
  labRemoveWallpaper,
  labWallpaperPath,
  labWindowSetEffect,
  type BackdropMode,
  type WallpaperFit,
} from '../services/lab'

/* ===================== 强调色（覆盖主题品牌色） ===================== */

/** 受覆盖的主题变量（清除时逐一 removeProperty 回落默认） */
export const ACCENT_VARS = [
  '--color-brand',
  '--color-brand-solid',
  '--color-brand-hover',
  '--color-brand-active',
  '--color-focus-ring',
]

/** 强调色预设 */
export const ACCENT_PRESETS: { nameKey: string; value: string }[] = [
  { nameKey: 'skins.preset.accent.blue', value: '#7a95ff' },
  { nameKey: 'skins.preset.accent.indigo', value: '#6366f1' },
  { nameKey: 'skins.preset.accent.purple', value: '#a78bfa' },
  { nameKey: 'skins.preset.accent.cyan', value: '#22d3ee' },
  { nameKey: 'skins.preset.accent.green', value: '#34d399' },
  { nameKey: 'skins.preset.accent.orange', value: '#fb923c' },
  { nameKey: 'skins.preset.accent.red', value: '#f87171' },
  { nameKey: 'skins.preset.accent.pink', value: '#f472b6' },
]

/** 应用强调色（color=null 表示回落默认，不覆盖） */
export function applyAccent(color: string | null): void {
  const root = document.documentElement
  if (color) {
    for (const v of ACCENT_VARS) root.style.setProperty(v, color)
  } else {
    for (const v of ACCENT_VARS) root.style.removeProperty(v)
  }
}

/* ===================== 窗口底纹（data-backdrop + CSS 变量） ===================== */

const GRADIENT_VAR = '--lab-gradient'
const TEXTURE_VAR = '--lab-texture'
const WALLPAPER_IMAGE_VAR = '--lab-wallpaper-image'
const WALLPAPER_SIZE_VAR = '--lab-wallpaper-size'

/** 预设渐变（停止色经 color-mix 与主题变量混色，明暗主题自动跟随） */
export interface GradientPreset {
  id: string
  nameKey: string
  css: string
}
export const GRADIENT_PRESETS: GradientPreset[] = [
  {
    id: 'aurora',
    nameKey: 'skins.preset.gradient.aurora',
    css:
      'linear-gradient(135deg, color-mix(in srgb, var(--color-brand) 42%, var(--color-bg-base)), color-mix(in srgb, var(--color-brand) 14%, var(--color-bg-base)))',
  },
  {
    id: 'twilight',
    nameKey: 'skins.preset.gradient.twilight',
    css:
      'linear-gradient(150deg, color-mix(in srgb, #818cf8 46%, var(--color-bg-base)), color-mix(in srgb, #c084fc 16%, var(--color-bg-base)))',
  },
  {
    id: 'warm',
    nameKey: 'skins.preset.gradient.warm',
    css:
      'linear-gradient(150deg, color-mix(in srgb, #fb923c 46%, var(--color-bg-base)), color-mix(in srgb, #f472b6 16%, var(--color-bg-base)))',
  },
  {
    id: 'ocean',
    nameKey: 'skins.preset.gradient.ocean',
    css:
      'linear-gradient(150deg, color-mix(in srgb, #22d3ee 46%, var(--color-bg-base)), color-mix(in srgb, #6366f1 16%, var(--color-bg-base)))',
  },
  {
    id: 'rose',
    nameKey: 'skins.preset.gradient.rose',
    css:
      'linear-gradient(150deg, color-mix(in srgb, #f472b6 46%, var(--color-bg-base)), color-mix(in srgb, #fb7185 16%, var(--color-bg-base)))',
  },
]

/** 纹理图案（纯内联，不依赖外部图片；随明暗主题派生色调） */
export interface TexturePreset {
  id: string
  nameKey: string
  css: string
}
export const TEXTURE_PRESETS: TexturePreset[] = [
  {
    id: 'grid',
    nameKey: 'skins.preset.texture.grid',
    css:
      'repeating-linear-gradient(0deg, color-mix(in srgb, var(--color-text-secondary) 20%, transparent) 0 1px, transparent 1px 20px), repeating-linear-gradient(90deg, color-mix(in srgb, var(--color-text-secondary) 20%, transparent) 0 1px, transparent 1px 20px)',
  },
  {
    id: 'diagonal',
    nameKey: 'skins.preset.texture.diagonal',
    css:
      'repeating-linear-gradient(45deg, color-mix(in srgb, var(--color-text-secondary) 20%, transparent) 0 7px, transparent 7px 16px)',
  },
  {
    id: 'dots',
    nameKey: 'skins.preset.texture.dots',
    css:
      'radial-gradient(color-mix(in srgb, var(--color-text-secondary) 34%, transparent) 2.2px, transparent 2.6px) 0 0 / 16px 16px',
  },
  {
    id: 'noise',
    nameKey: 'skins.preset.texture.noise',
    css:
      "url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='120' height='120'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.85' numOctaves='2' stitchTiles='stitch'/%3E%3CfeColorMatrix type='saturate' values='0'/%3E%3C/filter%3E%3Crect width='100%25' height='100%25' filter='url(%23n)' opacity='0.3'/%3E%3C/svg%3E\")",
  },
]

function findCss(list: { id: string; css: string }[], id: string): string {
  return (list.find((p) => p.id === id) ?? list[0]!).css
}

/** 把后端返回的路径转成 WebView 可加载 URL（asset 协议） */
async function toWallpaperUrl(path: string): Promise<string | null> {
  try {
    const { convertFileSrc } = await import('@tauri-apps/api/core')
    return convertFileSrc(path)
  } catch {
    return null
  }
}

function clearWallpaperVars(): void {
  const root = document.documentElement
  root.style.removeProperty(WALLPAPER_IMAGE_VAR)
  root.style.removeProperty(WALLPAPER_SIZE_VAR)
}

/** 把当前壁纸状态写进 CSS 变量（无壁纸则清除变量，由 CSS 回落实底） */
export async function applyWallpaperVars(path: string | null, fit: WallpaperFit): Promise<void> {
  const root = document.documentElement
  if (!path) {
    clearWallpaperVars()
    return
  }
  const url = await toWallpaperUrl(path)
  if (!url) {
    clearWallpaperVars()
    return
  }
  root.style.setProperty(WALLPAPER_IMAGE_VAR, `url("${url}")`)
  root.style.setProperty(WALLPAPER_SIZE_VAR, fit === 'cover' ? 'cover' : 'contain')
}

/**
 * 应用窗口底纹（幂等，可重复调用）：
 * - 'off'：移除 data-backdrop + 清除原生特效 → 回落不透明外观；
 * - 'native'：问后端能否真正生效，未生效自动降级为 solid，绝不裸窗；
 * - 'wallpaper'：有壁纸才用该模式，无图降级 solid；
 * - 'gradient' / 'texture'：写入对应 CSS 变量；
 * - 'solid' / 其它：仅设 data-backdrop，由 CSS 半透明表层呈现。
 *
 * @returns 原生材质是否真正生效（用于 UI 提示）
 */
export async function applyBackdrop(
  mode: BackdropMode,
  ctx: {
    gradientId: string
    textureId: string
    wallpaperPath: string | null
    wallpaperFit: WallpaperFit
  },
): Promise<boolean> {
  const root = document.documentElement
  if (mode === 'off') {
    root.removeAttribute('data-backdrop')
    await labWindowSetEffect('off')
    return false
  }
  if (mode !== 'native') await labWindowSetEffect('off')

  let effective: BackdropMode = mode
  if (mode === 'native') {
    effective = (await labWindowSetEffect('native')) ? 'native' : 'solid'
  } else if (mode === 'wallpaper' && !ctx.wallpaperPath) {
    effective = 'solid'
  }
  root.setAttribute('data-backdrop', effective)

  if (mode === 'gradient') {
    root.style.setProperty(GRADIENT_VAR, findCss(GRADIENT_PRESETS, ctx.gradientId))
  } else {
    root.style.removeProperty(GRADIENT_VAR)
  }
  if (mode === 'texture') {
    root.style.setProperty(TEXTURE_VAR, findCss(TEXTURE_PRESETS, ctx.textureId))
  } else {
    root.style.removeProperty(TEXTURE_VAR)
  }
  if (mode === 'wallpaper') {
    await applyWallpaperVars(ctx.wallpaperPath, ctx.wallpaperFit)
  } else {
    clearWallpaperVars()
  }
  return effective === 'native'
}

/* ===================== 壁纸源操作（委托 services/lab 后端） ===================== */

export async function fetchDailyWallpaper(idx?: number) {
  return labFetchDailyWallpaper(idx)
}

export async function clearDailyWallpaperCache(): Promise<void> {
  await labClearDailyWallpaper()
}

export async function importWallpaperFile(): Promise<string | null> {
  const { pickImageFile } = await import('../services/dialog')
  const picked = await pickImageFile()
  if (!picked) return null
  return labImportWallpaper(picked)
}

export async function removeWallpaperFile(source: 'local' | 'daily'): Promise<void> {
  if (source === 'daily') return
  await labRemoveWallpaper()
}

export async function readStoredWallpaperPath(): Promise<string | null> {
  return labWallpaperPath()
}
