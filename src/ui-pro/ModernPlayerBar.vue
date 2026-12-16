<script setup lang="ts">
/**
 * ui-pro · 现代底部播放条（独立组件，不替换 PlayerBar.vue）
 *
 * 设计差异：
 * - 左侧封面放大（64px）并圆润，悬停有发光晕染；
 * - 曲目信息采用渐变文字 + 两行布局，艺术家下方加播放模式标签；
 * - 传输按钮采用圆润容器，主播放/暂停突出品牌色；
 * - 右侧歌词/队列/更多/音量均为圆形图标按钮，热区更大；
 * - 全部文案走 t()，与现有 i18n 键复用。
 *
 * 逻辑完全复用 PlayerBar 的 stores/composables，不引入新依赖。
 */
import { computed, defineAsyncComponent, ref } from 'vue'
import { storeToRefs } from 'pinia'
import { useRouter } from 'vue-router'

import { usePlayerStore } from '../stores/player'
import { useLibraryStore } from '../stores/library'
import { useLayout } from '../composables/useLayout'
import { useTrackCover } from '../composables/useTrackCover'
import { useContextMenu, type MenuItem } from '../composables/useContextMenu'
import type { PlayMode } from '../types'
import ProgressBar from '../components/player/ProgressBar.vue'
import Icon from '../components/common/Icon.vue'
import { t } from '../i18n'
import { PLATFORM_CAPS } from '../utils/platform'

const MODE_META: Record<PlayMode, { icon: string; labelKey: string }> = {
  order: { icon: 'list-order', labelKey: 'player.modeOrder' },
  'repeat-all': { icon: 'repeat', labelKey: 'player.modeRepeatAll' },
  'repeat-one': { icon: 'repeat-one', labelKey: 'player.modeRepeatOne' },
  shuffle: { icon: 'shuffle', labelKey: 'player.modeShuffle' },
}

const MODE_ORDER: PlayMode[] = ['order', 'repeat-all', 'repeat-one', 'shuffle']

const router = useRouter()
const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const {
  panelTab,
  isPanelOpen,
  isDesktopLyricsVisible,
  togglePanelTab,
  toggleDesktopLyrics,
  openNowPlaying,
} = useLayout()
const { openAt } = useContextMenu()
const { snapshot, sleepTimer, inflightTransport } = storeToRefs(playerStore)
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)

const eqOpen = ref(false)
const isMobile = !PLATFORM_CAPS.desktopLayout
const extrasPanel = ref<'root' | 'sleep' | 'rate' | 'signal' | null>(null)

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const hasTrack = computed(() => Boolean(track.value))
const isPlaying = computed(() => snapshot.value.status === 'playing')
const isLoading = computed(() => snapshot.value.status === 'loading')
const isFavorite = computed(() =>
  snapshot.value.trackId ? libraryStore.isFavorite(snapshot.value.trackId) : false,
)

const modeMeta = computed(() => MODE_META[snapshot.value.mode] ?? MODE_META.order)
const modeLabel = computed(() => t(modeMeta.value.labelKey))

function onSeek(positionMs: number): void {
  void playerStore.seek(positionMs)
}

function onToggle(): void {
  if (!hasTrack.value) return
  void playerStore.toggle()
}

async function toggleFavorite(): Promise<void> {
  if (track.value) await libraryStore.toggleFavorite(track.value.id)
}

function openModeMenu(event: MouseEvent): void {
  const items: MenuItem[] = MODE_ORDER.map((mode) => ({
    key: mode,
    label: t(MODE_META[mode].labelKey),
    icon: snapshot.value.mode === mode ? 'check' : MODE_META[mode].icon,
    onClick: () => void playerStore.setMode(mode),
  }))
  openAt(event.clientX, event.clientY, items, t('player.playMode'))
}

