/**
 * 统一皮肤管理系统 Store（Skin Management System）
 *
 * 一处集中管理「外观」的全部可定制维度，取代原先散落在设置页与实验室里的多套逻辑：
 *  1) 皮肤包      —— 按统一规范安装 / 卸载（installFromText / installFromUrl / uninstall）；
 *  2) 皮肤设计    —— 由用户填表生成符合规范的 .tpskin 包（buildDesignPackage）；
 *  3) 皮肤配色    —— 强调色（accent）+ 窗口底纹模式（backdrop）+ 渐变 / 纹理预设；
 *  4) 自定义壁纸  —— 本地导入 / 每日 Bing、铺放方式、原生材质；
 *  5) 启动恢复    —— applyAllOnBoot() 一次性恢复全部外观。
 *
 * 呈现层委托给 skins/visuals.ts（写 <html> 的 CSS 变量 / data-backdrop）与
 * skins/types.ts（编译皮肤包样式）；本 store 只持有状态与编排，不直接操作样式字符串。
 *
 * 与实验室（lab）完全解耦：不再由 lab 功能开关门控，实验室只保留其它实验项。
 */
import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'

import { parseSkinPackage, buildSkinStyle, resolvePreview, type SkinPackage } from '../skins/types'
import {
  applyAccent,
  applyBackdrop,
  fetchDailyWallpaper,
  clearDailyWallpaperCache,
  importWallpaperFile,
  removeWallpaperFile,
  readStoredWallpaperPath,
} from '../skins/visuals'
import type { BackdropMode, WallpaperFit } from '../services/lab'
import { t } from '../i18n'

/** 随包内置的示例皮肤清单（位于 public/skins/） */
const EXAMPLE_PACKAGES = [
  { pkg: 'com.example.midnight-aurora', name: 'Midnight Aurora', url: '/skins/midnight-aurora.tpskin' },
  { pkg: 'com.example.sunset-glow', name: 'Sunset Glow', url: '/skins/sunset-glow.tpskin' },
  { pkg: 'com.example.mint-paper', name: 'Mint Paper', url: '/skins/mint-paper.tpskin' },
]

/** 持久化键：沿用原有 installed / active 键，避免升级后丢失已安装包 */
const K = {
  installed: 'tplayer.skins.installed',
  active: 'tplayer.skins.active',
  accent: 'tplayer.skins.accent',
  backdrop: 'tplayer.skins.backdrop',
  gradient: 'tplayer.skins.gradient',
  texture: 'tplayer.skins.texture',
  wpSource: 'tplayer.skins.wallpaperSource',
  wpFit: 'tplayer.skins.wallpaperFit',
}

/** 旧实验室偏好键：仅迁移「无副作用」的预设值（渐变/纹理/来源/铺放）。
 *  accent / backdrop 不迁移——实验室默认关闭，迁移会把原本不生效的偏好误开启。 */
const LEGACY = {
  gradient: 'tplayer.lab.backdrop.gradient',
  texture: 'tplayer.lab.backdrop.texture',
  wpSource: 'tplayer.lab.backdrop.wallpaperSource',
  wpFit: 'tplayer.lab.backdrop.wallpaperFit',
}

const BACKDROP_MODES: readonly BackdropMode[] = [
  'off', 'solid', 'native', 'wallpaper', 'gradient', 'texture',
]

function readStr(key: string, legacy?: string): string | null {
  try {
    const v = localStorage.getItem(key)
    if (v !== null) return v
    if (legacy) return localStorage.getItem(legacy)
  } catch {
    /* 存储不可用时忽略 */
  }
  return null
}

function storeStr(key: string, value: string | null): void {
  try {
    if (value === null) localStorage.removeItem(key)
    else localStorage.setItem(key, value)
  } catch {
    /* 忽略 */
  }
}

function isBackdropMode(v: string | null): v is BackdropMode {
  return v != null && (BACKDROP_MODES as readonly string[]).includes(v)
}

/* ===================== 皮肤包（安装 / 卸载 / 生效） ===================== */

function loadInstalled(): Record<string, SkinPackage> {
  try {
    const raw = localStorage.getItem(K.installed)
    if (!raw) return {}
    const obj = JSON.parse(raw)
    return obj && typeof obj === 'object' ? (obj as Record<string, SkinPackage>) : {}
  } catch {
    return {}
  }
}

