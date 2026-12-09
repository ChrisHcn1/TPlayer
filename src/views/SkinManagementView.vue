<script setup lang="ts">
/**
 * 统一皮肤管理系统（Skin Management System）
 *
 * 把原先分散在三处的能力收拢为一个视图、四个页签：
 *  - 皮肤包：内置皮肤选择 + .tpskin 包的安装 / 卸载（后台管理式，仅这两个动作）；
 *  - 皮肤设计：填表生成符合「统一皮肤包规范」的 .tpskin 包，交给「皮肤包」页签安装或导出分享；
 *  - 配色：强调色 + 窗口底纹 + 渐变 / 纹理预设（原实验室「皮肤配色」）；
 *  - 壁纸：本地图片 / 每日 Bing + 铺放方式（原实验室「自定义壁纸」）。
 *
 * 状态与持久化全部由 stores/skins.ts 统一持有，本视图只做交互；
 * 与实验室（LabView）完全解耦——实验室不再包含任何皮肤相关条目。
 */
import { computed, ref } from 'vue'

import { t } from '../i18n'
import { useSettingsStore } from '../stores/settings'
import { useSkinsStore, buildDesignPackage, type SkinDesignInput } from '../stores/skins'
import { parseSkinPackage, resolvePreview, type SkinPackage } from '../skins/types'
import {
  ACCENT_PRESETS,
  GRADIENT_PRESETS,
  TEXTURE_PRESETS,
} from '../skins/visuals'
import type { BackdropMode, WallpaperFit } from '../services/lab'
import { PLATFORM_CAPS } from '../utils/platform'

type Tab = 'packages' | 'design' | 'colors' | 'wallpaper'

const caps = PLATFORM_CAPS
const settings = useSettingsStore()
const skins = useSkinsStore()

const tab = ref<Tab>('packages')
const TABS: { id: Tab; labelKey: string }[] = [
  { id: 'packages', labelKey: 'skins.tabPackages' },
  { id: 'design', labelKey: 'skins.tabDesign' },
  { id: 'colors', labelKey: 'skins.tabColors' },
  // 壁纸取色依赖桌面窗口效果能力；移动端无该能力，连页签都不展示。
  ...(caps.windowEffects ? [{ id: 'wallpaper' as Tab, labelKey: 'skins.tabWallpaper' }] : []),
]

/* ===================== 通用：内置皮肤 ===================== */

function selectBuiltin(s: 'classic' | 'vinyl'): void {
  settings.setSkin(s)
  skins.clearActive()
}

/* ===================== 页签 1：皮肤包 ===================== */

const skinUrl = ref('')
const skinFileInput = ref<HTMLInputElement | null>(null)
const pending = ref<SkinPackage | null>(null)
const errorMsg = ref<string | null>(null)

const pendingPreview = computed<string | undefined>(() =>
  pending.value ? resolvePreview(pending.value) ?? undefined : undefined,
)
const installedList = computed<SkinPackage[]>(() => Object.values(skins.installed))
const examples = computed(() => skins.exampleList())

function setPending(pkg: SkinPackage): void {
  pending.value = pkg
  errorMsg.value = null
}

function onPickPackage(e: Event): void {
  const input = e.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  if (!file) return
  void file.text().then((text) => {
    try {
      setPending(parseSkinPackage(text))
    } catch (err) {
      errorMsg.value = t('skins.invalid') + (err as Error).message
    }
  })
}

async function onLoadUrl(): Promise<void> {
  const url = skinUrl.value.trim()
  if (!url) return
  try {
    const res = await fetch(url)
    if (!res.ok) throw new Error(`HTTP ${res.status}`)
    setPending(parseSkinPackage(await res.text()))
    skinUrl.value = ''
  } catch (err) {
    errorMsg.value = t('skins.invalid') + (err as Error).message
  }
}

async function onLoadExample(url: string): Promise<void> {
  try {
    setPending(await skins.loadExampleAt(url))
  } catch (err) {
    errorMsg.value = t('skins.invalid') + (err as Error).message
  }
}

function confirmInstall(): void {
  if (!pending.value) return
  try {
    skins.installFromText(JSON.stringify(pending.value))
    pending.value = null
    errorMsg.value = null
  } catch (err) {
    errorMsg.value = t('skins.invalid') + (err as Error).message
  }
}