function openMoreMenu(event: MouseEvent): void {
  const items: MenuItem[] = [
    {
      key: 'eq',
      label: t('player.eqNonVolume'),
      icon: 'equalizer',
      onClick: () => {
        eqOpen.value = true
      },
    },
    {
      key: 'chain',
      label: t('chain.open'),
      icon: 'info',
      onClick: () => togglePanelTab('info'),
    },
  ]
  openAt(event.clientX, event.clientY, items, t('player.moreMenu'))
}

function openAlbum(): void {
  if (!track.value?.albumId) return
  const id = track.value.albumId
  if (libraryStore.cueAlbums.some((album) => album.id === id)) router.push(`/cue/${id}`)
  else router.push(`/albums/${id}`)
}

function openArtist(): void {
  const artist = track.value?.artists[0]
  if (artist) router.push(`/artists/${encodeURIComponent(artist)}`)
}

const EqPanel = defineAsyncComponent(() => import('../components/player/EqPanel.vue'))
</script>

<template>
  <div class="pro-player-bar" :class="{ 'pro-player-bar--mobile': isMobile }">
    <template v-if="isMobile">
      <div class="pro-mobile">
        <div class="pro-mobile__info">
          <button
            type="button"
            class="pro-mobile__cover"
            :disabled="!hasTrack"
            :title="t('player.enlargeCoverLyrics')"
            @click="openNowPlaying"
          >
            <img
              v-if="hasTrack"
              class="pro-mobile__cover-img"
              :src="coverUrl ?? undefined"
              alt=""
              draggable="false"
            />
            <Icon v-else name="music-note" :size="20" />
          </button>
          <div class="pro-mobile__text">
            <p class="pro-mobile__title">{{ track ? track.title : t('player.idle') }}</p>
            <p class="pro-mobile__artist">{{ track ? track.artists.join(' / ') : '' }}</p>
          </div>
          <button
            v-if="track"
            type="button"
            class="pro-mobile__favorite"
            :class="{ 'pro-mobile__favorite--on': isFavorite }"
            :aria-label="isFavorite ? t('player.unfavorite') : t('player.favorite')"
            @click="toggleFavorite"
          >
            <Icon :name="isFavorite ? 'heart-filled' : 'heart'" :size="20" />
          </button>
        </div>

        <div class="pro-mobile__progress">
          <ProgressBar
            :position-ms="snapshot.positionMs"
            :duration-ms="snapshot.durationMs"
            :disabled="!hasTrack"
            @seek="onSeek"
          />
        </div>

        <div class="pro-mobile__controls">
          <div class="pro-mobile__side">
            <button
              type="button"
              class="pro-mobile__touch"
              :aria-label="modeLabel"
              @click="playerStore.cycleMode()"
            >
              <Icon :name="modeMeta.icon" :size="20" />
            </button>
          </div>
          <div class="pro-mobile__transport">
            <button
              type="button"
              class="pro-mobile__touch"
              :disabled="!hasTrack || inflightTransport"
              :aria-label="t('common.previous')"
              @click="playerStore.previous()"
            >
              <Icon name="previous" :size="26" />
            </button>
            <button
              type="button"
              class="pro-mobile__play"
              :disabled="(!hasTrack && !isLoading) || inflightTransport"
              :aria-label="isPlaying ? t('common.pause') : t('common.play')"
              @click="onToggle"
            >
              <Icon v-if="isLoading" name="loader" :size="24" spin />
              <Icon v-else :name="isPlaying ? 'pause' : 'play'" :size="24" />
            </button>
            <button
              type="button"
              class="pro-mobile__touch"
              :disabled="!hasTrack || inflightTransport"
              :aria-label="t('common.next')"
              @click="playerStore.next()"
            >
              <Icon name="next" :size="26" />
            </button>
          </div>
          <div class="pro-mobile__side pro-mobile__side--end">
            <button
              type="button"
              class="pro-mobile__touch"
              :class="{ 'pro-mobile__touch--active': extrasPanel !== null }"
              :aria-label="t('common.more')"
              @click="extrasPanel = extrasPanel === null ? 'root' : null"
            >
              <Icon name="more-horizontal" :size="22" />
            </button>
          </div>
        </div>
      </div>
    </template>

    <template v-else>
      <!-- 桌面：左侧大封面 + 曲目，中间传输，右侧控制 -->
      <div class="pro-desktop">
        <div class="pro-now-playing">
          <button
            type="button"
            class="pro-now-playing__cover"
            :disabled="!hasTrack"
            :title="t('player.enlargeCoverLyrics')"
            @click="openNowPlaying"
          >
            <img
              v-if="hasTrack"
              class="pro-now-playing__cover-img"
              :src="coverUrl ?? undefined"
              alt=""
              draggable="false"
            />
            <Icon v-else name="music-note" :size="24" />
          </button>
          <div class="pro-now-playing__text">
            <div class="pro-now-playing__title-row">
              <p
                class="pro-now-playing__title"
                :title="track?.title"
                @click="openAlbum"
              >
                {{ track ? track.title : t('player.idle') }}
              </p>
              <button
                v-if="track"
                type="button"
                class="pro-now-playing__favorite"
                :class="{ 'pro-now-playing__favorite--on': isFavorite }"
                :aria-label="isFavorite ? t('player.unfavorite') : t('player.favorite')"
                @click="toggleFavorite"
              >
                <Icon :name="isFavorite ? 'heart-filled' : 'heart'" :size="18" />
              </button>
            </div>
            <p v-if="track" class="pro-now-playing__artist" @click="openArtist">
              {{ track.artists.join(' / ') }}
            </p>
            <p v-if="track" class="pro-now-playing__meta">
              <span>{{ track.album ?? '' }}</span>
              <span class="pro-now-playing__dot">·</span>
              <span>{{ track.format ?? '' }}</span>
            </p>
          </div>
        </div>

        <div class="pro-transport">
          <div class="pro-transport__buttons">
            <button
              type="button"
              class="pro-transport__mode"
              :aria-label="modeLabel"
              @click="openModeMenu($event)"
            >
              <Icon :name="modeMeta.icon" :size="17" />
            </button>
            <button
              type="button"
              class="pro-transport__skip"
              :disabled="!hasTrack || inflightTransport"
              :aria-label="t('common.previous')"
              @click="playerStore.previous()"
            >
              <Icon name="previous" :size="20" />
            </button>
            <button
              type="button"
              class="pro-transport__play"
              :disabled="(!hasTrack && !isLoading) || inflightTransport"
              :aria-label="isPlaying ? t('common.pause') : t('common.play')"
              @click="onToggle"
            >
              <Icon v-if="isLoading" name="loader" :size="20" spin />
              <Icon v-else :name="isPlaying ? 'pause' : 'play'" :size="20" />
            </button>
            <button
              type="button"
              class="pro-transport__skip"
              :disabled="!hasTrack || inflightTransport"
              :aria-label="t('common.next')"
              @click="playerStore.next()"
            >
              <Icon name="next" :size="20" />
            </button>
          </div>
          <div class="pro-transport__timeline">
            <ProgressBar
              :position-ms="snapshot.positionMs"
              :duration-ms="snapshot.durationMs"
              :disabled="!hasTrack"
              @seek="onSeek"
            />
          </div>
        </div>

        <div class="pro-side">
          <button
            type="button"
            class="pro-side__btn"
            :class="{ 'pro-side__btn--active': isDesktopLyricsVisible }"
            :aria-label="t('player.desktopLyrics')"
            @click="toggleDesktopLyrics"
          >
            <Icon name="captions" :size="18" />
          </button>
          <button
            type="button"
            class="pro-side__btn"
            :class="{ 'pro-side__btn--active': isPanelOpen && panelTab === 'queue' }"
            :aria-label="t('player.queuePanel')"
            @click="togglePanelTab('queue')"
          >
            <Icon name="queue" :size="18" />
          </button>
          <button
            type="button"
            class="pro-side__btn"
            :class="{ 'pro-side__btn--active': sleepTimer.active || eqOpen }"
            :aria-label="t('player.moreMenu')"
            @click="openMoreMenu($event)"
          >
            <Icon name="more-horizontal" :size="18" />
          </button>
          <div class="pro-side__volume" style="display: none">
            <!-- 音量由 Android 面板处理，桌面保留占位 -->
          </div>
        </div>
      </div>
    </template>

    <EqPanel v-if="eqOpen" :open="eqOpen" @close="eqOpen = false" />
  </div>
