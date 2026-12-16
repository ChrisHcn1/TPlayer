<script setup lang="ts">
/**
 * 高级音频设置（设置 → 高级功能 → 音频输出）
 *
 * 从普通「播放」设置页迁入的低频/专业项：输出设备、DSP/EQ、交叉淡化、
 * 音量归一化与信号链。普通模式只保留日常播放所需的高频操作。
 */
import { computed, onMounted, ref } from 'vue'

import { t } from '../../i18n'
import { callCommand, isTauriRuntime } from '../../services/ipc'
import { useLibraryStore } from '../../stores/library'
import { useSettingsStore } from '../../stores/settings'
import { useToastStore } from '../../stores/toast'
import { isAndroid } from '../../utils/platform'
import type { CrossfadeCurve } from '../../types'
import BaseButton from '../common/BaseButton.vue'
import EqPanel from '../player/EqPanel.vue'
import SignalChainPanel from '../player/SignalChainPanel.vue'

interface AudioDeviceOption {
  name: string
  isDefault: boolean
  isActive: boolean
}

/**
 * full：高级功能页，展示全部专业项；
 * basic：常规模式播放页，只保留日常高频项（输出设备 / 交叉淡化 / 音量归一化），
 *        不含 DSP 与信号链这类排障用面板。
 */
const props = withDefaults(defineProps<{ scope?: 'full' | 'basic' }>(), { scope: 'full' })

const settingsStore = useSettingsStore()
const toastStore = useToastStore()
const libraryStore = useLibraryStore()

const eqPanelOpen = ref(false)
const audioDevices = ref<AudioDeviceOption[]>([])
const audioDevicesLoading = ref(false)
const canSelectOutputDevice = !isAndroid() && isTauriRuntime()

const crossfadeCurveOptions: { value: CrossfadeCurve; labelKey: string }[] = [
  { value: 'equalPower', labelKey: 'settings.crossfadeCurveEqualPower' },
  { value: 'equalGain', labelKey: 'settings.crossfadeCurveEqualGain' },
  { value: 'fast', labelKey: 'settings.crossfadeCurveFast' },
]

async function loadAudioDevices(): Promise<void> {
  if (!canSelectOutputDevice) return
  audioDevicesLoading.value = true
  try {
    audioDevices.value = await callCommand<AudioDeviceOption[]>('audio_output_devices')
  } catch (cause) {
    console.error('[advanced-audio] 读取输出设备列表失败:', cause)
  } finally {
    audioDevicesLoading.value = false
  }
}

async function onOutputDeviceChange(event: Event): Promise<void> {
  const value = (event.target as HTMLSelectElement).value
  const device = value === '' ? null : value
  try {
    const effective = await settingsStore.setOutputDevice(device)
    if (device && effective !== device) {
      toastStore.warning(
        effective
          ? t('settings.outputDeviceFallback', { name: effective })
          : t('settings.outputDeviceChanged'),
      )
    } else {
      toastStore.success(t('settings.outputDeviceChanged'))
    }
  } catch (cause) {
    console.error('[advanced-audio] 切换输出设备失败:', cause)
    toastStore.error(t('settings.outputDeviceFailed'))
  }
  await loadAudioDevices()
}

function onCrossfadeCurveChange(event: Event): void {
  const value = (event.target as HTMLSelectElement).value as CrossfadeCurve
  void settingsStore.setCrossfadeCurve(value)
}

/** 覆盖率文案：曲库为空或尚未查询成功时不展示，避免出现「0/0」噪声 */
const loudnessCoverageText = computed(() => {
  const coverage = libraryStore.loudnessCoverage
  if (!coverage || coverage.total === 0) return ''
  return t('settings.loudnessCoverage', { analyzed: coverage.analyzed, total: coverage.total })
})

/** 曲库存在未分析曲目时才提示一键补分析 */
const loudnessMissing = computed(() => {
  const coverage = libraryStore.loudnessCoverage
  return coverage !== null && coverage.total > 0 && coverage.analyzed < coverage.total
})