function previewOf(id: string): string | undefined {
  return skins.previewOf(id)
}

/* ===================== 页签 2：皮肤设计 ===================== */

const design = ref<SkinDesignInput>({
  name: '',
  author: '',
  description: '',
  bg: '#14110e',
  surface: '#1c1814',
  brand: '#e8934a',
  text: '#f4ece1',
})

const DESIGN_COLORS: { key: DesignColorKey; label: string }[] = [
  { key: 'bg', label: 'skins.designBg' },
  { key: 'surface', label: 'skins.designSurface' },
  { key: 'brand', label: 'skins.designBrand' },
  { key: 'text', label: 'skins.designText' },
]

/** 实时预览：与设计包生成逻辑一致的 SVG data URI */
const designPreview = computed<string>(() => {
  const d = design.value
  const name = d.name.trim() || t('skins.designName')
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180">` +
    `<rect width="320" height="180" fill="${d.bg}"/>` +
    `<rect x="20" y="18" width="280" height="112" rx="14" fill="${d.surface}"/>` +
    `<rect x="36" y="36" width="120" height="22" rx="11" fill="${d.brand}"/>` +
    `<circle cx="160" cy="74" r="30" fill="${d.brand}"/>` +
    `<rect x="36" y="106" width="180" height="8" rx="4" fill="${d.text}" opacity="0.6"/>` +
    `<text x="160" y="166" fill="${d.text}" font-family="sans-serif" font-size="14" text-anchor="middle">${name.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')}</text>` +
    `</svg>`
  return `data:image/svg+xml,${encodeURIComponent(svg)}`
})

type DesignColorKey = 'bg' | 'surface' | 'brand' | 'text'

function setDesignColor(key: DesignColorKey, value: string): void {
  design.value[key] = value
}

function buildFromDesign(): SkinPackage | null {
  if (!design.value.name.trim()) {
    errorMsg.value = t('skins.designNameRequired')
    tab.value = 'design'
    return null
  }
  return buildDesignPackage(design.value)
}

/** 生成并放入「皮肤包 → 待安装」，沿用统一安装流程 */
function onGenerate(): void {
  const pkg = buildFromDesign()
  if (!pkg) return
  setPending(pkg)
  tab.value = 'packages'
}

/** 导出为单文件 .tpskin，供离线分享 / 托管 */
function onExport(): void {
  const pkg = buildFromDesign()
  if (!pkg) return
  const blob = new Blob([JSON.stringify(pkg, null, 2)], { type: 'application/json' })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = `${pkg.package}.tpskin`
  a.click()
  URL.revokeObjectURL(url)
}

/* ===================== 页签 3：配色 ===================== */

interface BackdropOption {
  mode: BackdropMode
  labelKey: string
  hintKey: string
}

const BACKDROP_OPTIONS: BackdropOption[] = [
  { mode: 'off', labelKey: 'skins.backdrop.off', hintKey: 'skins.backdrop.offHint' },
  { mode: 'solid', labelKey: 'skins.backdrop.solid', hintKey: 'skins.backdrop.solidHint' },
  { mode: 'native', labelKey: 'skins.backdrop.native', hintKey: 'skins.backdrop.nativeHint' },
  { mode: 'gradient', labelKey: 'skins.backdrop.gradient', hintKey: 'skins.backdrop.gradientHint' },
  { mode: 'texture', labelKey: 'skins.backdrop.texture', hintKey: 'skins.backdrop.textureHint' },
  { mode: 'wallpaper', labelKey: 'skins.backdrop.wallpaper', hintKey: 'skins.backdrop.wallpaperHint' },
]

/** Android 无 Mica / Acrylic 原生窗口特效，隐藏 native 选项 */
const backdropOptions = computed(() =>
  BACKDROP_OPTIONS.filter((o) => caps.windowEffects || o.mode !== 'native'),
)
const backdropHintKey = computed(
  () => backdropOptions.value.find((o) => o.mode === skins.backdropMode)?.hintKey ?? '',
)

/* ===================== 页签 4：壁纸 ===================== */

const wallpaperMsg = ref('')

