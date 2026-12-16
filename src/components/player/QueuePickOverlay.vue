<script setup lang="ts">
/**
 * 播放队列快选浮层（驾驶模式共用件，2026-12-08 任务「驾驶模式看不到曲目列表」）。
 *
 * 全屏大行列表，点行即切歌并关闭浮层；TouchDrivingMode（触摸壳驾驶模式）
 * 与 CarShell（车机壳驾驶页）共用一份实现。
 *
 * 主题注入：组件默认读全局 `--color-*` 令牌；车机壳通过根元素内联
 * `--qp-bg/--qp-surface/--qp-text/--qp-accent` 覆写（CSS 自定义属性沿
 * DOM 继承，行样式自动换肤），无需感知宿主是谁。
 *
 * 返回键：宿主自行向 androidBack 注册更高优先级的关闭逻辑（本组件不碰
 * 全局单例，保持纯呈现）。
 */
import { t } from '../../i18n'
import { useLibraryStore } from '../../stores/library'
import Icon from '../common/Icon.vue'

defineProps<{
  open: boolean
  /** 播放队列曲目 id（按播放顺序） */
  trackIds: string[]
  /** 当前播放下标（高亮行） */
  currentIndex: number
}>()

const emit = defineEmits<{ close: []; select: [index: number] }>()

const libraryStore = useLibraryStore()

function titleOf(id: string): string {
  const item = libraryStore.getTrack(id)
  if (!item) return t('player.notPlaying')
  const artist = (item.artists ?? []).join(' / ')
  return artist ? `${item.title} — ${artist}` : item.title
}
</script>

<template>
  <Transition name="qp-fade">
    <div v-if="open" class="qp" role="dialog" aria-modal="true" :aria-label="t('player.queue')">
      <header class="qp__head">
        <h2 class="qp__title">{{ t('player.queue') }}</h2>
        <button
          type="button"
          class="qp__close"
          :aria-label="t('common.close')"
          :title="t('common.close')"
          @click="emit('close')"
        >
          <Icon name="close" :size="24" />
        </button>
      </header>
      <ul class="qp__list">
        <li v-for="(id, index) in trackIds" :key="`${id}-${index}`">
          <button
            type="button"
            class="qp__row"
            :class="{ 'qp__row--current': index === currentIndex }"
            :aria-current="index === currentIndex ? 'true' : undefined"
            @click="emit('select', index)"
          >
            <span class="qp__index" aria-hidden="true">{{ index + 1 }}</span>
            <span class="qp__name">{{ titleOf(id) }}</span>
          </button>
        </li>
        <li v-if="trackIds.length === 0" class="qp__empty">{{ t('player.queueEmpty') }}</li>
      </ul>
    </div>
  </Transition>
</template>

<style scoped>
/* --z-fullscreen-top（430）：盖住驾驶模式（420），低于全局浮层（≥500），
   返回键由宿主按 drivingQueue(95) → drivingOverlay(94) 顺序逐层消费。 */
.qp {
  position: fixed;
  inset: 0;
  z-index: var(--z-fullscreen-top, 430);
  display: flex;
  flex-direction: column;
  padding: calc(16px + var(--app-inset-top, 0px)) 16px calc(16px + var(--app-inset-bottom, 0px));
  box-sizing: border-box;
  color: var(--qp-text, var(--color-text-primary));
  background: var(--qp-bg, var(--color-bg-base));
}

.qp__head {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding-bottom: 12px;
}

.qp__title {
  margin: 0;
  font-size: clamp(20px, 4vw, 26px);
  font-weight: 700;
}

.qp__close {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  /* ≥48dp 触控热区（任务验收口径） */
  width: 48px;
  height: 48px;
  padding: 0;
  color: inherit;
  background: var(--qp-surface, var(--color-bg-elevated));
  border: 1px solid var(--color-border-subtle);
  border-radius: 50%;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.qp__list {
  flex: 1 1 auto;
  min-height: 0;
  margin: 0;
  padding: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  list-style: none;
}

.qp__row {
  display: flex;
  align-items: center;
  gap: 14px;
  width: 100%;
  /* 大行：驾驶中可盲操的触控高度 */
  min-height: 60px;
  padding: 8px 14px;
  box-sizing: border-box;
  color: inherit;
  text-align: left;
  background: var(--qp-surface, var(--color-bg-elevated));
  border: 1px solid transparent;
  border-radius: 12px;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.qp__row + .qp__row {
  margin-top: 8px;
}

.qp__row--current {
  border-color: var(--qp-accent, var(--color-brand));
  background: color-mix(
    in srgb,
    var(--qp-accent, var(--color-brand)) 16%,
    var(--qp-surface, var(--color-bg-elevated))
  );
}

.qp__index {
  flex: 0 0 auto;
  min-width: 2.5ch;
  font-size: 15px;
  font-variant-numeric: tabular-nums;
  color: var(--qp-accent, var(--color-brand));
  text-align: center;
}

.qp__name {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  font-size: clamp(16px, 3.6vw, 19px);
  font-weight: 600;
  line-height: 1.35;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.qp__empty {
  padding: 32px 8px;
  font-size: 16px;
  color: var(--color-text-tertiary);
  text-align: center;
}

.qp-fade-enter-active,
.qp-fade-leave-active {
  transition: opacity 0.18s ease;
}

.qp-fade-enter-from,
.qp-fade-leave-to {
  opacity: 0;
}
</style>
