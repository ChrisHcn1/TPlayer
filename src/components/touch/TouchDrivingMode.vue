<script setup lang="ts">
/**
 * 驾驶模式（Android / 车机）：CD 封面流 + 超大按钮 + 当前歌词。
 *
 * 封面区是「CD 盒 Cover Flow」（呈现与 3D 样式在 CdCoverFlow.vue，桌面封面播放页
 * 共用同一组件）：正在播放的一盒正对观众、光盘从右侧微微抽出；两侧盒子统一斜放、
 * 露出书脊（竖排曲名 + 艺术家）。切歌时整排横向平移 + 按距离缩放淡出，新中心盒淡入
 * 正脸，观感等同网站产品图 slide。进度条只读
 * （驾驶中不做精细拖动）；封面流滑动只平移浏览、不切歌，点击才确认切歌。
 * 由 TouchShell 页头驾驶按钮进入，
 * 返回键优先退出本层。仅在移动端（TouchShell 内）挂载。
 */
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLyricsStore } from '../../stores/lyrics'
import { t } from '../../i18n'
import { BACK_PRIORITY, registerBackHandler } from '../../services/androidBack'
import Icon from '../common/Icon.vue'
import CdCoverFlow from '../player/CdCoverFlow.vue'
import QueuePickOverlay from '../player/QueuePickOverlay.vue'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ close: []; home: [] }>()

const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const { snapshot, queueTrackIds, currentIndex, currentContext } = storeToRefs(playerStore)
const lyricsStore = useLyricsStore()
const { lyrics } = storeToRefs(lyricsStore)

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const isPlaying = computed(() => snapshot.value.status === 'playing')
const progress = computed(() => {
  const duration = snapshot.value.durationMs
  return duration > 0 ? Math.min(1, snapshot.value.positionMs / duration) : 0
})

const lyricLine = computed(() => {
  const data = lyrics.value
  if (!data?.lines?.length) return ''
  const index = lyricsStore.currentLineIndexAt(snapshot.value.positionMs, snapshot.value.durationMs)
  return index >= 0 ? (data.lines[index]?.text ?? '') : ''
})

/** 点击确认切歌：下标即队列位置（滑动只浏览不切歌；组件只呈现，不碰播放）。 */
function playIndex(index: number): void {
  const id = queueTrackIds.value[index]
  if (id) void playerStore.play(id, currentContext.value ?? undefined)
}

/** 队列快选浮层（任务「驾驶模式看不到曲目列表」）：点行切歌并收回浮层。 */
const queueOpen = ref(false)

function playFromQueue(index: number): void {
  playIndex(index)
  queueOpen.value = false
}

// 返回键先关队列（95）再关驾驶模式（94，由 TouchShell 注册），层级与 z 序一致。
const disposeQueueBackHandler = registerBackHandler(() => {
  if (!queueOpen.value) return false
  queueOpen.value = false
  return true
}, BACK_PRIORITY.drivingQueue)
onBeforeUnmount(disposeQueueBackHandler)

// 驾驶模式整体关闭时连带收起队列，避免下次进入残留半开状态。
watch(
  () => props.open,
  (open) => {
    if (!open) queueOpen.value = false
  },
)

// 组件常驻挂载：关闭时不请求歌词，避免后台产生无谓 IPC / 刷新。
watch(
  () => [props.open, snapshot.value.trackId] as const,
  ([open, id]) => {
    if (!open || !id) return
    void lyricsStore.load(id)
  },
  { immediate: true },
)

function formatTime(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return '0:00'
  const total = Math.floor(ms / 1000)
  const minutes = Math.floor(total / 60)
  const seconds = total % 60
  return `${minutes}:${String(seconds).padStart(2, '0')}`
}

/** 相对跳转：-30s / +30s，结果按总时长裁剪 */
function nudge(deltaMs: number): void {
  const duration = snapshot.value.durationMs
  const next = snapshot.value.positionMs + deltaMs
  const clamped = Math.max(0, duration > 0 ? Math.min(next, duration) : next)
  void playerStore.seek(clamped)
}
</script>

