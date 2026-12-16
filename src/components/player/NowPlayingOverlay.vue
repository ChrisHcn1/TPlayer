<script setup lang="ts">
/**
 * 封面放大层（Now Playing）—— 沉浸式"正在播放"
 *
 * 封面铺满整个窗口（object-fit: cover + 暗角渐变保证文字可读）；
 * 底部区域展示 上一句 / 当前句（高亮大字）/ 下一句，随播放进度实时切换；
 * 强调色（主播放按钮、当前句辉光）取自当前封面主色（--color-cover-accent，
 * 未开启取色或无封面时回落品牌色）。
 *
 * Esc、关闭按钮退出；不持久化、不影响右侧歌词面板。
 */
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { storeToRefs } from 'pinia'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLyricsStore } from '../../stores/lyrics'
import { useLayout } from '../../composables/useLayout'
import { loadFullCover, useTrackCover } from '../../composables/useTrackCover'
import { isFeatureEnabled } from '../../lab/mount'
import Icon from '../common/Icon.vue'
import CdCoverFlow from './CdCoverFlow.vue'
import { t } from '../../i18n'
import defaultCover from '../../assets/default-cover.svg'

const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const lyricsStore = useLyricsStore()
const { closeNowPlaying } = useLayout()
const { snapshot, queueTrackIds, currentIndex, currentContext } = storeToRefs(playerStore)

const { coverUrl } = useTrackCover(() => snapshot.value.trackId)
// 放大层用全尺寸原图：先显示缩略图保证即时可见，原图异步就绪后替换。
const fullCover = shallowRef<string | null>(null)
/** 背景图（封面链未命中时使用内置默认封面）；作为 :key 触发切歌淡入 */
const bgSrc = computed(() => fullCover.value ?? coverUrl.value ?? defaultCover)

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const isPlaying = computed(() => snapshot.value.status === 'playing')

/** 实验室主题「CD 封面流」：开启后封面页中部多一条可点的 Cover Flow（关闭零影响） */
const cdFlowOn = computed(() => isFeatureEnabled('cd-coverflow'))

function playIndex(index: number): void {
  const id = queueTrackIds.value[index]
  if (id) void playerStore.play(id, currentContext.value ?? undefined)
}

// 歌词加载与播放条歌词条共用同一 store（store 内对同曲目去重），此处兜底触发
let fullCoverSeq = 0
watch(
  () => snapshot.value.trackId,
  (trackId) => {
    fullCover.value = null
    if (!trackId) return
    void lyricsStore.load(trackId)
    // 放大层用原图：异步加载，切歌时丢弃过期响应。
    const seq = ++fullCoverSeq
    void loadFullCover(trackId, coverUrl.value).then((url) => {
      if (seq === fullCoverSeq) fullCover.value = url
    })
  },
  { immediate: true },
)

/** 活动行下标：只在跨越行边界时变化，避免每次进度事件都重算三句文本 */
const activeLyricIndex = computed(() => {
  const lines = lyricsStore.lyrics?.lines ?? []
  if (lines.length === 0) return -1
  return lyricsStore.currentLineIndexAt(snapshot.value.positionMs, snapshot.value.durationMs)
})

type LyricTrio = { prev: string | null; current: string | null; next: string | null }
let cachedTrioKey = ''
let cachedTrio: LyricTrio = { prev: null, current: null, next: null }

/** 当前/上/下三句：按「行下标 + 行数」缓存，行内进度变化直接复用同一对象 */
const lyricTrio = computed<LyricTrio>(() => {
  if (!lyricsStore.lyrics?.synced) return { prev: null, current: null, next: null }
  const lines = lyricsStore.lyrics.lines
  const active = activeLyricIndex.value
  const key = `${active}:${lines.length}`
  if (key === cachedTrioKey) return cachedTrio
  cachedTrioKey = key
  cachedTrio =
    active < 0
      ? { prev: null, current: null, next: lines[0]?.text ?? null }
      : {
          prev: active > 0 ? lines[active - 1].text : null,
          current: lines[active]?.text ?? null,
          next: active + 1 < lines.length ? lines[active + 1].text : null,
        }
  return cachedTrio
})

const hasLyrics = computed(() => lyricTrio.value.current !== null || lyricTrio.value.next !== null)

const overlayRef = ref<HTMLElement | null>(null)
const closeButtonRef = ref<HTMLButtonElement | null>(null)
let previousFocus: HTMLElement | null = null

/** 简易 focus trap：Tab 在封面层内循环，避免焦点跑到被遮挡的背景控件 */
function trapFocus(event: KeyboardEvent): void {
  const root = overlayRef.value
  if (!root || event.key !== 'Tab') return
  const focusable = Array.from(
    root.querySelectorAll<HTMLElement>('button:not([disabled]), [href], input, select, textarea'),
  ).filter((el) => el.offsetParent !== null)
  if (focusable.length === 0) return
  const first = focusable[0]
  const last = focusable[focusable.length - 1]
  if (event.shiftKey && document.activeElement === first) {
    event.preventDefault()
    last.focus()
  } else if (!event.shiftKey && document.activeElement === last) {
    event.preventDefault()
    first.focus()
  }
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') closeNowPlaying()
  else if (event.key === ' ') {
    event.preventDefault()
    void playerStore.toggle()
  } else {
    trapFocus(event)
  }
}