/**
 * 常规模式只保留日常高频项；交叉淡化曲线、输出设备枚举、专辑级归一化这类
 * 「专业 / 排障」选项收进高级模式，避免常规页噪声过多。
 */
const isAdvancedMode = computed(() => settingsStore.settingsMode === 'advanced')

async function analyzeLoudness(): Promise<void> {
  try {
    const analyzed = await libraryStore.analyzeMissingLoudness()
    if (analyzed > 0) {
      toastStore.success(t('settings.loudnessAnalyzeDone', { count: analyzed }))
    } else {
      toastStore.info(t('settings.loudnessAnalyzeEmpty'))
    }
  } catch {
    toastStore.error(t('settings.loudnessAnalyzeFailed'))
  }
}

/**
 * 强制重分析：覆盖扫描时写入的内嵌 ReplayGain 标签值，让库内增益统一来自自算
 * EBU R128。标签值与自算值混源是车机音量忽大忽小的残留主因，因此单独给一个
 * 入口而不是混在「分析缺失」里，避免误触大范围重解码。
 */
async function reanalyzeLoudness(): Promise<void> {
  try {
    const analyzed = await libraryStore.reanalyzeAllLoudness()
    if (analyzed > 0) {
      toastStore.success(t('settings.loudnessReanalyzeDone', { count: analyzed }))
    } else {
      toastStore.info(t('settings.loudnessReanalyzeEmpty'))
    }
  } catch {
    toastStore.error(t('settings.loudnessAnalyzeFailed'))
  }
}

onMounted(() => {
  void loadAudioDevices()
  void libraryStore.refreshLoudnessCoverage()
})
</script>

