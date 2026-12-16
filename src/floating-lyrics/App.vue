<script setup lang="ts">
/**
 * 悬浮歌词窗口（独立 Tauri WebView，Windows / macOS / Linux 共用）
 *
 *  - 纯文字、无背景；宽度按歌词内容与屏幕可用宽度自适应，始终单行，超长省略号截断；
 *  - 整体可拖动（调用 getCurrentWindow().startDragging()）；双击歌词区域唤起主界面；
 *  - 实时显示当前歌词行，随播放进度同步（player store 订阅 playback://event，与后端同源）；
 *  - 控制：播放/暂停、下一首、设置（字号/颜色）、隐藏（关闭本窗口）；
 *  - 字号与颜色持久化到窗口级 localStorage，调整实时生效。
 */
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { getCurrentWindow, LogicalSize, PhysicalPosition } from '@tauri-apps/api/window'

import { usePlayerStore } from '../stores/player'
import { useLyricsStore } from '../stores/lyrics'
import { useFloatingLyrics } from '../lab/features/floating-lyrics'
import { callCommand } from '../services/ipc'
import { toSingleLineLyric } from '../utils/lyrics'
import { t } from '../i18n'
import Icon from '../components/common/Icon.vue'

const playerStore = usePlayerStore()
const lyricsStore = useLyricsStore()
const fl = useFloatingLyrics()

/** 任务栏模式：由 Rust 打开窗口时带 ?mode=taskbar；只渲染精简单行，无控制栏 */
const taskbarMode = new URLSearchParams(window.location.search).get('mode') === 'taskbar'

// 在组件 setup 上下文里初始化播放 store：仅订阅 playback://event + 拉快照
// （skipBackendInit 避免触发后端 player_init 的续播副作用），与后端同源实时同步。
onMounted(async () => {
  playerStore
    .init({ skipBackendInit: true })
    .catch((e) => console.error('[floating-lyrics] player store init failed:', e))
  void getCurrentWindow().setTitle(
    t(taskbarMode ? 'taskbarLyrics.windowTitle' : 'floatingLyrics.windowTitle'),
  )
  // 首帧完成后再按内容尺寸贴合一次窗口
  void nextTick(fitWindow)
  if (taskbarMode) {
    // 任务栏歌词位置由 Rust 按工作区底边确定，不恢复悬浮窗记忆位置，也不做副屏回落
    return
  }
  // 恢复上次拖动后的位置（无记录则保持 Rust 的居中）
  const saved = loadPos()
  if (saved) {
    try {
      await getCurrentWindow().setPosition(new PhysicalPosition(saved.x, saved.y))
    } catch (e) {
      console.error('[floating-lyrics] 恢复窗口位置失败:', e)
    }
  }
  // 副屏回落：记忆位置若已落在任何显示器之外（副屏拔除等），回到主屏居中
  await ensureOnScreen()
  // 拖拽结束后记录位置，使「可拖动」真正持久（重开/重启后保留）
  window.addEventListener('pointerup', savePos)
  window.addEventListener('pointermove', onPointerMoveForDrag)
})

onUnmounted(() => {
  window.removeEventListener('pointerup', savePos)
  window.removeEventListener('pointermove', onPointerMoveForDrag)
})

const snapshot = computed(() => playerStore.snapshot)
const isPlaying = computed(() => snapshot.value.status === 'playing')

let dragStartX = 0
let dragStartY = 0
let lastDragAt = 0
/** 已有记忆位置（含本次会话拖动过）时尊重用户摆放，否则尺寸变化后保持窗口居中 */
let userPositioned = loadPos() !== null

/** 拖动窗口：点击非按钮/表单区域即触发系统级拖动 */
async function onDragHandleDown(e: PointerEvent): Promise<void> {
  if (taskbarMode) return
  if ((e.target as HTMLElement).closest('button, input, select, textarea, label, [contenteditable="true"]'))
    return
  dragStartX = e.clientX
  dragStartY = e.clientY
  await getCurrentWindow().startDragging()
}