</template>

<style scoped>
.pro-player-bar {
  /* 三段式布局在 .pro-desktop 内完成；本层只负责撑满 footer 并与外壳等高。
     旧实现把三列 grid 放在本层，但唯一直接子元素是 .pro-desktop，
     导致封面/传输/控制全挤进第一列、右侧空一大块（见 UI-Pro 截图）。 */
  width: 100%;
  height: var(--pro-playerbar-h, var(--size-playerbar-h));
  padding: 0 var(--space-5);
  background: var(--pro-bg-elevated, var(--color-bg-surface));
  border-top: 1px solid var(--pro-border, var(--color-border-subtle));
  color: var(--pro-text-primary, var(--color-text-primary));
}

.pro-player-bar--mobile {
  display: block;
  height: var(--pro-playerbar-h);
  padding: var(--space-3) var(--space-4);
  background-image: none;
}

/* ===== 移动端 ===== */
.pro-mobile {
  display: grid;
  grid-template-rows: auto auto minmax(0, 1fr);
  gap: var(--space-2);
  height: 100%;
}

.pro-mobile__info {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  min-width: 0;
}

.pro-mobile__cover {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--pro-cover-md);
  height: var(--pro-cover-md);
  flex: 0 0 auto;
  padding: 0;
  overflow: hidden;
  color: var(--pro-text-tertiary);
  background: var(--pro-cover-placeholder, linear-gradient(135deg, #232830 0%, #191c22 100%));
  border: none;
  border-radius: var(--pro-radius-md);
  cursor: pointer;
  box-shadow: var(--pro-shadow-1);
  transition: transform var(--pro-duration), box-shadow var(--pro-duration);
}

.pro-mobile__cover:hover:not(:disabled) {
  transform: scale(1.05);
  box-shadow: var(--pro-shadow-glow);
}

.pro-mobile__cover-img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.pro-mobile__text {
  flex: 1 1 auto;
  min-width: 0;
}

.pro-mobile__title {
  margin: 0;
  overflow: hidden;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-semibold);
  color: var(--pro-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.pro-mobile__artist {
  margin: 2px 0 0;
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--pro-text-tertiary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.pro-mobile__favorite {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--pro-btn-h-sm, 36px);
  height: var(--pro-btn-h-sm, 36px);
  color: var(--pro-text-tertiary);
  background: var(--pro-bg-elevated);
  border: 1px solid var(--pro-border);
  border-radius: var(--pro-radius-md);
  cursor: pointer;
  transition: var(--pro-duration);
}

.pro-mobile__favorite:hover {
  color: var(--pro-brand);
  border-color: var(--pro-brand);
  background: var(--pro-bg-selected);
}

.pro-mobile__favorite--on {
  color: var(--pro-brand);
  border-color: var(--pro-brand);
}

.pro-mobile__progress {
  display: flex;
  align-items: center;
  min-width: 0;
}

.pro-mobile__progress :deep(.progress) {
  width: 100%;
}

.pro-mobile__controls {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
  align-items: center;
  width: 100%;
}

.pro-mobile__side {
  display: flex;
  align-items: center;
  justify-content: flex-start;
}

.pro-mobile__side--end {
  justify-content: flex-end;
}

.pro-mobile__transport {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--space-3);
}

.pro-mobile__touch {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--pro-btn-h-touch, 48px);
  height: var(--pro-btn-h-touch, 48px);
  color: var(--pro-text-secondary);
  background: transparent;
  border: none;
  border-radius: var(--pro-radius-md);
  cursor: pointer;
  transition: var(--pro-duration);
}