onMounted(() => {
  previousFocus = document.activeElement as HTMLElement | null
  closeButtonRef.value?.focus()
  window.addEventListener('keydown', onKeydown)
})
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKeydown)
  previousFocus?.focus?.()
})
</script>

<template>
  <Teleport to="body">
    <div
      ref="overlayRef"
      class="now-overlay"
      role="dialog"
      aria-modal="true"
      :aria-label="t('player.nowPlaying')"
    >
      <!-- 铺满窗口的封面背景（切歌时淡入） -->
      <img
        :key="bgSrc"
        class="now-overlay__bg"
        :src="bgSrc"
        alt=""
        draggable="false"
      />
      <!-- 暗角 + 封面主色淡染，保证任意封面上的文字可读性 -->
      <div class="now-overlay__scrim" aria-hidden="true"></div>

      <button
        ref="closeButtonRef"
        type="button"
        class="now-overlay__close"
        :aria-label="t('player.closeCoverView')"
        :title="t('player.closeEsc')"
        @click="closeNowPlaying"
      >
        <Icon name="x" :size="20" />
      </button>

      <!-- 实验室主题：CD 封面流（中心盒正脸 + 两侧斜放书脊）：滑动只平移浏览，点击才确认切歌 -->
      <div v-if="cdFlowOn" class="now-overlay__flow">
        <CdCoverFlow
          :track-ids="queueTrackIds"
          :active-index="currentIndex"
          :fallback-track-id="snapshot.trackId"
          @select="playIndex"
        />
      </div>

      <!-- 底部信息区：三句歌词 + 曲目 + 控制 -->
      <div class="now-overlay__dock">
        <div class="now-overlay__lyrics" aria-live="polite">
          <p v-if="lyricTrio.prev" class="now-overlay__line now-overlay__line--prev">
            {{ lyricTrio.prev }}
          </p>
          <p :key="lyricTrio.current ?? lyricTrio.next ?? 'empty'" class="now-overlay__line now-overlay__line--current">
            {{ hasLyrics ? (lyricTrio.current ?? lyricTrio.next) : t('panel.noLyrics') }}
          </p>
          <p v-if="lyricTrio.next && lyricTrio.current" class="now-overlay__line now-overlay__line--next">
            {{ lyricTrio.next }}
          </p>
        </div>

        <div class="now-overlay__meta">
          <p class="now-overlay__title">{{ track?.title ?? t('player.idle') }}</p>
          <p class="now-overlay__artist">{{ track?.artists.join(' / ') ?? '—' }}</p>
        </div>

        <div class="now-overlay__controls">
          <button
            type="button"
            class="now-overlay__btn"
            :aria-label="t('common.previous')"
            :disabled="!track"
            @click="playerStore.previous()"
          >
            <Icon name="previous" :size="26" />
          </button>
          <button
            type="button"
            class="now-overlay__btn now-overlay__btn--primary"
            :aria-label="isPlaying ? t('common.pause') : t('common.play')"
            :disabled="!track"
            @click="playerStore.toggle()"
          >
            <Icon :name="isPlaying ? 'pause' : 'play'" :size="30" />
          </button>
          <button
            type="button"
            class="now-overlay__btn"
            :aria-label="t('common.next')"
            :disabled="!track"
            @click="playerStore.next()"
          >
            <Icon name="next" :size="26" />
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.now-overlay {
  position: fixed;
  inset: 0;
  z-index: var(--z-modal);
  overflow: hidden;
  color: #fff;
  background-color: #11141a;
  animation: now-overlay-in 0.22s ease-out;
}

@keyframes now-overlay-in {
  from {
    opacity: 0;
  }
  to {
    opacity: 1;
  }
}

.now-overlay__bg {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  object-fit: cover;
  animation: now-bg-in 0.45s ease-out;
}

@keyframes now-bg-in {
  from {
    opacity: 0;
    transform: scale(1.03);
  }
  to {
    opacity: 1;
    transform: scale(1);
  }
}

.now-overlay__scrim {
  position: absolute;
  inset: 0;
  pointer-events: none;
  /* 顶部（关闭按钮）与底部（歌词/控制）压暗，中部仅轻染；再叠一层封面主色 */
  background:
    linear-gradient(to top, rgba(6, 8, 12, 0.97) 0%, rgba(6, 8, 12, 0.78) 30%, rgba(6, 8, 12, 0.18) 62%, rgba(6, 8, 12, 0.62) 100%),
    var(--color-cover-accent-soft, transparent);
}

