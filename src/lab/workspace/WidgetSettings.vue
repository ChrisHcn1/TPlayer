<script setup lang="ts">
/**
 * 桌面小组件·组件内设置页
 *
 * 目标：组件是独立的完整播放组件，能在自己的窗口里完成高频设置，
 * 而不是所有操作都退回主界面。这里只放常用项：
 *  外观（深浅主题 + 强调色）、播放（输出模式 / 播放模式 / 音量）、
 *  音效（均衡器 / 限制器）、歌词（字号 / 对齐 / 翻译）。
 * 需要完整设置时再通过底部入口唤起主窗口。
 */
import { computed, onMounted, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'

import { useTheme } from '../../composables/useTheme'
import { usePlayerStore } from '../../stores/player'
import { useEqualizerState, useEqualizer, setEqEnabled } from '../../features/equalizer'
import { useLimiterState, useLimiter, setLimiter } from '../../features/limiter'
import { ACCENT_PRESETS, applyAccent } from '../../skins/visuals'
import {
  getOutputMode,
  getOutputStatus,
  setOutputMode,
  type OutputMode,
} from '../../services/player'
import { callCommand } from '../../services/ipc'
import { t } from '../../i18n'
import Icon from '../../components/common/Icon.vue'
import { useWidgetLyricsPrefs } from './useWidgetLyricsPrefs'

const { theme, applyTheme } = useTheme()
const playerStore = usePlayerStore()
const { snapshot } = storeToRefs(playerStore)

const { config: eqConfig } = useEqualizerState()
const { config: limiterConfig } = useLimiterState()
useEqualizer()
useLimiter()

const { prefs: lyricPrefs, setWidgetLyricsPrefs } = useWidgetLyricsPrefs()

/* ---------------- 外观：强调色 ---------------- */

const ACCENT_KEY = 'tplayer.skins.accent'

function readAccent(): string | null {
  try {
    return localStorage.getItem(ACCENT_KEY)
  } catch {
    return null
  }
}

const accent = ref<string | null>(readAccent())

function setAccent(value: string | null): void {
  accent.value = value
  applyAccent(value)
  try {
    if (value) localStorage.setItem(ACCENT_KEY, value)
    else localStorage.removeItem(ACCENT_KEY)
  } catch {
    /* 持久化失败不影响本次生效 */
  }
}

/* ---------------- 播放 ---------------- */

const outputMode = ref<OutputMode>('shared')
const outputBusy = ref(false)
const outputNote = ref('')

async function refreshOutputMode(): Promise<void> {
  try {
    outputMode.value = await getOutputMode()
  } catch {
    outputMode.value = 'shared'
  }
}

async function toggleOutput(): Promise<void> {
  if (outputBusy.value) return
  outputBusy.value = true
  outputNote.value = ''
  // ASIO / WASAPI 独占都算「设备独占」，再次点击回到共享。
  const next: OutputMode = outputMode.value === 'shared' ? 'exclusive' : 'shared'
  try {
    const applied = await setOutputMode(next)
    outputMode.value = applied
    if (next === 'exclusive' && applied !== 'exclusive') {
      const status = await getOutputStatus().catch(() => null)
      outputNote.value = t('settings.outputModeFallback', {
        reason: status?.reason || '',
      })
    }
  } catch {
    outputNote.value = t('settings.outputModeFailed')
  } finally {
    outputBusy.value = false
  }
}

const MODE_KEYS: Record<string, string> = {
  order: 'player.modeOrder',
  'repeat-all': 'player.modeRepeatAll',
  'repeat-one': 'player.modeRepeatOne',
  shuffle: 'player.modeShuffle',
}

const modeLabel = computed(() => t(MODE_KEYS[snapshot.value.mode] || 'player.modeOrder'))

const volume = ref(Math.round(snapshot.value.volume * 100))
let volumeDragging = false
watch(
  () => snapshot.value.volume,
  (value) => {
    if (!volumeDragging) volume.value = Math.round(value * 100)
  },
)
function onVolumeInput(event: Event): void {
  volume.value = Number((event.target as HTMLInputElement).value)
}
function commitVolume(): void {
  volumeDragging = false
  void playerStore.setVolume(volume.value / 100)
}

/* ---------------- 音效 ---------------- */

function toggleEq(): void {
  void setEqEnabled(!eqConfig.value.enabled)
}

function toggleLimiter(): void {
  void setLimiter({ enabled: !limiterConfig.value.enabled })
}

/* ---------------- 完整设置 ---------------- */

const PENDING_ROUTE_KEY = 'tplayer.widget.pendingRoute'

async function openFullSettings(): Promise<void> {
  try {
    localStorage.setItem(PENDING_ROUTE_KEY, '/settings/appearance')
  } catch {
    /* 主窗口已打开时由 storage 事件导航；失败则至少打开主窗口 */
  }
  try {
    await callCommand('workspace_main_window_show')
  } catch {
    /* 非桌面环境忽略 */
  }
}

onMounted(() => {
  void refreshOutputMode()
})
</script>

<template>
  <div class="ws">
    <section class="ws__group">
      <div class="ws__title">{{ t('lab.workspace.widgetSettings.appearance') }}</div>
      <div class="ws__row">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.theme') }}</span>
        <div class="ws__seg">
          <button
            type="button"
            :class="{ 'ws__seg--on': theme === 'light' }"
            @click="applyTheme('light')"
          >
            {{ t('lab.workspace.widgetSettings.light') }}
          </button>
          <button
            type="button"
            :class="{ 'ws__seg--on': theme === 'dark' }"
            @click="applyTheme('dark')"
          >
            {{ t('lab.workspace.widgetSettings.dark') }}
          </button>
        </div>
      </div>
      <div class="ws__row">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.accent') }}</span>
        <div class="ws__swatches">
          <button
            type="button"
            class="ws__swatch ws__swatch--default"
            :class="{ 'ws__swatch--on': accent === null }"
            :title="t('lab.workspace.widgetSettings.default')"
            @click="setAccent(null)"
          >
            <Icon name="x" :size="10" />
          </button>
          <button
            v-for="preset in ACCENT_PRESETS"
            :key="preset.value"
            type="button"
            class="ws__swatch"
            :class="{ 'ws__swatch--on': accent === preset.value }"
            :style="{ background: preset.value }"
            :title="t(preset.nameKey)"
            @click="setAccent(preset.value)"
          />
        </div>
      </div>
    </section>

    <section class="ws__group">
      <div class="ws__title">{{ t('lab.workspace.widgetSettings.playback') }}</div>
      <div class="ws__row">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.outputMode') }}</span>
        <button
          type="button"
          class="ws__pill"
          :class="{ 'ws__pill--on': outputMode === 'exclusive' }"
          :disabled="outputBusy"
          @click="toggleOutput"
        >
          {{
            outputMode === 'exclusive'
              ? t('lab.workspace.widgetSettings.exclusive')
              : t('lab.workspace.widgetSettings.shared')
          }}
        </button>
      </div>
      <div v-if="outputNote" class="ws__note">{{ outputNote }}</div>
      <div class="ws__row">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.playMode') }}</span>
        <button type="button" class="ws__pill" @click="playerStore.cycleMode()">
          {{ modeLabel }}
        </button>
      </div>
      <div class="ws__row">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.volume') }}</span>
        <input
          class="ws__range"
          type="range"
          min="0"
          max="100"
          step="1"
          :value="volume"
          :style="{ '--value': `${volume}%` }"
          :aria-label="t('lab.workspace.widgetSettings.volume')"
          @input="onVolumeInput"
          @change="commitVolume"
        />
        <span class="ws__value">{{ volume }}%</span>
      </div>
    </section>

    <section class="ws__group">
      <div class="ws__title">{{ t('lab.workspace.widgetSettings.audioFx') }}</div>
      <label class="ws__row ws__row--check">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.eq') }}</span>
        <input type="checkbox" :checked="eqConfig.enabled" @change="toggleEq" />
      </label>
      <label class="ws__row ws__row--check">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.limiter') }}</span>
        <input type="checkbox" :checked="limiterConfig.enabled" @change="toggleLimiter" />
      </label>
    </section>

    <section class="ws__group">
      <div class="ws__title">{{ t('lab.workspace.widgetSettings.lyrics') }}</div>
      <div class="ws__row">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.fontSize') }}</span>
        <div class="ws__seg">
          <button
            type="button"
            :class="{ 'ws__seg--on': lyricPrefs.fontSize === 'sm' }"
            @click="setWidgetLyricsPrefs({ fontSize: 'sm' })"
          >
            {{ t('lab.workspace.widgetSettings.small') }}
          </button>
          <button
            type="button"
            :class="{ 'ws__seg--on': lyricPrefs.fontSize === 'md' }"
            @click="setWidgetLyricsPrefs({ fontSize: 'md' })"
          >
            {{ t('lab.workspace.widgetSettings.medium') }}
          </button>
          <button
            type="button"
            :class="{ 'ws__seg--on': lyricPrefs.fontSize === 'lg' }"
            @click="setWidgetLyricsPrefs({ fontSize: 'lg' })"
          >
            {{ t('lab.workspace.widgetSettings.large') }}
          </button>
        </div>
      </div>
      <div class="ws__row">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.align') }}</span>
        <div class="ws__seg">
          <button
            type="button"
            :class="{ 'ws__seg--on': lyricPrefs.align === 'left' }"
            @click="setWidgetLyricsPrefs({ align: 'left' })"
          >
            {{ t('lab.workspace.widgetSettings.left') }}
          </button>
          <button
            type="button"
            :class="{ 'ws__seg--on': lyricPrefs.align === 'center' }"
            @click="setWidgetLyricsPrefs({ align: 'center' })"
          >
            {{ t('lab.workspace.widgetSettings.center') }}
          </button>
        </div>
      </div>
      <label class="ws__row ws__row--check">
        <span class="ws__name">{{ t('lab.workspace.widgetSettings.showTranslation') }}</span>
        <input
          type="checkbox"
          :checked="lyricPrefs.showTranslation"
          @change="setWidgetLyricsPrefs({ showTranslation: !lyricPrefs.showTranslation })"
        />
      </label>
    </section>

    <button type="button" class="ws__full" @click="openFullSettings">
      {{ t('lab.workspace.widgetSettings.openFullSettings') }}
      <Icon name="external-link" :size="12" />
    </button>
  </div>
</template>

<style scoped>
.ws {
  display: flex;
  flex-direction: column;
  gap: 10px;
  height: 100%;
  min-height: 0;
  overflow: auto;
  padding: 2px 2px 6px;
  font-size: 11px;
  color: var(--color-text-primary);
}
.ws__group {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding-bottom: 8px;
  border-bottom: 1px solid var(--color-border-subtle);
}
.ws__group:last-of-type {
  border-bottom: none;
}
.ws__title {
  font-size: 11px;
  font-weight: 600;
  color: var(--color-text-secondary);
  letter-spacing: 0.02em;
}
.ws__row {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}
.ws__row--check {
  justify-content: space-between;
  cursor: pointer;
}
.ws__name {
  flex: 1 1 auto;
  min-width: 0;
  color: var(--color-text-secondary);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.ws__seg {
  display: inline-flex;
  flex: 0 0 auto;
  border: 1px solid var(--color-border-subtle);
  border-radius: 6px;
  overflow: hidden;
}
.ws__seg button {
  padding: 3px 8px;
  font-size: 11px;
  color: var(--color-text-secondary);
  background: transparent;
  border: none;
  cursor: pointer;
}
.ws__seg button + button {
  border-left: 1px solid var(--color-border-subtle);
}
.ws__seg button.ws__seg--on {
  color: #fff;
  background: var(--color-brand-solid, #7a95ff);
}
.ws__swatches {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
  justify-content: flex-end;
}
.ws__swatch {
  width: 16px;
  height: 16px;
  padding: 0;
  border: 1px solid var(--color-border-subtle);
  border-radius: 50%;
  cursor: pointer;
}
.ws__swatch--default {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  background: var(--color-bg-hover);
  color: var(--color-text-secondary);
}
.ws__swatch--on {
  outline: 2px solid var(--color-brand);
  outline-offset: 1px;
}
.ws__pill {
  flex: 0 0 auto;
  max-width: 60%;
  padding: 3px 8px;
  font-size: 11px;
  color: var(--color-text-primary);
  background: var(--color-bg-hover);
  border: 1px solid var(--color-border-subtle);
  border-radius: 999px;
  cursor: pointer;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.ws__pill--on {
  color: #fff;
  background: var(--color-brand-solid, #7a95ff);
  border-color: transparent;
}
.ws__note {
  font-size: 10px;
  line-height: 1.35;
  color: var(--color-danger, #f87171);
}
.ws__range {
  flex: 1 1 auto;
  min-width: 40px;
  height: 18px;
  margin: 0;
  appearance: none;
  -webkit-appearance: none;
  background: transparent;
  cursor: pointer;
}
.ws__range::-webkit-slider-runnable-track {
  height: 4px;
  border-radius: 999px;
  background: linear-gradient(
    to right,
    var(--color-brand) 0%,
    var(--color-brand) var(--value, 50%),
    var(--color-bg-hover) var(--value, 50%),
    var(--color-bg-hover) 100%
  );
}
.ws__range::-webkit-slider-thumb {
  width: 12px;
  height: 12px;
  margin-top: -4px;
  appearance: none;
  -webkit-appearance: none;
  background: var(--color-brand);
  border-radius: 50%;
}
.ws__value {
  flex: 0 0 auto;
  font-size: 10px;
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
}
.ws__full {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 4px;
  margin-top: 2px;
  padding: 6px 8px;
  font-size: 11px;
  color: var(--color-brand);
  background: transparent;
  border: 1px solid var(--color-border-subtle);
  border-radius: 6px;
  cursor: pointer;
}
.ws__full:hover {
  background: var(--color-bg-hover);
}
</style>