<template>
  <Transition name="drive-fade">
    <section
      v-if="open"
      class="drive"
      role="dialog"
      aria-modal="true"
      :aria-label="t('lab.touchUi.drivingMode')"
    >
      <header class="drive__head">
        <span class="drive__badge">{{ t('lab.touchUi.drivingMode') }}</span>
        <div class="drive__actions">
          <!-- 车机物理返回偶发被下层浮层吃掉时，仍有一条确定性路径回到首页 -->
          <button
            type="button"
            class="drive__action"
            :aria-label="t('lab.touchUi.navHome')"
            :title="t('lab.touchUi.navHome')"
            @click="emit('home')"
          >
            <Icon name="back" :size="24" />
          </button>
          <!-- 队列入口：驾驶中也能看/换曲目（任务 3） -->
          <button
            type="button"
            class="drive__action"
            :aria-label="t('player.queue')"
            :title="t('player.queue')"
            @click="queueOpen = true"
          >
            <Icon name="queue" :size="24" />
          </button>
          <button
            type="button"
            class="drive__action"
            :aria-label="t('lab.touchUi.drivingExit')"
            @click="emit('close')"
          >
            <Icon name="close" :size="24" />
          </button>
        </div>
      </header>

      <div class="drive__body">
        <!-- CD 封面流：中心盒正脸 + 抽出光盘，两侧斜放露书脊（曲名 / 艺术家） -->
        <CdCoverFlow
          class="drive__flow"
          :track-ids="queueTrackIds"
          :active-index="currentIndex"
          :fallback-track-id="snapshot.trackId"
          :aria-label="t('lab.touchUi.drivingMode')"
          @select="playIndex"
        />

        <div class="drive__meta">
          <h2 class="drive__title">{{ track?.title ?? t('player.idle') }}</h2>
          <p class="drive__artist">{{ (track?.artists ?? []).join(' / ') }}</p>
        </div>
        <p class="drive__lyric">{{ lyricLine || ' ' }}</p>
      </div>

      <div class="drive__progress">
        <span class="drive__time">{{ formatTime(snapshot.positionMs) }}</span>
        <span class="drive__bar" aria-hidden="true">
          <span class="drive__bar-fill" :style="{ width: `${progress * 100}%` }" />
        </span>
        <span class="drive__time">{{ formatTime(snapshot.durationMs) }}</span>
      </div>

      <div class="drive__controls">
        <button type="button" class="drive__nudge" :aria-label="t('lab.touchUi.drivingBack30')" @click="nudge(-30_000)">
          <span class="drive__nudge-text">-30</span>
        </button>
        <button type="button" class="drive__step" :aria-label="t('player.previous')" @click="playerStore.previous()">
          <Icon name="previous" :size="40" />
        </button>
        <button
          type="button"
          class="drive__play"
          :aria-label="isPlaying ? t('player.pause') : t('player.play')"
          @click="playerStore.toggle()"
        >
          <Icon :name="isPlaying ? 'pause' : 'play'" :size="52" />
        </button>
        <button type="button" class="drive__step" :aria-label="t('player.next')" @click="playerStore.next()">
          <Icon name="next" :size="40" />
        </button>
        <button type="button" class="drive__nudge" :aria-label="t('lab.touchUi.drivingForward30')" @click="nudge(30_000)">
          <span class="drive__nudge-text">+30</span>
        </button>
      </div>

      <!-- 队列快选：盖住驾驶模式（z 430），选中即切歌并自动收回 -->
      <QueuePickOverlay
        :open="queueOpen"
        :track-ids="queueTrackIds"
        :current-index="currentIndex"
        @close="queueOpen = false"
        @select="playFromQueue"
      />
    </section>
  </Transition>
</template>

<style scoped>
.drive {
  position: fixed;
  inset: 0;
  /* 全屏接管层：盖住壳内整屏层（播放页 / 抽屉），但必须低于全局浮层
     （--z-dropdown=500 起），否则驾驶模式里的菜单 / 对话框 / Toast 全被吞掉。 */
  z-index: var(--z-fullscreen, 420);
  display: flex;
  flex-direction: column;
  gap: clamp(10px, 2vh, 22px);
  /* 侧边距随视口收窄：窄屏给控制按钮让出横向空间，避免整排被裁 */
  padding: calc(14px + var(--app-inset-top, 0px)) clamp(12px, 3vw, 24px)
    calc(14px + var(--app-inset-bottom, 0px));
  color: var(--color-text-primary);
  background:
    radial-gradient(120% 80% at 50% -10%, color-mix(in srgb, var(--color-accent) 22%, transparent), transparent 60%),
    var(--color-bg-base);
  overflow: hidden;
}