async function onImportWallpaper(): Promise<void> {
  wallpaperMsg.value = ''
  const ok = await skins.importWallpaper()
  if (!ok) wallpaperMsg.value = t('skins.importFailed')
}

async function onRemoveWallpaper(): Promise<void> {
  await skins.removeWallpaper()
  wallpaperMsg.value = t('skins.removed')
}

async function onRefreshDaily(): Promise<void> {
  await skins.refreshDailyWallpaper()
}

async function onClearDaily(): Promise<void> {
  await skins.clearDailyCache()
  wallpaperMsg.value = t('skins.dailyCleared')
}

function onFitChange(fit: WallpaperFit): void {
  skins.setWallpaperFit(fit)
}
</script>

<template>
  <div class="sm">
    <p class="sm__desc">{{ t('skins.desc') }}</p>

    <!-- 页签导航 -->
    <div class="sm__tabs" role="tablist">
      <button
        v-for="item in TABS"
        :key="item.id"
        type="button"
        role="tab"
        :aria-selected="tab === item.id"
        class="sm__tab"
        :class="{ 'sm__tab--active': tab === item.id }"
        @click="tab = item.id"
      >
        {{ t(item.labelKey) }}
      </button>
    </div>

    <!-- ========== 皮肤包 ========== -->
    <div v-if="tab === 'packages'" class="sm__panel">
      <div class="sm__group">
        <div class="sm__group-title">{{ t('skins.builtin') }}</div>
        <div class="sm__row">
          <button
            type="button"
            class="sm-btn"
            :class="{ 'sm-btn--active': settings.skin === 'classic' && !skins.activeId }"
            @click="selectBuiltin('classic')"
          >
            {{ t('skins.classic') }}
          </button>
          <button
            type="button"
            class="sm-btn"
            :class="{ 'sm-btn--active': settings.skin === 'vinyl' && !skins.activeId }"
            @click="selectBuiltin('vinyl')"
          >
            {{ t('skins.vinyl') }}
          </button>
        </div>
      </div>

      <div class="sm__group">
        <div class="sm__group-title">{{ t('skins.sourceTitle') }}</div>
        <div class="sm__row sm__row--wrap">
          <button type="button" class="sm-btn" @click="skinFileInput?.click()">
            {{ t('skins.selectPackage') }}
          </button>
          <input
            ref="skinFileInput"
            type="file"
            accept=".json,application/json,.tpskin"
            hidden
            @change="onPickPackage"
          />
          <span class="sm__sep">{{ t('skins.orUrl') }}</span>
          <input
            class="sm-input"
            v-model="skinUrl"
            :placeholder="t('skins.urlPlaceholder')"
            @keyup.enter="onLoadUrl"
          />
          <button type="button" class="sm-btn" @click="onLoadUrl">
            {{ t('skins.loadUrl') }}
          </button>
        </div>
        <div class="sm__examples">
          <span class="sm__label">{{ t('skins.examples') }}</span>
          <button
            v-for="ex in examples"
            :key="ex.pkg"
            type="button"
            class="sm-chip"
            @click="onLoadExample(ex.url)"
          >
            {{ ex.name }}
          </button>
        </div>
      </div>

      <!-- 待安装：唯一的「安装」动作 -->
      <div v-if="pending" class="sm-card sm-card--pending">
        <img v-if="pendingPreview" :src="pendingPreview" class="sm-preview" alt="preview" />
        <div v-else class="sm-preview sm-preview--empty">{{ t('skins.noPreview') }}</div>
        <div class="sm-card__meta">
          <strong>
            {{ pending.name }}
            <span v-if="skins.activeId === pending.package" class="sm-tag">{{ t('skins.active') }}</span>
          </strong>
          <span class="sm-sub">{{ pending.package }} · v{{ pending.version }} · @{{ pending.author }}</span>
          <span v-if="pending.description" class="sm-sub">{{ pending.description }}</span>
        </div>
        <div class="sm-card__actions">
          <button type="button" class="sm-btn sm-btn--mini sm-btn--primary" @click="confirmInstall">
            {{ t('skins.install') }}
          </button>
        </div>
      </div>

      <p v-if="errorMsg" class="sm-error">{{ errorMsg }}</p>

      <!-- 已安装：唯一的「卸载」动作 -->
      <div class="sm__group">
        <div class="sm__group-title">{{ t('skins.installedTitle') }}</div>
        <ul v-if="installedList.length" class="sm-list">
          <li v-for="pkg in installedList" :key="pkg.package" class="sm-card">
            <img v-if="previewOf(pkg.package)" :src="previewOf(pkg.package)" class="sm-preview" alt="preview" />
            <div v-else class="sm-preview sm-preview--empty">{{ t('skins.noPreview') }}</div>
            <div class="sm-card__meta">
              <strong>
                {{ pkg.name }}
                <span v-if="skins.activeId === pkg.package" class="sm-tag">{{ t('skins.active') }}</span>
              </strong>
              <span class="sm-sub">{{ pkg.package }} · v{{ pkg.version }} · @{{ pkg.author }}</span>
              <span v-if="pkg.description" class="sm-sub">{{ pkg.description }}</span>
            </div>
            <div class="sm-card__actions">
              <button type="button" class="sm-btn sm-btn--mini sm-btn--ghost" @click="skins.uninstall(pkg.package)">
                {{ t('skins.uninstall') }}
              </button>
            </div>
          </li>
        </ul>
        <p v-else class="sm-empty">{{ t('skins.empty') }}</p>
      </div>
    </div>

    <!-- ========== 皮肤设计 ========== -->
    <div v-else-if="tab === 'design'" class="sm__panel">
      <p class="sm__hint">{{ t('skins.designDesc') }}</p>
      <div class="sm-design">
        <div class="sm-design__form">
          <label class="sm-field">
            <span>{{ t('skins.designName') }}</span>
            <input v-model="design.name" :placeholder="t('skins.designName')" />
          </label>
          <label class="sm-field">
            <span>{{ t('skins.designAuthor') }}</span>
            <input v-model="design.author" :placeholder="t('skins.designAuthor')" />
          </label>
          <label class="sm-field sm-field--wide">
            <span>{{ t('skins.designDescLabel') }}</span>
            <input v-model="design.description" :placeholder="t('skins.designDescLabel')" />
          </label>
          <label v-for="c in DESIGN_COLORS" :key="c.key" class="sm-field sm-field--color">
            <span>{{ t(c.label) }}</span>
            <input
              type="color"
              :value="design[c.key]"
              @input="setDesignColor(c.key, ($event.target as HTMLInputElement).value)"
            />
          </label>
        </div>
        <div class="sm-design__preview">
          <span class="sm__label">{{ t('skins.designPreview') }}</span>
          <img :src="designPreview" class="sm-design__img" alt="design preview" />
        </div>
      </div>
      <div class="sm__row sm__row--wrap">
        <button type="button" class="sm-btn sm-btn--primary" @click="onGenerate">
          {{ t('skins.designGenerate') }}
        </button>
        <button type="button" class="sm-btn sm-btn--ghost" @click="onExport">
          {{ t('skins.designExport') }}
        </button>
      </div>
      <p class="sm__hint">{{ t('skins.designHint') }}</p>
    </div>

    <!-- ========== 配色 ========== -->
    <div v-else-if="tab === 'colors'" class="sm__panel">
      <div class="sm__group">
        <div class="sm__group-title">{{ t('skins.accent') }}</div>
        <div class="sm-swatches">
          <button
            v-for="p in ACCENT_PRESETS"
            :key="p.value"
            type="button"
            class="sm-swatch"
            :class="{ 'sm-swatch--active': skins.accent === p.value }"
            :style="{ background: p.value }"
            :title="t(p.nameKey)"
            :aria-label="t(p.nameKey)"
            @click="skins.setAccent(p.value)"
          />
        </div>
        <div class="sm__row sm__row--wrap">
          <label class="sm-field sm-field--color sm-field--inline">
            <span>{{ t('skins.accentCustom') }}</span>
            <input
              type="color"
              :value="skins.accent ?? '#7a95ff'"
              @input="skins.setAccent(($event.target as HTMLInputElement).value)"
            />
          </label>
          <button type="button" class="sm-btn sm-btn--ghost" @click="skins.setAccent(null)">
            {{ t('skins.accentReset') }}
          </button>
        </div>
      </div>

      <div class="sm__group">
        <div class="sm__group-title">{{ t('skins.backdropTitle') }}</div>
        <div class="sm-modes">
          <button
            v-for="o in backdropOptions"
            :key="o.mode"
            type="button"
            class="sm-mode"
            :class="{ 'sm-mode--active': skins.backdropMode === o.mode }"
            :title="t(o.hintKey)"
            @click="skins.setBackdropMode(o.mode)"
          >
            {{ t(o.labelKey) }}
          </button>
        </div>
        <p class="sm__hint">{{ backdropHintKey ? t(backdropHintKey) : '' }}</p>
        <p v-if="skins.backdropMode === 'native' && !skins.nativeActive" class="sm__hint sm__warn">
          {{ t('skins.nativeFallback') }}
        </p>

        <div v-if="skins.backdropMode === 'gradient'" class="sm-presets">
          <span class="sm__label">{{ t('skins.gradientPresets') }}</span>
          <div class="sm__row sm__row--wrap">
            <button
              v-for="g in GRADIENT_PRESETS"
              :key="g.id"
              type="button"
              class="sm-preset"
              :class="{ 'sm-preset--active': skins.gradientId === g.id }"
              :style="{ background: g.css }"
              :title="t(g.nameKey)"
              @click="skins.setGradient(g.id)"
            >
              <span>{{ t(g.nameKey) }}</span>
            </button>
          </div>
        </div>

        <div v-if="skins.backdropMode === 'texture'" class="sm-presets">
          <span class="sm__label">{{ t('skins.texturePresets') }}</span>
          <div class="sm__row sm__row--wrap">
            <button
              v-for="tex in TEXTURE_PRESETS"
              :key="tex.id"
              type="button"
              class="sm-preset sm-preset--chip"
              :class="{ 'sm-preset--active': skins.textureId === tex.id }"
              :title="t(tex.nameKey)"
              @click="skins.setTexture(tex.id)"
            >
              {{ t(tex.nameKey) }}
            </button>
          </div>
        </div>
      </div>
    </div>

    <!-- ========== 壁纸 ========== -->
    <div v-else class="sm__panel">
      <p class="sm__hint">{{ t('skins.wallpaperDesc') }}</p>

      <div class="sm__group">
        <div class="sm__group-title">{{ t('skins.source') }}</div>
        <div class="sm__row">
          <label class="sm-radio" :class="{ 'sm-radio--on': skins.wallpaperSource === 'local' }">
            <input
              type="radio"
              name="sm-wallpaper-source"
              :checked="skins.wallpaperSource === 'local'"
              @change="skins.setWallpaperSource('local')"
            />
            <span>{{ t('skins.sourceLocal') }}</span>
          </label>
          <label class="sm-radio" :class="{ 'sm-radio--on': skins.wallpaperSource === 'daily' }">
            <input
              type="radio"
              name="sm-wallpaper-source"
              :checked="skins.wallpaperSource === 'daily'"
              @change="skins.setWallpaperSource('daily')"
            />
            <span>{{ t('skins.sourceDaily') }}</span>
          </label>
        </div>
      </div>

      <!-- 本地图片 -->
      <template v-if="skins.wallpaperSource === 'local'">
        <div class="sm__row sm__row--wrap">
          <button type="button" class="sm-btn" :disabled="skins.wallpaperBusy" @click="onImportWallpaper">
            {{ skins.wallpaperBusy ? t('skins.importing') : (skins.wallpaperPath ? t('skins.replace') : t('skins.import')) }}
          </button>
          <button v-if="skins.wallpaperPath" type="button" class="sm-btn sm-btn--danger" @click="onRemoveWallpaper">
            {{ t('skins.remove') }}
          </button>
          <span class="sm__label">
            {{ skins.wallpaperPath ? t('skins.imported') : t('skins.notImported') }}
          </span>
        </div>
        <div v-if="skins.wallpaperPath" class="sm__group">
          <div class="sm__group-title">{{ t('skins.fit') }}</div>
          <div class="sm__row">
            <label class="sm-radio" :class="{ 'sm-radio--on': skins.wallpaperFit === 'cover' }">
              <input type="radio" name="sm-wallpaper-fit" :checked="skins.wallpaperFit === 'cover'" @change="onFitChange('cover')" />
              <span>{{ t('skins.fitCover') }}</span>
            </label>
            <label class="sm-radio" :class="{ 'sm-radio--on': skins.wallpaperFit === 'contain' }">
              <input type="radio" name="sm-wallpaper-fit" :checked="skins.wallpaperFit === 'contain'" @change="onFitChange('contain')" />
              <span>{{ t('skins.fitContain') }}</span>
            </label>
          </div>
        </div>
      </template>

      <!-- 每日 Bing -->
      <template v-else>
        <div class="sm__row sm__row--wrap">
          <button type="button" class="sm-btn" @click="onRefreshDaily">{{ t('skins.refresh') }}</button>
          <button type="button" class="sm-btn" @click="onClearDaily">{{ t('skins.clearCache') }}</button>
          <button type="button" class="sm-btn sm-btn--danger" @click="onRemoveWallpaper">{{ t('skins.stopDaily') }}</button>
        </div>
        <p v-if="skins.dailyWallpaper" class="sm__hint">
          {{ skins.dailyWallpaper.title ? `${skins.dailyWallpaper.title} · ` : '' }}{{ skins.dailyWallpaper.copyright || t('skins.dailyFallback') }}
        </p>
        <p class="sm__hint">{{ t('skins.dailyHint') }}</p>
      </template>

      <p v-if="wallpaperMsg" class="sm__hint sm__warn">{{ wallpaperMsg }}</p>
      <p class="sm__hint">{{ t('skins.wallpaperModeHint') }}</p>
    </div>
  </div>