.pro-mobile__touch:active {
  background: var(--pro-bg-hover);
}

.pro-mobile__touch:disabled {
  color: var(--pro-text-disabled);
  cursor: default;
}

.pro-mobile__touch--active {
  color: var(--pro-brand);
}

.pro-mobile__play {
  width: var(--pro-btn-h-touch-lg, 60px);
  height: var(--pro-btn-h-touch-lg, 60px);
  color: var(--pro-text-on-brand);
  background: var(--pro-brand);
  border: none;
  border-radius: var(--pro-radius-full);
  cursor: pointer;
  box-shadow: var(--pro-shadow-glow);
  transition: var(--pro-duration);
}

.pro-mobile__play:hover:not(:disabled) {
  background: var(--pro-brand-hover);
  transform: scale(1.05);
}

.pro-mobile__play:disabled {
  color: var(--pro-text-disabled);
  background: var(--pro-bg-hover);
}

/* ===== 桌面：左（曲目）/ 中（传输+进度）/ 右（歌词/队列/更多）三段 ===== */
.pro-desktop {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(280px, 560px) minmax(0, 1fr);
  align-items: center;
  gap: var(--space-5);
  width: 100%;
  height: 100%;
  min-width: 0;
}

/* 中等宽度：右列收窄，避免中间传输区被挤压 */
@media (max-width: 1200px) {
  .pro-desktop {
    grid-template-columns: minmax(0, 1fr) minmax(240px, 480px) auto;
    gap: var(--space-4);
  }
}