/** 拖动超过阈值时记录时间戳，避免拖完窗口后误触双击回主界面 */
function onPointerMoveForDrag(e: PointerEvent): void {
  if (!e.buttons) return
  if (Math.hypot(e.clientX - dragStartX, e.clientY - dragStartY) > 6) {
    lastDragAt = Date.now()
    userPositioned = true
  }
}

/** 双击歌词区域：唤起主窗口（若已被释放则重建），与托盘入口同源 */
async function activateMain(): Promise<void> {
  if (Date.now() - lastDragAt < 350) return
  try {
    await callCommand('floating_lyrics_activate_main')
  } catch (e) {
    console.error('[floating-lyrics] 唤起主界面失败:', e)
  }
}

/** 歌词随曲目切换加载，并实时取当前行 */
watch(
  () => snapshot.value.trackId,
  (id) => {
    if (id) void lyricsStore.load(id)
    else lyricsStore.clear()
  },
  { immediate: true },
)

/** 当前行原文 + 译文（双语 LRC 解析时译文已合并到 line.translation） */
const currentLine = computed(() => {
  const l = lyricsStore.lyrics
  if (!l) return { text: '', translation: '' }
  const idx = lyricsStore.currentLineIndexAt(snapshot.value.positionMs, snapshot.value.durationMs)
  // 未命中（静态歌词 / 进度还没到第一行）时回退首句，与触屏外壳、Android 原生悬浮窗
  // 一致；否则「有歌词但没时间轴」的曲目会被误判成「无歌词」。
  const line = l.lines[idx >= 0 ? idx : 0]
  return {
    text: toSingleLineLyric(line?.text ?? ''),
    translation: toSingleLineLyric(line?.translation ?? ''),
  }
})

/* ---- 个性化设置（持久化到窗口级 localStorage） ---- */
const STORE_PREFIX = 'tplayer.floatingLyrics.'
function load<T>(key: string, def: T): T {
  try {
    const v = localStorage.getItem(STORE_PREFIX + key)
    return v === null ? def : (JSON.parse(v) as T)
  } catch {
    return def
  }
}
function save(key: string, val: unknown): void {
  try {
    localStorage.setItem(STORE_PREFIX + key, JSON.stringify(val))
  } catch {
    /* 存储不可用等：忽略 */
  }
}

/** 读取已记忆的窗口位置；无记录返回 null（届时由 Rust 居中） */
function loadPos(): { x: number; y: number } | null {
  return load<{ x: number; y: number } | null>('position', null)
}
/** 拖拽结束后记录位置，使「可拖动」跨重开/重启保留 */
function savePos(): void {
  getCurrentWindow()
    .outerPosition()
    .then((p) => save('position', { x: p.x, y: p.y }))
    .catch(() => {})
}

/** 副屏回落：若记忆位置已落在当前屏幕之外（如副屏被拔除 / 分辨率变化），回到当前屏居中 */
async function ensureOnScreen(): Promise<void> {
  try {
    const win = getCurrentWindow()
    const pos = await win.outerPosition()
    const size = await win.outerSize()
    // 该 Tauri 版本未导出 availableMonitors；用 DOM screen 判定当前可见屏边界
    const scr = screen as unknown as { left: number; top: number; width: number; height: number }
    const sl = scr.left ?? 0
    const st = scr.top ?? 0
    const sw = scr.width ?? 0
    const sh = scr.height ?? 0
    if (!sw || !sh) return
    const cx = pos.x + size.width / 2
    const cy = pos.y + size.height / 2
    const visible = cx >= sl && cx <= sl + sw && cy >= st && cy <= st + sh
    if (!visible) await win.center()
  } catch (e) {
    console.error('[floating-lyrics] 副屏回落失败:', e)
  }
}