<template>
  <div class="advanced-audio">
    <section v-if="props.scope === 'full'" class="adv-card">
      <h3 class="adv-card__title">{{ t('settings.dspTitle') }}</h3>
      <p class="adv-card__desc">{{ t('settings.dspDesc') }}</p>
      <div class="adv-row">
        <span>
          <span class="adv-row__label">{{ t('settings.dspOpenTitle') }}</span>
          <span class="adv-row__hint">{{ t('settings.dspOpenHint') }}</span>
        </span>
        <BaseButton size="sm" variant="subtle" @click="eqPanelOpen = true">
          {{ t('settings.dspOpenButton') }}
        </BaseButton>
      </div>
    </section>

    <section v-if="canSelectOutputDevice" class="adv-card">
      <h3 class="adv-card__title">{{ t('settings.outputDeviceTitle') }}</h3>
      <p class="adv-card__desc">{{ t('settings.outputDeviceDesc') }}</p>
      <label class="adv-row">
        <span>
          <span class="adv-row__label">{{ t('settings.outputDeviceLabel') }}</span>
          <span class="adv-row__hint">{{ t('settings.outputDeviceHint') }}</span>
        </span>
        <select
          class="adv-select"
          :value="settingsStore.outputDevice ?? ''"
          :disabled="audioDevicesLoading"
          @change="onOutputDeviceChange"
        >
          <option value="">{{ t('settings.outputDeviceDefault') }}</option>
          <option v-for="device in audioDevices" :key="device.name" :value="device.name">
            {{ device.name }}{{
              device.isDefault ? ` · ${t('settings.outputDeviceSystemDefault')}` : ''
            }}
          </option>
        </select>
      </label>
    </section>

    <section class="adv-card">
      <h3 class="adv-card__title">{{ t('settings.crossfadeTitle') }}</h3>
      <p class="adv-card__desc">{{ t('settings.crossfadeDesc') }}</p>
      <label class="adv-row">
        <span>
          <span class="adv-row__label">{{ t('settings.crossfadeEnable') }}</span>
          <span class="adv-row__hint">{{ t('settings.crossfadeEnableHint') }}</span>
        </span>
        <input
          type="checkbox"
          class="switch"
          :checked="settingsStore.crossfade.enabled"
          @change="
            settingsStore.setCrossfadeEnabled(($event.target as HTMLInputElement).checked)
          "
        />
      </label>
      <label class="adv-row">
        <span>
          <span class="adv-row__label">{{ t('settings.gaplessAuto') }}</span>
          <span class="adv-row__hint">{{ t('settings.gaplessAutoHint') }}</span>
        </span>
        <input
          type="checkbox"
          class="switch"
          :checked="settingsStore.gaplessAuto"
          @change="settingsStore.setGaplessAuto(($event.target as HTMLInputElement).checked)"
        />
      </label>
      <label v-if="isAndroid()" class="adv-row">
        <span>
          <span class="adv-row__label">{{ t('settings.keepScreenOn') }}</span>
          <span class="adv-row__hint">{{ t('settings.keepScreenOnHint') }}</span>
        </span>
        <input
          type="checkbox"
          class="switch"
          :checked="settingsStore.keepScreenOn"
          @change="settingsStore.setKeepScreenOn(($event.target as HTMLInputElement).checked)"
        />
      </label>
      <div
        class="adv-row adv-row--column"
        :class="{ 'adv-row--disabled': !settingsStore.crossfade.enabled }"
      >
        <span>
          <span class="adv-row__label">{{ t('settings.crossfadeDuration') }}</span>
          <span class="adv-row__hint">{{ t('settings.crossfadeDurationHint') }}</span>
        </span>
        <input
          type="range"
          class="adv-range"
          min="0"
          max="3000"
          step="100"
          :value="settingsStore.crossfade.duration_ms"
          :disabled="!settingsStore.crossfade.enabled"
          @input="
            settingsStore.setCrossfadeDuration(
              Number(($event.target as HTMLInputElement).value),
            )
          "
        />
        <span class="adv-value u-tabular">
          {{ (settingsStore.crossfade.duration_ms / 1000).toFixed(1) }}s
        </span>
      </div>
      <div
        v-if="isAdvancedMode"
        class="adv-row adv-row--column"
        :class="{ 'adv-row--disabled': !settingsStore.crossfade.enabled }"
      >
        <span>
          <span class="adv-row__label">{{ t('settings.crossfadeCurve') }}</span>
          <span class="adv-row__hint">{{ t('settings.crossfadeCurveHint') }}</span>
        </span>
        <select
          class="adv-select"
          :value="settingsStore.crossfade.curve"
          :disabled="!settingsStore.crossfade.enabled"
          @change="onCrossfadeCurveChange"
        >
          <option
            v-for="option in crossfadeCurveOptions"
            :key="option.value"
            :value="option.value"
          >
            {{ t(option.labelKey) }}
          </option>
        </select>
      </div>
    </section>

    <section class="adv-card">
      <h3 class="adv-card__title">{{ t('settings.normalizeTitle') }}</h3>
      <p class="adv-card__desc">{{ t('settings.normalizeDesc') }}</p>
      <label class="adv-row">
        <span>
          <span class="adv-row__label">{{ t('settings.normalizeEnable') }}</span>
          <span class="adv-row__hint">{{ t('settings.normalizeEnableHint') }}</span>
        </span>
        <input
          type="checkbox"
          class="switch"
          :checked="settingsStore.replaygain.enabled"
          @change="
            settingsStore.setReplaygainEnabled(($event.target as HTMLInputElement).checked)
          "
        />
      </label>
      <label class="adv-row">
        <span>
          <span class="adv-row__label">{{ t('settings.normalizeTarget') }}</span>
          <span class="adv-row__hint">
            {{ t('settings.normalizeTargetHint', { lufs: settingsStore.replaygain.targetLufs }) }}
          </span>
        </span>
        <input
          type="range"
          class="adv-range"
          min="-24"
          max="-8"
          step="1"
          :value="settingsStore.replaygain.targetLufs"
          @input="
            settingsStore.setReplaygainTarget(Number(($event.target as HTMLInputElement).value))
          "
        />
      </label>
      <label v-if="isAdvancedMode" class="adv-row">
        <span>
          <span class="adv-row__label">{{ t('settings.normalizeMode') }}</span>
          <span class="adv-row__hint">{{ t('settings.normalizeModeHint') }}</span>
        </span>
        <select
          class="adv-select"
          :value="settingsStore.replaygain.mode"
          @change="
            settingsStore.setReplaygainMode(
              ($event.target as HTMLSelectElement).value as 'track' | 'album',
            )
          "
        >
          <option value="track">{{ t('settings.normalizeModeTrack') }}</option>
          <option value="album">{{ t('settings.normalizeModeAlbum') }}</option>
        </select>
      </label>
      <!-- 覆盖率透明化：车机上音量失衡的主因是曲目没有响度数据（gain=1.0 直通）。
           这里把「已分析 / 总数」直接摆出来，常规模式只给「补分析缺失」；
           「重新分析全部（覆盖内嵌标签值）」属于大范围重解码，仅高级模式露出。 -->
      <div v-if="loudnessCoverageText" class="adv-row adv-row--column">
        <span>
          <span class="adv-row__label">{{ t('settings.loudnessCoverageLabel') }}</span>
          <span class="adv-row__hint">{{ loudnessCoverageText }}</span>
          <span v-if="isAdvancedMode" class="adv-row__hint">
            {{ t('settings.loudnessReanalyzeHint') }}
          </span>
        </span>
        <div v-if="loudnessMissing || isAdvancedMode" class="adv-row__actions">
          <BaseButton
            v-if="loudnessMissing"
            size="sm"
            variant="subtle"
            :disabled="libraryStore.loudnessAnalyzing"
            @click="analyzeLoudness"
          >
            {{
              libraryStore.loudnessAnalyzing
                ? t('settings.loudnessAnalyzeRunning')
                : t('settings.loudnessAnalyze')
            }}
          </BaseButton>
          <BaseButton
            v-if="isAdvancedMode"
            size="sm"
            variant="subtle"
            :disabled="libraryStore.loudnessAnalyzing"
            @click="reanalyzeLoudness"
          >
            {{
              libraryStore.loudnessAnalyzing
                ? t('settings.loudnessReanalyzeRunning')
                : t('settings.loudnessReanalyze')
            }}
          </BaseButton>
        </div>
      </div>
    </section>

    <section v-if="props.scope === 'full'" class="adv-card">
      <h3 class="adv-card__title">{{ t('chain.settingsTitle') }}</h3>
      <p class="adv-card__desc">{{ t('chain.settingsDesc') }}</p>
      <SignalChainPanel compact />
    </section>

    <EqPanel :open="eqPanelOpen" @close="eqPanelOpen = false" />
  </div>