/* 窄窗口：隐藏曲目副信息，右列只留必要按钮，保证传输区可用 */
@media (max-width: 900px) {
  .pro-player-bar {
    padding: 0 var(--space-3);
  }
  .pro-desktop {
    grid-template-columns: minmax(0, 1fr) minmax(220px, 400px) auto;
    gap: var(--space-3);
  }
  .pro-now-playing__meta {
    display: none;
  }
  .pro-side__btn:first-child {
    display: none;
  }
}

.pro-now-playing {
  display: flex;
  align-items: center;
  gap: var(--space-4);
  min-width: 0;
}

.pro-now-playing__cover {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--pro-cover-md);
  height: var(--pro-cover-md);
  flex: 0 0 auto;
  padding: 0;
  overflow: hidden;
  color: var(--pro-text-tertiary);
  background: var(--pro-cover-placeholder, linear-gradient(135deg, #232830 0%, #191c22 100%));
  border: none;
  border-radius: var(--pro-radius-md);
  cursor: pointer;
  box-shadow: var(--pro-shadow-1);
  transition: transform var(--pro-duration), box-shadow var(--pro-duration);
}

.pro-now-playing__cover:hover:not(:disabled) {
  transform: scale(1.05);
  box-shadow: var(--pro-shadow-glow);
}

.pro-now-playing__cover-img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.pro-now-playing__text {
  flex: 1 1 auto;
  min-width: 0;
}

.pro-now-playing__title-row {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.pro-now-playing__title {
  margin: 0;
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-semibold);
  color: var(--pro-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
  cursor: pointer;
  transition: color var(--pro-duration);
}

.pro-now-playing__title:hover {
  color: var(--pro-brand);
}

.pro-now-playing__favorite {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--pro-btn-h-sm, 36px);
  height: var(--pro-btn-h-sm, 36px);
  color: var(--pro-text-tertiary);
  background: var(--pro-bg-elevated);
  border: 1px solid var(--pro-border);
  border-radius: var(--pro-radius-md);
  cursor: pointer;
  transition: var(--pro-duration);
}

.pro-now-playing__favorite:hover {
  color: var(--pro-brand);
  border-color: var(--pro-brand);
}

.pro-now-playing__favorite--on {
  color: var(--pro-brand);
  border-color: var(--pro-brand);
  background: var(--pro-bg-selected);
}

.pro-now-playing__artist {
  margin: 0;
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--pro-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
  cursor: pointer;
  transition: color var(--pro-duration);
}

.pro-now-playing__artist:hover {
  color: var(--pro-text-primary);
}

.pro-now-playing__meta {
  margin: 2px 0 0;
  display: flex;
  align-items: center;
  gap: 4px;
  font-size: var(--font-size-2xs);
  color: var(--pro-text-tertiary);
}

.pro-now-playing__dot {
  font-size: var(--font-size-2xs);
  color: var(--pro-text-tertiary);
}

/* 传输区 */
.pro-transport {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.pro-transport__buttons {
  display: flex;
  align-items: center;
  gap: var(--space-2);
}

.pro-transport__mode,
.pro-transport__skip {
  display: flex;
  align-items: center;
  justify-content: center;
  height: var(--pro-btn-h-md, 44px);
  width: var(--pro-btn-h-md, 44px);
  color: var(--pro-text-secondary);
  background: var(--pro-bg-elevated);
  border: 1px solid var(--pro-border);
  border-radius: var(--pro-radius-md);
  cursor: pointer;
  transition: var(--pro-duration);
}

.pro-transport__mode:hover,
.pro-transport__skip:hover:not(:disabled) {
  color: var(--pro-text-primary);
  border-color: var(--pro-border-hover);
  background: var(--pro-bg-active);
}

.pro-transport__skip:disabled {
  color: var(--pro-text-disabled);
  border-color: var(--pro-border);
}

.pro-transport__play {
  display: flex;
  align-items: center;
  justify-content: center;
  height: var(--pro-btn-h-lg, 52px);
  width: var(--pro-btn-h-lg, 52px);
  color: var(--pro-text-on-brand);
  background: var(--pro-brand);
  border: none;
  border-radius: var(--pro-radius-full);
  cursor: pointer;
  box-shadow: var(--pro-shadow-glow);
  transition: var(--pro-duration);
}

.pro-transport__play:hover:not(:disabled) {
  background: var(--pro-brand-hover);
  transform: scale(1.05);
}

.pro-transport__play:disabled {
  color: var(--pro-text-disabled);
  background: var(--pro-bg-hover);
  box-shadow: none;
}

.pro-transport__timeline {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 1px;
  align-self: stretch;
  min-width: 0;
}

.pro-transport__timeline :deep(.progress) {
  align-self: stretch;
}

/* 右侧 */
.pro-side {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  min-width: 0;
}

.pro-side__btn {
  display: flex;
  align-items: center;
  justify-content: center;
  height: var(--pro-btn-h-md, 44px);
  width: var(--pro-btn-h-md, 44px);
  color: var(--pro-text-secondary);
  background: var(--pro-bg-elevated);
  border: 1px solid var(--pro-border);
  border-radius: var(--pro-radius-md);
  cursor: pointer;
  transition: var(--pro-duration);
}

.pro-side__btn:hover {
  color: var(--pro-text-primary);
  border-color: var(--pro-border-hover);
  background: var(--pro-bg-active);
}

.pro-side__btn--active {
  color: var(--pro-brand);
  border-color: var(--pro-brand);
  background: var(--pro-bg-selected);
}

@media (orientation: landscape) and (max-height: 520px) {
  .pro-player-bar--mobile .pro-mobile {
    display: flex;
    align-items: center;
    gap: var(--space-3);
    grid-template-rows: none;
  }
  .pro-player-bar--mobile .pro-mobile__info {
    flex: 1 1 200px;
    min-width: 0;
  }
  .pro-player-bar--mobile .pro-mobile__progress {
    flex: 2 1 auto;
    min-width: 0;
  }
  .pro-player-bar--mobile .pro-mobile__controls {
    flex: 0 0 auto;
  }
}
</style>
