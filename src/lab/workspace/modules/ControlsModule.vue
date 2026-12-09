<script setup lang="ts">
/** 播放控制卡片：上一曲 / 播放暂停 / 下一曲 + 进度条 + 音量（复用 ProgressBar / VolumeControl） */
import { computed } from 'vue'
import { storeToRefs } from 'pinia'
import { usePlayerStore } from '../../../stores/player'
import { usePlayer } from '../../../composables/usePlayer'
import { t } from '../../../i18n'
import Icon from '../../../components/common/Icon.vue'
import ProgressBar from '../../../components/player/ProgressBar.vue'
import VolumeControl from '../../../components/player/VolumeControl.vue'

const playerStore = usePlayerStore()
const { snapshot, inflightTransport } = storeToRefs(playerStore)
const { isPlaying, isLoading, toggle, next, previous, seek } = usePlayer()

const disabled = computed(() => !!inflightTransport.value)
</script>

<template>
  <div class="ctl">
    <div class="ctl__transport">
      <button
        class="ctl__btn"
        :aria-label="t('lab.workspace.previous')"
        :disabled="disabled"
        @click="previous()"
      >
        <Icon name="previous" :size="20" />
      </button>
      <button
        class="ctl__btn ctl__btn--play"
        :aria-label="isPlaying ? t('lab.workspace.pause') : t('lab.workspace.play')"
        :disabled="disabled"
        @click="toggle()"
      >
        <Icon v-if="isLoading" name="loader" :size="22" spin />
        <Icon v-else :name="isPlaying ? 'pause' : 'play'" :size="22" />
      </button>
      <button
        class="ctl__btn"
        :aria-label="t('lab.workspace.next')"
        :disabled="disabled"
        @click="next()"
      >
        <Icon name="next" :size="20" />
      </button>
    </div>

    <div class="ctl__seek">
      <ProgressBar
        :position-ms="snapshot.positionMs"
        :duration-ms="snapshot.durationMs"
        :disabled="disabled"
        @seek="seek"
      />
      <VolumeControl variant="inline" />
    </div>
  </div>
</template>

<style scoped>
.ctl {
  display: flex;
  flex-direction: column;
  gap: 8px;
  height: 100%;
  min-height: 0;
  justify-content: flex-start;
  container-type: size;
}
.ctl__transport {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 16px;
  flex: 0 0 auto;
}
.ctl__btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 38px;
  height: 38px;
  padding: 0;
  border: none;
  border-radius: 50%;
  background: transparent;
  color: var(--color-text-primary, #fff);
  cursor: pointer;
  transition: background 0.12s;
}
.ctl__btn:hover:not(:disabled) {
  background: var(--color-bg-hover, rgba(255, 255, 255, 0.08));
}
.ctl__btn:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}
.ctl__btn--play {
  width: 46px;
  height: 46px;
  background: var(--color-brand-solid, #7a95ff);
  color: #fff;
}
.ctl__btn--play:hover:not(:disabled) {
  background: var(--color-brand, #6a85ef);
}
/* 进度与音量同一行：ProgressBar 自带左右时间，不再额外渲染时间，音量也不另起一行 */
.ctl__seek {
  display: flex;
  align-items: center;
  gap: 8px;
  flex: 0 0 auto;
  min-width: 0;
}
.ctl__seek :deep(.progress) {
  flex: 1 1 auto;
  min-width: 0;
}

/* 高度被压缩时先缩小按钮；进度与音量始终保留，超出部分由 panel__body 滚动承载 */
@container (max-height: 160px) {
  .ctl__btn { width: 34px; height: 34px; }
}
</style>