/** 当前显示文本（原文 + 译文，各自强制单行，超宽部分省略） */
const displayText = ref('')
const displayTranslation = ref('')

/** 字号（px） */
const fontSize = ref(load('fontSize', 22))
/** 歌词文字颜色 */
const color = ref(load('color', '#ffffff'))
/** 是否展开设置面板（展开会改变窗口高度，需重新贴合窗口） */
const showSettings = ref(false)
/** 鼠标是否悬停在组件上：仅悬停时显示控制按钮，保持默认极简 */
const hovering = ref(false)

watch(fontSize, (v) => save('fontSize', v))
watch(color, (v) => save('color', v))

const WINDOW_MARGIN = 16
const ROOT_PADDING_X = 16
const WIDTH_SAFETY = 16
const MIN_WINDOW_WIDTH = 180

/** 当前屏幕可用宽度（CSS 逻辑像素）：无固定行宽，仅保留边界保护 */
function availableScreenWidth(): number {
  const s = screen as unknown as { availWidth?: number; width?: number }
  const value = s.availWidth ?? s.width ?? window.innerWidth
  return Math.max(MIN_WINDOW_WIDTH, Math.floor(value - WINDOW_MARGIN))
}

type MeasureText = (text: string) => number

/**
 * 用真实歌词节点的字体样式做 DOM 实测。
 * 必须取 `.fl-win__line`（600 字重），不能用根容器（普通字重），否则会按偏窄的细体宽度建窗。
 */
function textMeasurer(source: HTMLElement): { measure: MeasureText; dispose: () => void } {
  const style = getComputedStyle(source)
  const probe = document.createElement('span')
  probe.style.position = 'fixed'
  probe.style.left = '-9999px'
  probe.style.top = '0'
  probe.style.visibility = 'hidden'
  probe.style.whiteSpace = 'pre'
  probe.style.fontFamily = style.fontFamily
  probe.style.fontSize = style.fontSize
  probe.style.fontStyle = style.fontStyle
  probe.style.fontWeight = style.fontWeight
  probe.style.letterSpacing = style.letterSpacing
  probe.style.textTransform = style.textTransform
  document.body.appendChild(probe)
  return {
    measure: (text: string): number => {
      probe.textContent = text
      return probe.getBoundingClientRect().width
    },
    dispose: (): void => {
      probe.remove()
    },
  }
}

/** 窗口贴近单行文字；超过屏幕可用宽度时由 CSS 单行省略号截断 */
async function fitWindow(): Promise<void> {
  const root = document.querySelector('.fl-win') as HTMLElement | null
  if (!root) return
  const lyricLine = document.querySelector('.fl-win__line') as HTMLElement | null
  const measurer = textMeasurer(lyricLine ?? root)
  try {
    const win = getCurrentWindow()
    const { text: lyric, translation } = currentLine.value
    const maxWindowWidth = availableScreenWidth()
    // 原文与译文取较宽者作为窗口宽度基准，避免译文被挤压省略
    const naturalWidth = Math.max(measurer.measure(lyric), measurer.measure(translation))
    const minWidth = Math.max(MIN_WINDOW_WIDTH, showSettings.value ? 260 : 160)
    const targetWidth = Math.round(
      Math.min(maxWindowWidth, Math.max(minWidth, Math.ceil(naturalWidth) + ROOT_PADDING_X + WIDTH_SAFETY)),
    )
    if (displayText.value !== lyric || displayTranslation.value !== translation) {
      displayText.value = lyric
      displayTranslation.value = translation
      await nextTick()
    }
    const height = Math.ceil(root.getBoundingClientRect().height)
    // 窗口贴合文字后宽度会变。Tauri 的 setSize 保持左上角不动，若不做补偿，
    // 窗口会向左"缩水"，歌词看起来就是左对齐。这里按中心点重定位。
    const beforePos = await win.outerPosition()
    const beforeSize = await win.outerSize()
    await win.setSize(new LogicalSize(targetWidth, Math.max(32, height + 1)))
    const afterSize = await win.outerSize()
    if (taskbarMode) {
      // 任务栏歌词：只锁定水平中心（贴底边由 Rust 定位），文字变化不左右漂移
      const centerX = beforePos.x + beforeSize.width / 2
      await win.setPosition(
        new PhysicalPosition(Math.round(centerX - afterSize.width / 2), beforePos.y),
      )
    } else if (!userPositioned) {
      // 未被用户拖动：保持窗口中心不动，歌词真正居中
      const centerX = beforePos.x + beforeSize.width / 2
      const centerY = beforePos.y + beforeSize.height / 2
      await win.setPosition(
        new PhysicalPosition(
          Math.round(centerX - afterSize.width / 2),
          Math.round(centerY - afterSize.height / 2),
        ),
      )
      await clampWindowPosition()
    } else {
      await clampWindowPosition()
    }
  } catch (e) {
    console.error('[floating-lyrics] 调整窗口尺寸失败:', e)
  } finally {
    measurer.dispose()
  }
}