.drive__head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.drive__badge {
  font-size: 14px;
  font-weight: 600;
  letter-spacing: 0.08em;
  color: var(--color-text-secondary);
}

.drive__actions {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  gap: 12px;
}

.drive__action {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: max(48px, min(14vw, 56px));
  height: max(48px, min(14vw, 56px));
  color: var(--color-text-secondary);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: 50%;
  touch-action: manipulation;
  -webkit-tap-highlight-color: transparent;
}

.drive__body {
  display: flex;
  flex: 1;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: clamp(10px, 2.2vh, 20px);
  min-height: 0;
  text-align: center;
}

/* ── CD 封面流（盒体样式见 CdCoverFlow.vue，这里只给布局与尺寸基准） ── */
.drive__flow {
  flex: 1 1 auto;
  width: 100%;
  min-height: 0;
}

.drive__meta {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.drive__title {
  margin: 0;
  font-size: clamp(22px, 3.4vh, 30px);
  font-weight: 700;
  line-height: 1.2;
}

.drive__artist {
  margin: 0;
  font-size: 16px;
  color: var(--color-text-secondary);
}

.drive__lyric {
  max-width: 90%;
  margin: 0;
  min-height: 1.4em;
  font-size: clamp(20px, 3vh, 26px);
  font-weight: 600;
  line-height: 1.4;
  color: var(--color-brand);
  text-align: center;
  text-wrap: balance;
}

.drive__progress {
  display: flex;
  align-items: center;
  gap: 12px;
}

.drive__time {
  min-width: 4ch;
  font-size: 14px;
  font-variant-numeric: tabular-nums;
  color: var(--color-text-tertiary);
}

.drive__bar {
  position: relative;
  flex: 1;
  height: 6px;
  overflow: hidden;
  background: var(--color-bg-elevated);
  border-radius: 999px;
}

.drive__bar-fill {
  display: block;
  height: 100%;
  background: var(--color-accent);
  border-radius: inherit;
  transition: width 0.3s linear;
}

.drive__controls {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: space-evenly;
  gap: clamp(4px, 1.6vw, 16px);
  padding-bottom: 4px;
}

.drive__step,
.drive__play,
.drive__nudge {
  display: inline-flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: center;
  color: var(--color-text-primary);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: 50%;
  touch-action: manipulation;
  -webkit-tap-highlight-color: transparent;
}

/* 每个按钮宽高取同一个 min() 表达式 → 恒为正方形（圆），且按视口较小边缩放，
   整排总宽（22+17*2+14*2 vw ≈ 84vw + 间距 + 侧边距）始终 < 100vw，不再被 overflow 裁成半圆。 */
.drive__step {
  width: min(17vw, 9vh, 84px);
  height: min(17vw, 9vh, 84px);
}

.drive__play {
  width: min(22vw, 13vh, 120px);
  height: min(22vw, 13vh, 120px);
  color: var(--color-on-brand, #fff);
  background: var(--color-brand-solid);
  border-color: transparent;
}

.drive__nudge {
  width: min(14vw, 7vh, 68px);
  height: min(14vw, 7vh, 68px);
  color: var(--color-text-secondary);
}

.drive__nudge-text {
  font-size: clamp(13px, 3.6vw, 16px);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.drive-fade-enter-active,
.drive-fade-leave-active {
  transition: opacity 0.2s ease;
}

.drive-fade-enter-from,
.drive-fade-leave-to {
  opacity: 0;
}

/* 极窄竖屏：书脊放不下艺术家第二行时隐藏，仅留曲名，保证可读且不溢出 */
@media (max-width: 380px) {
  .cd__spine-artist {
    display: none;
  }
}

/* 车机 / 横屏矮窗口（≤520px 高）：封面流与文字整体收紧，把纵向空间让给控制排，
   保证 -30/+30、上一曲、播放、下一曲 与顶部退出按钮全部完整可见、可点。 */
@media (max-height: 520px) {
  .drive {
    gap: clamp(6px, 1.6vh, 14px);
  }

  .drive__body {
    gap: 8px;
  }

  .drive__flow {
    --cd-flow-size: min(46vh, 280px);
  }

  .drive__title {
    font-size: clamp(18px, 3vh, 24px);
  }

  .drive__lyric {
    font-size: clamp(16px, 2.6vh, 20px);
  }
}
</style>
