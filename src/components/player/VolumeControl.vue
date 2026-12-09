<script setup lang="ts">
/**
 * 音量控制（DESIGN §4.9 Volume）：
 * 点击图标静音/恢复（记住静音前音量）；悬停/聚焦向上弹出竖向滑杆。
 *
 * 竖向实现：原生 range 用 rotate(-90deg)（Chromium / WebView2 / Android WebView
 * 均稳定），外层固定尺寸包裹避免旋转元素撑开布局；渐变填充在旋转后自下而上。
 */
import { computed, ref } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useVolumeSlider } from '../../composables/useVolumeSlider'
import Icon from '../common/Icon.vue'
import { t } from '../../i18n'

interface Props {
  /**
   * popup：图标点击静音，悬停向上弹出竖向滑杆（主界面用）；
   * inline：图标 + 横向滑杆常驻一行（桌面小组件等紧凑场景用，不占额外一行）。
   */
  variant?: 'popup' | 'inline'
}

const props = withDefaults(defineProps<Props>(), {
  variant: 'popup',
})

const playerStore = usePlayerStore()
const { snapshot } = storeToRefs(playerStore)

const volume = computed(() => snapshot.value.volume)
const muted = computed(() => snapshot.value.muted)
const { preview, onInput: onVolumeInput, onChange } = useVolumeSlider({
  volume,
  commit: (value) => playerStore.setVolume(value),
  onUnmute: () => {
    if (muted.value) void playerStore.setMuted(false)
  },
})
const effectiveVolume = computed(() => (muted.value ? 0 : preview.value))
const percent = computed(() => Math.round(effectiveVolume.value * 100))

/** 静音前的音量，用于恢复 */
const previousVolume = ref(0.7)

const iconName = computed(() => {
  if (muted.value || effectiveVolume.value === 0) return 'volume-mute'
  if (effectiveVolume.value < 0.5) return 'volume-low'
  return 'volume-high'
})

function toggleMute(): void {
  if (muted.value) {
    const restore = previousVolume.value > 0 ? previousVolume.value : 0.7
    void playerStore.setVolume(restore)
    void playerStore.setMuted(false)
    return
  }
  previousVolume.value = volume.value
  void playerStore.setMuted(true)
}

</script>

<template>
  <div v-if="props.variant === 'inline'" class="volume volume--inline">
    <button
      type="button"
      class="volume__btn volume__btn--inline"
      :aria-label="muted ? t('player.unmute') : t('player.mute')"
      :title="muted ? t('player.unmuteHint') : t('player.muteHint')"
      @click="toggleMute"
    >
      <Icon :name="iconName" :size="16" />
    </button>
    <input
      class="volume__range"
      type="range"
      min="0"
      max="100"
      step="1"
      :value="percent"
      :style="{ '--value': `${percent}%` }"
      :aria-label="t('player.volume')"
      :title="`${percent}%`"
      @input="onVolumeInput"
      @change="onChange"
    />
  </div>
  <div v-else class="volume">
    <button
      type="button"
      class="volume__btn"
      :aria-label="muted ? t('player.unmute') : t('player.mute')"
      :title="muted ? t('player.unmuteHint') : t('player.muteHint')"
      @click="toggleMute"
    >
      <Icon :name="iconName" :size="18" />
    </button>
    <div class="volume__popup">
      <div class="volume__track-wrap">
        <input
          class="volume__slider"
          type="range"
          min="0"
          max="100"
          step="1"
          :value="percent"
          :style="{ '--value': `${percent}%` }"
          :aria-label="t('player.volume')"
          @input="onVolumeInput"
          @change="onChange"
        />
      </div>
      <span class="volume__value u-tabular">{{ percent }}</span>
    </div>
  </div>
</template>

<style scoped>
.volume {
  position: relative;
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  flex: 0 0 auto;
}

.volume__btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  flex: 0 0 auto;
  color: var(--color-text-secondary);
  border-radius: var(--radius-sm);
}