/** 窗口变宽/变高后收回屏幕边界，保证纯文字浮层不会越出屏幕 */
async function clampWindowPosition(): Promise<void> {
  try {
    const win = getCurrentWindow()
    const pos = await win.outerPosition()
    const size = await win.outerSize()
    const scr = screen as unknown as {
      availLeft?: number
      availTop?: number
      left?: number
      top?: number
      availWidth?: number
      availHeight?: number
      width?: number
      height?: number
    }
    const left = scr.availLeft ?? scr.left ?? 0
    const top = scr.availTop ?? scr.top ?? 0
    const widthAvailable = scr.availWidth ?? scr.width ?? 0
    const heightAvailable = scr.availHeight ?? scr.height ?? 0
    if (!widthAvailable || !heightAvailable) return
    const x = Math.min(Math.max(pos.x, left), Math.max(left, left + widthAvailable - size.width))
    const y = Math.min(Math.max(pos.y, top), Math.max(top, top + heightAvailable - size.height))
    if (x !== pos.x || y !== pos.y) await win.setPosition(new PhysicalPosition(x, y))
  } catch (e) {
    console.error('[floating-lyrics] 窗口边界校正失败:', e)
  }
}

// 歌词 / 字号变化会改变文本宽度；设置面板展开、悬停进出都会改高度 —— 均需重新贴合窗口
watch([currentLine, fontSize, showSettings, hovering], () => {
  void nextTick(fitWindow)
})

function togglePlay(): void {
  if (isPlaying.value) void playerStore.pause()
  else void playerStore.resume()
}
function next(): void {
  void playerStore.next()
}
function hide(): void {
  void fl.close()
}
</script>

<template>
  <div
    class="fl-win"
    :class="{ 'is-hover': hovering, 'fl-win--taskbar': taskbarMode }"
    :style="{ fontSize: (taskbarMode ? 15 : fontSize) + 'px', color }"
    @pointerdown="onDragHandleDown"
    @dblclick.stop="taskbarMode ? undefined : activateMain"
    @mouseenter="hovering = true"
    @mouseleave="hovering = false"
  >
    <div class="fl-win__line">
      {{ displayText || t('lab.floating.noLyrics') }}
    </div>
    <div v-if="displayTranslation" class="fl-win__translation">
      {{ displayTranslation }}
    </div>

    <div v-if="!taskbarMode" class="fl-win__controls">
      <button
        type="button"
        :aria-label="isPlaying ? t('lab.floating.pause') : t('lab.floating.play')"
        :title="isPlaying ? t('lab.floating.pause') : t('lab.floating.play')"
        @click.stop="togglePlay"
      >
        <Icon :name="isPlaying ? 'pause' : 'play'" :size="16" />
      </button>
      <button type="button" :aria-label="t('lab.floating.next')" :title="t('lab.floating.next')" @click.stop="next">
        <Icon name="next" :size="16" />
      </button>
      <button
        type="button"
        :aria-label="t('lab.floating.settings')"
        :title="t('lab.floating.settings')"
        @click.stop="showSettings = !showSettings"
      >
        <Icon name="settings" :size="16" />
      </button>
      <button type="button" :aria-label="t('lab.floating.hide')" :title="t('lab.floating.hide')" @click.stop="hide">
        <Icon name="x" :size="16" />
      </button>
    </div>

    <div v-if="!taskbarMode && showSettings && hovering" class="fl-win__settings" @pointerdown.stop @dblclick.stop>
      <div class="fl-grp">
        <div class="fl-grp__title">{{ t('lab.floating.size') }}</div>
        <label>
          {{ t('lab.floating.fontSize') }}
          <input type="range" min="12" max="48" step="1" v-model.number="fontSize" />
        </label>
      </div>
      <div class="fl-grp">
        <div class="fl-grp__title">{{ t('lab.floating.appearance') }}</div>
        <label>
          {{ t('lab.floating.color') }}
          <input type="color" v-model="color" />
        </label>
      </div>
    </div>
  </div>