</template>

<style scoped>
.sm {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}
.sm__desc {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
  line-height: 1.6;
}

/* 页签 */
.sm__tabs {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-1);
  padding: 3px;
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: 999px;
}
.sm__tab {
  flex: 1 1 auto;
  min-width: 76px;
  padding: var(--space-2) var(--space-3);
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  background-color: transparent;
  border: 0;
  border-radius: 999px;
  cursor: pointer;
  transition: background-color 0.15s, color 0.15s;
}
.sm__tab:hover { color: var(--color-text-primary); }
.sm__tab--active {
  color: var(--color-brand);
  background-color: var(--color-bg-surface);
  box-shadow: var(--shadow-elevation-1);
  font-weight: 600;
}

.sm__panel { display: flex; flex-direction: column; gap: var(--space-4); }
.sm__group { display: flex; flex-direction: column; gap: var(--space-2); }
.sm__group-title {
  font-size: var(--font-size-sm);
  font-weight: 600;
  color: var(--color-text-primary);
}
.sm__row { display: flex; align-items: center; gap: var(--space-2); }
.sm__row--wrap { flex-wrap: wrap; }
.sm__sep, .sm__label {
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}
.sm__hint {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
  line-height: 1.6;
}
.sm__warn { color: var(--color-warning, var(--color-brand)); }
.sm-error {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-danger);
}
.sm-empty {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

/* 按钮 / 输入 */
.sm-btn {
  width: auto;
  padding: var(--space-2) var(--space-3);
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  cursor: pointer;
  transition: color 0.15s, border-color 0.15s, background-color 0.15s;
}
.sm-btn:hover { color: var(--color-text-primary); border-color: var(--color-border-strong); }
.sm-btn:disabled { opacity: 0.6; cursor: not-allowed; }
.sm-btn--active { color: var(--color-brand); border-color: var(--color-brand); }
.sm-btn--primary { color: var(--color-on-brand, #fff); background-color: var(--color-brand); border-color: transparent; }
.sm-btn--ghost { background-color: transparent; }
.sm-btn--danger { color: var(--color-danger); }
.sm-btn--mini { padding: var(--space-1) var(--space-3); }
.sm-input {
  flex: 1 1 200px;
  min-width: 0;
  height: 34px;
  padding: 0 var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
  background-color: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
}
.sm-input:focus-visible { outline: 2px solid var(--color-focus-ring); outline-offset: 1px; }

/* 示例画廊 */
.sm__examples { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); margin-top: var(--space-1); }
.sm-chip {
  padding: var(--space-1) var(--space-3);
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: 999px;
  cursor: pointer;
  transition: color 0.15s, border-color 0.15s;
}
.sm-chip:hover { color: var(--color-text-primary); border-color: var(--color-border-strong); }

/* 皮肤包卡片 */
.sm-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--space-2); }
.sm-card {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  padding: var(--space-2) var(--space-3);
  background-color: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
}
.sm-card--pending { border-color: var(--color-border-strong); margin-top: calc(-1 * var(--space-1)); }
.sm-preview {
  flex: 0 0 auto;
  width: 96px;
  height: 54px;
  border-radius: var(--radius-sm);
  object-fit: cover;
  background-color: var(--color-bg-elevated);
}
.sm-preview--empty {
  display: flex; align-items: center; justify-content: center;
  padding: 0 var(--space-2);
  font-size: var(--font-size-xs); text-align: center;
  color: var(--color-text-tertiary);
}
.sm-card__meta { flex: 1 1 auto; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
.sm-card__meta strong { font-size: var(--font-size-sm); font-weight: 600; }
.sm-card__actions { flex: 0 0 auto; }
.sm-sub { font-size: var(--font-size-xs); color: var(--color-text-tertiary); word-break: break-all; }
.sm-tag {
  margin-left: var(--space-2);
  padding: 1px 6px;
  font-size: var(--font-size-xs);
  font-weight: 600;
  color: var(--color-brand);
  background-color: color-mix(in srgb, var(--color-brand) 16%, transparent);
  border-radius: 999px;
}

/* 设计器 */
.sm-design { display: grid; grid-template-columns: 1fr 1fr; gap: var(--space-4); }
.sm-design__form { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--space-3); }
.sm-design__preview { display: flex; flex-direction: column; gap: var(--space-2); }
.sm-design__img {
  width: 100%;
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
}
.sm-field { display: flex; flex-direction: column; gap: var(--space-1); font-size: var(--font-size-xs); color: var(--color-text-secondary); }
.sm-field--wide { grid-column: 1 / -1; }
.sm-field--inline { flex-direction: row; align-items: center; gap: var(--space-2); }
.sm-field input {
  height: 34px;
  padding: 0 var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
}
.sm-field input[type='color'] { padding: 2px; cursor: pointer; width: 100%; }
.sm-field--inline input[type='color'] { width: 48px; }