const STYLE_ID = 'tplayer-active-skin'

/** 把当前生效皮肤包编译并写入 DOM（null 表示清除） */
function applyDom(pkg: SkinPackage | null): void {
  const root = document.documentElement
  const styleEl = document.getElementById(STYLE_ID) as HTMLStyleElement | null
  if (!pkg) {
    root.removeAttribute('data-user-skin')
    if (styleEl) styleEl.remove()
    return
  }
  root.setAttribute('data-user-skin', pkg.package)
  const css = buildSkinStyle(pkg)
  if (styleEl) {
    styleEl.textContent = css
  } else {
    const el = document.createElement('style')
    el.id = STYLE_ID
    el.textContent = css
    document.head.appendChild(el)
  }
}

/* ===================== 皮肤设计（生成符合规范的包） ===================== */

export interface SkinDesignInput {
  name: string
  author: string
  description?: string
  bg: string
  surface: string
  brand: string
  text: string
}

function escapeXml(s: string): string {
  return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

/** 设计模板 CSS：只用语义 token，任何配色都自动适配；覆盖按钮 / 页签 / 卡片 / 动画 */
const DESIGN_CSS = [
  '.theme-option, .media-card, .track-row {',
  '  border-radius: var(--radius-lg);',
  '  transition: transform .15s ease, box-shadow .2s ease;',
  '}',
  '.theme-option { border: 1px solid color-mix(in srgb, var(--color-brand) 35%, var(--color-border-strong)); }',
  '.theme-option:hover { transform: translateY(-1px); box-shadow: 0 8px 20px -10px color-mix(in srgb, var(--color-brand) 70%, transparent); }',
  '.theme-option--active { background: var(--color-brand); color: var(--color-bg-base); border-color: transparent; }',
  '.media-card:hover, .track-row:hover { transform: translateY(-2px); }',
  '.mobile-nav__item { border-radius: 999px; transition: background-color .2s ease; }',
  '.mobile-nav__item--current { background: color-mix(in srgb, var(--color-brand) 18%, transparent); box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--color-brand) 45%, transparent); }',
  '.view, .panel { animation: design-fade .35s ease both; }',
  '.now-playing__cover, .player-mobile__cover { border-radius: var(--radius-lg); box-shadow: 0 0 0 1px var(--color-border-strong); }',
  '::selection { background: var(--color-brand); color: var(--color-bg-base); }',
  '@keyframes design-fade { from { opacity: 0; transform: translateY(8px); } to { opacity: 1; transform: none; } }',
].join('\n')

/** 由设计表单生成一个完整、可直接安装的 .tpskin 包（含预览图与资源清单） */
export function buildDesignPackage(d: SkinDesignInput): SkinPackage {
  const name = d.name.trim() || 'My Skin'
  const id = `local.${name.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '') || 'skin'}.${Date.now().toString(36)}`
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180">` +
    `<rect width="320" height="180" fill="${d.bg}"/>` +
    `<rect x="20" y="18" width="280" height="112" rx="14" fill="${d.surface}"/>` +
    `<circle cx="160" cy="74" r="34" fill="${d.brand}"/>` +
    `<text x="160" y="166" fill="${d.text}" font-family="sans-serif" font-size="14" text-anchor="middle">${escapeXml(name)}</text>` +
    `</svg>`
  return {
    format: 'tplayer-skin-package',
    formatVersion: 1,
    package: id,
    name,
    version: '1.0.0',
    author: d.author.trim() || 'local',
    description: d.description?.trim() || undefined,
    preview: 'preview',
    tokens: {
      '--color-bg-base': d.bg,
      '--color-bg-surface': d.surface,
      '--color-bg-elevated': d.surface,
      '--color-brand': d.brand,
      '--color-brand-solid': d.brand,
      '--color-brand-hover': d.brand,
      '--color-brand-active': d.brand,
      '--color-focus-ring': d.brand,
      '--color-text-primary': d.text,
    },
    css: DESIGN_CSS,
    resources: [
      {
        name: 'preview',
        path: 'preview.svg',
        mediaType: 'image/svg+xml',
        dataUri: `data:image/svg+xml,${encodeURIComponent(svg)}`,
      },
    ],
  }
}

/* ===================== Store ===================== */

export const useSkinsStore = defineStore('skins', () => {
  /* ---- 皮肤包状态 ---- */
  const installed = ref<Record<string, SkinPackage>>(loadInstalled())
  const activeId = ref<string | null>(readStr(K.active))

  /* ---- 皮肤配色状态 ---- */
  const accent = ref<string | null>(readStr(K.accent))
  const bd = readStr(K.backdrop)
  const backdropMode = ref<BackdropMode>(isBackdropMode(bd) ? bd : 'off')
  const gradientId = ref(readStr(K.gradient, LEGACY.gradient) ?? 'aurora')
  const textureId = ref(readStr(K.texture, LEGACY.texture) ?? 'grid')

  /* ---- 壁纸状态 ---- */
  const src = readStr(K.wpSource, LEGACY.wpSource)
  const wallpaperSource = ref<'local' | 'daily'>(src === 'daily' ? 'daily' : 'local')
  const fit = readStr(K.wpFit, LEGACY.wpFit)
  const wallpaperFit = ref<WallpaperFit>(fit === 'contain' ? 'contain' : 'cover')
  /** 运行时：后端返回的壁纸路径（不持久化，启动时按来源重新解析） */
  const wallpaperPath = ref<string | null>(null)
  const dailyWallpaper = ref<{ date: string; copyright: string; title: string } | null>(null)
  const nativeActive = ref(false)
  const wallpaperBusy = ref(false)

  /** 底纹层是否需要渲染（供 App.vue / TouchShell 使用） */
  const backdropActive = computed(() => backdropMode.value !== 'off')

  /* ---- 视觉应用（配色 + 底纹 + 壁纸） ---- */
  async function applyVisuals(): Promise<void> {
    applyAccent(accent.value)
    nativeActive.value = await applyBackdrop(backdropMode.value, {
      gradientId: gradientId.value,
      textureId: textureId.value,
      wallpaperPath: wallpaperPath.value,
      wallpaperFit: wallpaperFit.value,
    })
  }

  /** 任一外观状态变化：持久化偏好并重新应用（壁纸路径变化只触发重新应用） */
  watch(
    [accent, backdropMode, gradientId, textureId, wallpaperSource, wallpaperFit, wallpaperPath],
    () => {
      storeStr(K.accent, accent.value)
      storeStr(K.backdrop, backdropMode.value)
      storeStr(K.gradient, gradientId.value)
      storeStr(K.texture, textureId.value)
      storeStr(K.wpSource, wallpaperSource.value)
      storeStr(K.wpFit, wallpaperFit.value)
      void applyVisuals()
    },
  )

  /* ---- 皮肤包动作 ---- */

  function getActive(): SkinPackage | null {
    return activeId.value ? (installed.value[activeId.value] ?? null) : null
  }

  function applyActiveOnBoot(): void {
    applyDom(getActive())
  }

  function installFromText(text: string): string {
    const pkg = parseSkinPackage(text)
    installed.value = { ...installed.value, [pkg.package]: pkg }
    storeStr(K.installed, JSON.stringify(installed.value))
    activeId.value = pkg.package
    storeStr(K.active, pkg.package)
    applyDom(pkg)
    return pkg.package
  }

  async function installFromUrl(url: string): Promise<string> {
    const res = await fetch(url)
    if (!res.ok) throw new Error(t('skins.errDownloadFailed', { status: res.status }))
    return installFromText(await res.text())
  }

  function uninstall(pkgId: string): void {
    const next = { ...installed.value }
    delete next[pkgId]
    installed.value = next
    storeStr(K.installed, JSON.stringify(next))
    if (activeId.value === pkgId) clearActive()
  }

  /** 仅取消当前生效（保留已安装包），用于切回内置皮肤 */
  function clearActive(): void {
    activeId.value = null
    storeStr(K.active, null)
    applyDom(null)
  }

  function previewOf(pkgId: string): string | undefined {
    const pkg = installed.value[pkgId]
    return pkg ? resolvePreview(pkg) ?? undefined : undefined
  }

  function exampleList(): ReadonlyArray<{ pkg: string; name: string; url: string }> {
    return EXAMPLE_PACKAGES
  }

  async function loadExampleAt(url: string): Promise<SkinPackage> {
    const res = await fetch(url)
    if (!res.ok) throw new Error(t('skins.errDownloadFailed', { status: res.status }))
    return parseSkinPackage(await res.text())
  }

  /* ---- 皮肤配色动作 ---- */

  function setAccent(color: string | null): void {
    accent.value = color
  }

  function setGradient(id: string): void {
    gradientId.value = id
  }

  function setTexture(id: string): void {
    textureId.value = id
  }

  /** 切换底纹模式；进入壁纸模式且为每日来源但图未就位时立即拉取 */
  async function setBackdropMode(mode: BackdropMode): Promise<void> {
    backdropMode.value = mode
    if (mode === 'wallpaper' && wallpaperSource.value === 'daily' && !wallpaperPath.value) {
      await ensureDailyWallpaper()
    }
  }

  /* ---- 自定义壁纸动作 ---- */

  async function ensureDailyWallpaper(idx?: number): Promise<void> {
    const res = await fetchDailyWallpaper(idx)
    if (!res) return
    wallpaperPath.value = res.path
    dailyWallpaper.value = { date: res.date, copyright: res.copyright, title: res.title }
  }

  async function setWallpaperSource(source: 'local' | 'daily'): Promise<void> {
    if (source === wallpaperSource.value) return
    wallpaperSource.value = source
    if (source === 'daily') await ensureDailyWallpaper()
    else wallpaperPath.value = await readStoredWallpaperPath()
  }

  function setWallpaperFit(value: WallpaperFit): void {
    wallpaperFit.value = value
  }

  /** 导入本地图片：成功自动切到壁纸模式，让用户立刻看到效果 */
  async function importWallpaper(): Promise<boolean> {
    wallpaperBusy.value = true
    try {
      const stored = await importWallpaperFile()
      if (!stored) return false
      wallpaperSource.value = 'local'
      wallpaperPath.value = stored
      backdropMode.value = 'wallpaper'
      return true
    } finally {
      wallpaperBusy.value = false
    }
  }

  async function removeWallpaper(): Promise<void> {
    await removeWallpaperFile(wallpaperSource.value)
    if (wallpaperSource.value === 'daily') wallpaperSource.value = 'local'
    dailyWallpaper.value = null
    wallpaperPath.value = null
    if (backdropMode.value === 'wallpaper') backdropMode.value = 'solid'
  }

  async function refreshDailyWallpaper(): Promise<void> {
    await ensureDailyWallpaper(1 + Math.floor(Math.random() * 7))
  }

  async function clearDailyCache(): Promise<void> {
    await clearDailyWallpaperCache()
    dailyWallpaper.value = null
    if (wallpaperSource.value === 'daily') {
      wallpaperPath.value = null
      if (backdropMode.value === 'wallpaper') backdropMode.value = 'solid'
    }
  }

  /** 启动时按当前来源解析壁纸路径（仅壁纸模式需要） */
  async function loadWallpaperOnBoot(): Promise<void> {
    if (backdropMode.value !== 'wallpaper') return
    if (wallpaperSource.value === 'daily') await ensureDailyWallpaper()
    else wallpaperPath.value = await readStoredWallpaperPath()
  }

  /** 启动恢复总入口：皮肤包 + 配色 / 底纹 + 壁纸 */
  function applyAllOnBoot(): void {
    applyActiveOnBoot()
    void applyVisuals()
    void loadWallpaperOnBoot()
  }

  /* ---- 数据损坏保护：生效项若已不在已安装列表，回退清除 ---- */
  watch(activeId, (id) => {
    if (id && !installed.value[id]) {
      activeId.value = null
      storeStr(K.active, null)
      applyDom(null)
    }
  })

  return {
    // 状态
    installed, activeId, accent, backdropMode, gradientId, textureId,
    wallpaperSource, wallpaperFit, wallpaperPath, dailyWallpaper,
    nativeActive, wallpaperBusy, backdropActive,
    // 皮肤包
    getActive, applyActiveOnBoot, installFromText, installFromUrl, uninstall,
    clearActive, previewOf, exampleList, loadExampleAt,
    // 配色
    setAccent, setGradient, setTexture, setBackdropMode,
    // 壁纸
    ensureDailyWallpaper, setWallpaperSource, setWallpaperFit,
    importWallpaper, removeWallpaper, refreshDailyWallpaper, clearDailyCache,
    // 启动
    applyAllOnBoot,
  }
})