</template>

<style scoped>
.advanced-audio {
  display: grid;
  gap: 10px;
}
.adv-card {
  padding: 12px;
  border: 1px solid var(--color-border-subtle);
  border-radius: 12px;
  background: var(--color-bg-elevated);
}
.adv-card__title {
  margin: 0 0 4px;
  font-size: 15px;
}
.adv-card__desc {
  margin: 0 0 8px;
  color: var(--color-text-secondary);
  font-size: 12px;
  line-height: 1.5;
}
.adv-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  min-height: 44px;
}
.adv-row--column {
  flex-wrap: wrap;
}
.adv-row--disabled {
  opacity: 0.5;
}
.adv-row__label,
.adv-row__hint {
  display: block;
}
.adv-row__label {
  font-size: 13px;
}
.adv-row__hint {
  color: var(--color-text-secondary);
  font-size: 11px;
}
/* 归一化卡片的两组操作按钮（补分析缺失 / 重新分析全部）并排，窄屏自动换行 */
.adv-row__actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.adv-select {
  max-width: 60%;
  padding: 6px 8px;
  color: var(--color-text-primary);
  background: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: 8px;
}
.adv-range {
  flex: 1 1 160px;
}
.adv-value {
  min-width: 40px;
  text-align: right;
  font-size: 12px;
}
</style>