/* 配色 */
.sm-swatches { display: flex; flex-wrap: wrap; gap: var(--space-2); }
.sm-swatch {
  width: 28px; height: 28px;
  border: 2px solid transparent;
  border-radius: 50%;
  cursor: pointer;
  transition: transform 0.15s, box-shadow 0.15s;
}
.sm-swatch:hover { transform: scale(1.1); }
.sm-swatch--active { border-color: var(--color-text-primary); box-shadow: 0 0 0 2px var(--color-bg-base); }
.sm-modes { display: flex; flex-wrap: wrap; gap: var(--space-2); }
.sm-mode {
  padding: var(--space-1) var(--space-3);
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  cursor: pointer;
}
.sm-mode--active { color: var(--color-brand); border-color: var(--color-brand); }
.sm-presets { display: flex; flex-direction: column; gap: var(--space-2); }
.sm-preset {
  min-width: 84px;
  min-height: 46px;
  padding: var(--space-1) var(--space-2);
  display: flex; align-items: flex-end; justify-content: center;
  font-size: var(--font-size-xs);
  color: #fff;
  text-shadow: 0 1px 3px rgba(0,0,0,.6);
  border: 2px solid transparent;
  border-radius: var(--radius-sm);
  cursor: pointer;
}
.sm-preset--active { border-color: var(--color-brand); }
.sm-preset--chip {
  min-height: 34px;
  color: var(--color-text-secondary);
  background-color: var(--color-bg-surface);
  text-shadow: none;
  border-color: var(--color-border-subtle);
}
.sm-preset--chip.sm-preset--active { color: var(--color-brand); }

/* 壁纸 */
.sm-radio {
  display: inline-flex; align-items: center; gap: var(--space-1);
  padding: var(--space-1) var(--space-3);
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  cursor: pointer;
}
.sm-radio--on { color: var(--color-brand); border-color: var(--color-brand); }
.sm-radio input { margin: 0; }

@media (max-width: 640px) {
  .sm-design { grid-template-columns: 1fr; }
  .sm-design__form { grid-template-columns: repeat(2, minmax(0, 1fr)); }
}
</style>