.now-overlay__close {
  position: absolute;
  /* 沉浸式层铺满全窗，需自行避让 Android 状态栏（外壳注入的 --app-inset-top） */
  top: calc(var(--space-5) + var(--app-inset-top, 0px));
  right: var(--space-5);
  z-index: 2;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 40px;
  height: 40px;
  color: rgba(255, 255, 255, 0.82);
  background: rgba(0, 0, 0, 0.28);
  border: 1px solid rgba(255, 255, 255, 0.14);
  border-radius: var(--radius-full);
  transition: background-color 0.15s ease, color 0.15s ease;
}

.now-overlay__close:hover {
  color: #fff;
  background: rgba(0, 0, 0, 0.5);
}

/* ---- CD 封面流主题带（实验室开关开启时才有） ---- */
.now-overlay__flow {
  position: absolute;
  top: 36%;
  right: 0;
  left: 0;
  z-index: 1;
  height: min(58vh, 540px);
  transform: translateY(-50%);
  /* 交给 CdCoverFlow 的盒边长基准：桌面把中心盒做到主视觉分量，同时避开底部信息坞。
     2026-12-07 调大：40vh/400px → 42vh/440px（下限 240→260px）。 */
  --cd-flow-size: clamp(260px, 42vh, 440px);
}

.now-overlay__flow :deep(.cd-flow) {
  height: 100%;
}

/* ---- 底部信息坞 ---- */
.now-overlay__dock {
  position: absolute;
  right: 0;
  bottom: 0;
  left: 0;
  z-index: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-4);
  padding: var(--space-8) clamp(var(--space-6), 8vw, 120px) calc(var(--space-8) + env(safe-area-inset-bottom, 0px));
  text-align: center;
}

.now-overlay__lyrics {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  width: min(900px, 92vw);
  min-height: 7.5em;
  justify-content: flex-end;
}

.now-overlay__line {
  margin: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  text-shadow: 0 2px 18px rgba(0, 0, 0, 0.55);
}

.now-overlay__line--prev,
.now-overlay__line--next {
  font-size: clamp(var(--font-size-sm), 1.6vw, var(--font-size-lg));
  color: rgba(255, 255, 255, 0.58);
}

.now-overlay__line--current {
  font-size: clamp(var(--font-size-xl), 3.4vw, 40px);
  font-weight: var(--font-weight-bold);
  line-height: 1.25;
  /* 封面页专用歌词色：不受主题影响、始终高亮（取色时随封面明暗自适应，未取色回落近白）；
     多向描边 + 柔光保证任意封面（含亮色封面）下文字清晰可读 */
  color: var(--color-cover-lyrics-overlay, #f4f6fa);
  text-shadow:
    0 1px 2px var(--color-cover-lyrics-stroke, rgba(8, 10, 14, 0.72)),
    0 0 8px var(--color-cover-lyrics-stroke, rgba(8, 10, 14, 0.72)),
    0 2px 24px rgba(0, 0, 0, 0.6);
  animation: now-line-in 0.3s ease-out;
}

@keyframes now-line-in {
  from {
    opacity: 0;
    transform: translateY(8px);
  }
  to {
    opacity: 1;
    transform: translateY(0);
  }
}

.now-overlay__meta {
  width: min(720px, 90vw);
}

.now-overlay__title {
  margin: 0;
  font-size: clamp(var(--font-size-md), 1.8vw, var(--font-size-xl));
  font-weight: var(--font-weight-semibold);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.now-overlay__artist {
  margin: 4px 0 0;
  font-size: var(--font-size-sm);
  color: rgba(255, 255, 255, 0.66);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.now-overlay__controls {
  display: flex;
  align-items: center;
  gap: var(--space-6);
}

.now-overlay__btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 54px;
  height: 54px;
  color: rgba(255, 255, 255, 0.88);
  background: rgba(255, 255, 255, 0.08);
  border: 1px solid rgba(255, 255, 255, 0.12);
  border-radius: var(--radius-full);
  transition: color 0.15s ease, background-color 0.15s ease, transform 0.1s ease;
}

.now-overlay__btn:hover:not(:disabled) {
  color: #fff;
  background: rgba(255, 255, 255, 0.2);
}

.now-overlay__btn:active:not(:disabled) {
  transform: scale(0.94);
}

.now-overlay__btn:disabled {
  opacity: 0.35;
}

.now-overlay__btn--primary {
  width: 68px;
  height: 68px;
  color: #fff;
  /* 皮肤跟随封面：取色未开启时回落品牌蓝 */
  background-color: var(--color-cover-accent, var(--color-brand-solid, #2f6feb));
  border-color: transparent;
  box-shadow: 0 10px 30px var(--color-cover-accent-glow, rgba(47, 111, 235, 0.45));
}

.now-overlay__btn--primary:hover:not(:disabled) {
  color: #fff;
  background-color: var(--color-cover-accent, var(--color-brand-solid, #2f6feb));
  filter: brightness(1.1);
}

/* 矮窗口：压缩间距，歌词区不再占固定高度，避免遮挡封面主体 */
@media (max-height: 620px) {
  .now-overlay__dock {
    gap: var(--space-2);
    padding-top: var(--space-5);
    padding-bottom: var(--space-5);
  }

  .now-overlay__lyrics {
    min-height: 0;
  }
}
</style>