.volume__btn:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

/* 向上弹出的竖向音量面板：不占播放条布局宽度，hover / 键盘聚焦时显示 */
.volume__popup {
  position: absolute;
  bottom: calc(100% + var(--space-2));
  left: 50%;
  transform: translateX(-50%) translateY(6px);
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-1);
  padding: var(--space-2) var(--space-1);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md);
  background-color: var(--color-bg-elevated, var(--color-bg-hover));
  box-shadow: var(--shadow-elevation-2);
  opacity: 0;
  visibility: hidden;
  pointer-events: none;
  transition:
    opacity var(--transition-colors),
    transform var(--transition-colors),
    visibility var(--transition-colors);
  z-index: var(--z-dropdown, 30);
}

.volume:hover .volume__popup,
.volume:focus-within .volume__popup {
  opacity: 1;
  visibility: visible;
  pointer-events: auto;
  transform: translateX(-50%) translateY(0);
}

.volume__track-wrap {
  position: relative;
  width: 24px;
  height: 120px;
}

/* 原生 range 旋转 -90°：左端(min)在下、右端(max)在上，自下而上填充 */
.volume__slider {
  position: absolute;
  top: 50%;
  left: 50%;
  width: 120px;
  height: 24px;
  margin: 0;
  transform: translate(-50%, -50%) rotate(-90deg);
  appearance: none;
  -webkit-appearance: none;
  background: transparent;
  cursor: pointer;
}

.volume__slider::-webkit-slider-runnable-track {
  height: 4px;
  border-radius: var(--radius-full);
  background: linear-gradient(
    to right,
    var(--color-brand) 0%,
    var(--color-brand) var(--value, 50%),
    var(--color-bg-hover) var(--value, 50%),
    var(--color-bg-hover) 100%
  );
}

.volume__slider::-webkit-slider-thumb {
  width: 12px;
  height: 12px;
  margin-top: -4px;
  appearance: none;
  -webkit-appearance: none;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}

.volume__slider::-moz-range-track {
  height: 4px;
  border-radius: var(--radius-full);
  background-color: var(--color-bg-hover);
}

.volume__slider::-moz-range-progress {
  height: 4px;
  border-radius: var(--radius-full);
  background-color: var(--color-brand);
}

.volume__slider::-moz-range-thumb {
  width: 12px;
  height: 12px;
  border: none;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}

.volume__value {
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-secondary);
}

/* 紧凑内联形态：图标 + 横向滑杆在同一行，不弹层、不额外占行 */
.volume--inline {
  width: auto;
  height: auto;
  flex: 0 1 auto;
  justify-content: flex-start;
  gap: 6px;
  min-width: 0;
}

.volume__btn--inline {
  width: 24px;
  height: 24px;
  flex: 0 0 auto;
}

.volume__range {
  width: 84px;
  min-width: 48px;
  max-width: 110px;
  height: 20px;
  margin: 0;
  flex: 0 1 auto;
  appearance: none;
  -webkit-appearance: none;
  background: transparent;
  cursor: pointer;
}

.volume__range::-webkit-slider-runnable-track {
  height: 4px;
  border-radius: var(--radius-full);
  background: linear-gradient(
    to right,
    var(--color-brand) 0%,
    var(--color-brand) var(--value, 50%),
    var(--color-bg-hover) var(--value, 50%),
    var(--color-bg-hover) 100%
  );
}

.volume__range::-webkit-slider-thumb {
  width: 12px;
  height: 12px;
  margin-top: -4px;
  appearance: none;
  -webkit-appearance: none;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}

.volume__range::-moz-range-track {
  height: 4px;
  border-radius: var(--radius-full);
  background-color: var(--color-bg-hover);
}

.volume__range::-moz-range-progress {
  height: 4px;
  border-radius: var(--radius-full);
  background-color: var(--color-brand);
}

.volume__range::-moz-range-thumb {
  width: 12px;
  height: 12px;
  border: none;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}
</style>