</template>

<style scoped>
.fl-win {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 0;
  /* 纯文字：无背景、无描边、无模糊底板 */
  padding: 4px 8px;
  background: transparent;
  text-shadow: 0 1px 2px rgba(0, 0, 0, 0.65);
  user-select: none;
  cursor: grab;
  width: 100%;
  max-width: calc(100vw - 16px);
  box-sizing: border-box;
}
.fl-win:active {
  cursor: grabbing;
}
.fl-win--taskbar {
  padding: 2px 6px;
  cursor: default;
}
.fl-win--taskbar .fl-win__translation {
  margin-top: 0;
  font-size: 0.72em;
  line-height: 1.15;
}
.fl-win__line {
  font-weight: 600;
  line-height: 1.3;
  width: 100%;
  max-width: 100%;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  text-align: center;
}
.fl-win__translation {
  margin-top: 2px;
  font-size: 0.8em;
  font-weight: 400;
  line-height: 1.25;
  opacity: 0.85;
  width: 100%;
  max-width: 100%;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  text-align: center;
}
.fl-win__controls {
  display: flex;
  gap: 8px;
  justify-content: flex-end;
  /* 默认收起：不占布局，保证「仅显示歌词」的极简状态 */
  max-height: 0;
  margin-top: 0;
  opacity: 0;
  overflow: hidden;
  pointer-events: none;
  transition: opacity 0.15s ease;
}
/* 悬停时展开：高度即时变化（避免 CSS 高度过渡干扰窗口 fitWindow 测量），仅淡入按钮 */
.fl-win.is-hover .fl-win__controls {
  max-height: 32px;
  margin-top: 4px;
  opacity: 1;
  pointer-events: auto;
}
.fl-win__controls button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  padding: 0;
  color: inherit;
  background: rgba(255, 255, 255, 0.12);
  border: none;
  border-radius: 50%;
  cursor: pointer;
}
.fl-win__controls button:hover {
  background: rgba(255, 255, 255, 0.22);
}
.fl-win__settings {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin-top: 4px;
  padding-top: 4px;
  font-size: 12px;
}
.fl-grp {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.fl-grp__title {
  font-size: 11px;
  opacity: 0.7;
  letter-spacing: 0.04em;
}
.fl-grp label {
  display: flex;
  align-items: center;
  gap: 8px;
  justify-content: space-between;
}
.fl-grp input[type='range'] {
  flex: 1 1 auto;
  accent-color: #7a95ff;
}
</style>

<!-- 该窗口为独立文档，重置默认边距并透明化，避免主题样式在窗口边缘留白/底色 -->
<style>
html,
body,
#app {
  margin: 0 !important;
  padding: 0 !important;
  width: 100% !important;
  height: auto !important;
  background: transparent !important;
  overflow: hidden !important;
}
</style>
