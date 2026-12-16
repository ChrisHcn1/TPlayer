<script setup lang="ts">
/**
 * 底部播放条（DESIGN §4.9）
 *
 * 左：封面 + 标题/艺术家（可跳详情）+ 收藏；
 * 中：播放模式 / 上一首 / 播放暂停 / 下一首 + 进度条；
 * 右：歌词 / 队列面板开关 + 「⋯ 更多」（睡眠 / 倍速 / EQ / 信号链）+ 音量。
 * 状态只读消费 player snapshot，动作经 player store，不直接碰 services。
 */
import { computed, defineAsyncComponent, onBeforeUnmount, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'
import { useRouter } from 'vue-router'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLabStore } from '../../stores/lab'
import { useSettingsStore } from '../../stores/settings'
import AudioQualityBadge from '../common/AudioQualityBadge.vue'
import { classifyQuality, qualityChainDescKey, QUALITY_LEVELS, type AudioQualityLevel } from '../../services/audio-quality'
import { useLayout } from '../../composables/useLayout'
import { useVolumeSlider } from '../../composables/useVolumeSlider'
import { useTrackCover } from '../../composables/useTrackCover'
import { useAppVisibility } from '../../composables/useAppVisibility'
import { useContextMenu, type MenuItem } from '../../composables/useContextMenu'
import type { PlayMode } from '../../types'
import ProgressBar from './ProgressBar.vue'
import VolumeControl from './VolumeControl.vue'
// 重型面板按需加载：首屏只下载播放条本身，EQ / 信号链 / 频谱在用户首次打开时再加载。
const SignalChainPanel = defineAsyncComponent(() => import('./SignalChainPanel.vue'))
const EqPanel = defineAsyncComponent(() => import('./EqPanel.vue'))
const AudioVisualizer = defineAsyncComponent(() => import('../../lab/AudioVisualizer.vue'))
import Icon from '../common/Icon.vue'
import { t } from '../../i18n'
import { PLATFORM_CAPS } from '../../utils/platform'
import defaultCover from '../../assets/default-cover.svg'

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
const lab = useLabStore()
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

/** 均衡器面板开关（正式版特性，常驻可用） */
const eqOpen = ref(false)
/** Android 使用分层布局：主控件独占居中行，辅助功能收进独立底部面板 */
const isMobile = !PLATFORM_CAPS.desktopLayout
/** null = 关闭；root = 功能入口；sleep / rate = 对应的内联选项页 */
const extrasPanel = ref<'root' | 'sleep' | 'rate' | 'signal' | null>(null)

const track = computed(() => libraryStore.getTrack(snapshot.value.trackId))
const hasTrack = computed(() => Boolean(track.value))
const settingsStore = useSettingsStore()
/** 当前曲目音质等级（受全局「显示音质标识」开关控制；标准/未识别不显示，与列表徽章共用同一开关） */
const quality = computed<AudioQualityLevel | null>(() => {
  if (!settingsStore.showAudioQuality || !track.value) return null
  const q = classifyQuality(track.value)
  return q && q !== 'standard' ? q : null
})
/** 音质徽章悬停说明：等级描述 + 实际处理链（全平台复用） */
const qualityTitle = computed(() => {
  if (!quality.value || !track.value) return ''
  const desc = t(QUALITY_LEVELS[quality.value].descKey)
  const chain = t(`chain.path.${qualityChainDescKey(track.value)}`)
  return `${desc} · ${chain}`
})
/** DSD 徽章直接标注采样率（如 "DSD 2.8MHz"）：高解析是 TPlayer 的旗舰信号 */
const qualityLabel = computed(() => {
  if (quality.value !== 'dsd' || !track.value) return undefined
  const rate = track.value.sacdDsdRate ?? track.value.sampleRate ?? 0
  if (rate >= 1_000_000) return `DSD ${(rate / 1_000_000).toFixed(1)}MHz`
  if (rate >= 1000) return `DSD ${Math.round(rate / 1000)}kHz`
  return undefined
})
const isPlaying = computed(() => snapshot.value.status === 'playing')
/** 实验室·音频可视化是否开启（仅开启时挂载画布，关闭即卸载并停止渲染） */
const showViz = computed(() => lab.isEnabled('audio-visualizer'))
const isLoading = computed(() => snapshot.value.status === 'loading')
const isFavorite = computed(() =>
  snapshot.value.trackId ? libraryStore.isFavorite(snapshot.value.trackId) : false,
)

const modeMeta = computed(() => MODE_META[snapshot.value.mode] ?? MODE_META.order)
const modeLabel = computed(() => t(modeMeta.value.labelKey))

/** 睡眠定时器预设（分钟） */
const SLEEP_PRESETS = [15, 30, 45, 60, 90]

/** 倍速预设（有效区间 0.25 ~ 4.0） */
const RATE_PRESETS = [0.5, 0.75, 1, 1.25, 1.5, 2]

/** 每秒刷新的当前时刻：驱动剩余时长倒计时显示 */
const nowMs = ref(Date.now())
let nowTimer: ReturnType<typeof setInterval> | null = null
/** 仅在「睡眠定时器激活 + 应用可见」时启动 1Hz 刷新，后台时零唤醒 */
const { visible } = useAppVisibility()
function syncNowTimer(): void {
  const active = sleepTimer.value.active && visible.value
  if (active && nowTimer === null) {
    nowMs.value = Date.now()
    nowTimer = setInterval(() => { nowMs.value = Date.now() }, 1000)
  } else if (!active && nowTimer !== null) {
    clearInterval(nowTimer)
    nowTimer = null
  }
}
watch(() => sleepTimer.value.active, syncNowTimer, { immediate: true })
watch(visible, syncNowTimer)
onBeforeUnmount(() => {
  if (nowTimer !== null) clearInterval(nowTimer)
})

const sleepRemainingMs = computed(() => {
  if (!sleepTimer.value.active || sleepTimer.value.endsAtMs === null) return null
  return Math.max(0, sleepTimer.value.endsAtMs - nowMs.value)
})

const sleepLabel = computed(() => {
  if (!sleepTimer.value.active) return t('player.sleepTimer')
  if (sleepTimer.value.waitTrackEnd) return t('player.sleepAfterTrack')
  const remain = sleepRemainingMs.value ?? 0
  const minutes = Math.floor(remain / 60000)
  const seconds = Math.floor((remain % 60000) / 1000)
  return minutes > 0
    ? t('player.sleepRemaining', { minutes, seconds: String(seconds).padStart(2, '0') })
    : t('player.sleepRemainingSec', { seconds })
})

function buildSleepItems(): MenuItem[] {
  const items: MenuItem[] = [
    ...SLEEP_PRESETS.map((minutes) => ({
      key: `sleep-${minutes}`,
      label: t('player.sleepPreset', { minutes }),
      onClick: () => void playerStore.setSleepTimer(minutes * 60_000, false),
    })),
    {
      key: 'sleep-track-end',
      label: t('player.sleepAfterTrack'),
      onClick: () => void playerStore.setSleepTimer(0, true),
    },
  ]
  if (sleepTimer.value.active) {
    items.push({
      key: 'sleep-cancel',
      label: t('player.cancelTimer'),
      onClick: () => void playerStore.cancelSleepTimer(),
    })
  }
  return items
}

/** 格式化倍速：1 → "1.0x"，0.75 → "0.75x"，2 → "2.0x" */
function formatRate(r: number): string {
  return `${r.toFixed(r === Math.round(r) ? 1 : 2).replace(/\.?0+$/, '')}x`
}

function buildRateItems(): MenuItem[] {
  return RATE_PRESETS.map((rate) => ({
    key: `rate-${rate}`,
    label: formatRate(rate),
    icon: Math.abs(snapshot.value.rate - rate) < 0.001 ? 'check' : undefined,
    onClick: () => void playerStore.setRate(rate),
  }))
}

/**
 * 播放条「⋯ 更多」菜单：低频专业入口统一收拢（睡眠定时 / 倍速 / 均衡器 / 信号链），
 * 核心控制（播放 / 进度 / 音量 / 歌词 / 队列）保持平铺，降低新用户认知负担。
 * 每项仍为 1 步可达；信号链复用右面板「信息」页签（内含同款 SignalChainPanel）。
 */
function openMoreMenu(event: MouseEvent): void {
  const items: MenuItem[] = [
    {
      key: 'sleep',
      label: sleepTimer.value.active ? sleepLabel.value : t('player.sleepTimer'),
      icon: 'timer',
      children: buildSleepItems(),
    },
    {
      key: 'rate',
      label: `${t('player.playbackRate')} ${formatRate(snapshot.value.rate)}`,
      icon: 'speed',
      children: buildRateItems(),
    },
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

/* ---- Android 辅助功能面板：全部内联，不使用坐标式右键菜单 ---- */

const volumeForSlider = computed(() => snapshot.value.volume)
const { preview: volumePreview, onInput: onVolumeInput, onChange: onVolumeChange } = useVolumeSlider({
  volume: volumeForSlider,
  commit: (value) => playerStore.setVolume(value),
  onUnmute: () => {
    if (snapshot.value.muted) void playerStore.setMuted(false)
  },
})
const volumePercent = computed(() => Math.round((snapshot.value.muted ? 0 : volumePreview.value) * 100))
const volumeIcon = computed(() => (volumePreview.value < 0.5 ? 'volume-low' : 'volume-high'))

function closeExtras(): void {
  extrasPanel.value = null
}

function openMobileQueue(): void {
  closeExtras()
  togglePanelTab('queue')
}

function openMobileEq(): void {
  closeExtras()
  eqOpen.value = true
}

function setSleepPreset(minutes: number): void {
  void playerStore.setSleepTimer(minutes * 60_000, false)
  closeExtras()
}

function setSleepAfterTrack(): void {
  void playerStore.setSleepTimer(0, true)
  closeExtras()
}

function cancelSleep(): void {
  void playerStore.cancelSleepTimer()
  closeExtras()
}

function setRatePreset(rate: number): void {
  void playerStore.setRate(rate)
  closeExtras()
}

function toggleMute(): void {
  void playerStore.setMuted(!snapshot.value.muted)
}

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

function openAlbum(): void {
  if (!track.value?.albumId) return
  const id = track.value.albumId
  if (libraryStore.cueAlbums.some((album) => album.id === id)) router.push(`/cue/${id}`)
  else if (libraryStore.sacdAlbums.some((album) => album.id === id)) router.push(`/cue/${id}`)
  else router.push(`/albums/${id}`)
}

function openArtist(): void {
  const artist = track.value?.artists[0]
  if (artist) router.push(`/artists/${encodeURIComponent(artist)}`)
}
</script>

<template>
  <div class="player-bar" :class="{ 'player-bar--mobile': isMobile }">
    <!--
      Android 分层布局：
        第 1 层 曲目信息（封面 / 标题 / 收藏）
        第 2 层 进度条
        第 3 层 主传输控件，三列网格 1fr auto 1fr 保证任何屏宽下都水平居中
        第 4 层 辅助功能底部面板（歌词 / 队列 / 定时 / 倍速 / 均衡器 / 音量）
      各层独立、按钮热区 ≥44px，互不重叠。
    -->
    <template v-if="isMobile">
      <div class="player-mobile">
        <div class="player-mobile__info">
          <button
            type="button"
            class="player-mobile__cover"
            :disabled="!hasTrack"
            :title="t('player.enlargeCoverLyrics')"
            :aria-label="t('player.enlargeCoverLyricsAria')"
            @click="openNowPlaying"
          >
            <img
              v-if="hasTrack"
              class="player-mobile__cover-img"
              :src="coverUrl ?? defaultCover"
              alt=""
              draggable="false"
              loading="lazy"
              decoding="async"
            />
            <Icon v-else name="music-note" :size="20" />
          </button>
          <div class="player-mobile__text">
            <p
              class="player-mobile__title"
              :class="{ 'player-mobile__title--idle': !track }"
            >{{ track ? track.title : t('player.idle') }}</p>
            <p class="player-mobile__artist">{{ track ? track.artists.join(' / ') : '' }}</p>
          </div>
          <button
            v-if="track"
            type="button"
            class="player-mobile__touch player-mobile__favorite"
            :class="{ 'player-mobile__touch--active': isFavorite }"
            :aria-label="isFavorite ? t('player.unfavorite') : t('player.favorite')"
            :title="isFavorite ? t('player.unfavoriteHint') : t('player.favoriteHint')"
            @click="toggleFavorite"
          >
            <Icon :name="isFavorite ? 'heart-filled' : 'heart'" :size="20" />
          </button>
        </div>

        <div class="player-mobile__progress">
          <ProgressBar
            :position-ms="snapshot.positionMs"
            :duration-ms="snapshot.durationMs"
            :disabled="!hasTrack"
            @seek="onSeek"
          />
        </div>

        <div class="player-mobile__controls">
          <div class="player-mobile__side">
            <button
              type="button"
              class="player-mobile__touch"
              :aria-label="modeLabel"
              :title="modeLabel"
              @click="playerStore.cycleMode()"
            >
              <Icon :name="modeMeta.icon" :size="20" />
            </button>
          </div>
          <div class="player-mobile__transport">
            <button
              type="button"
              class="player-mobile__touch"
              :disabled="!hasTrack || inflightTransport"
              :aria-label="t('common.previous')"
              :title="t('common.previous')"
              @click="playerStore.previous()"
            >
              <Icon name="previous" :size="26" />
            </button>
            <button
              type="button"
              class="player-mobile__play"
              :disabled="(!hasTrack && !isLoading) || inflightTransport"
              :aria-label="isPlaying ? t('common.pause') : t('common.play')"
              @click="onToggle"
            >
              <Icon v-if="isLoading" name="loader" :size="24" spin />
              <Icon v-else :name="isPlaying ? 'pause' : 'play'" :size="24" />
            </button>
            <button
              type="button"
              class="player-mobile__touch"
              :disabled="!hasTrack || inflightTransport"
              :aria-label="t('common.next')"
              :title="t('common.next')"
              @click="playerStore.next()"
            >
              <Icon name="next" :size="26" />
            </button>
          </div>
          <div class="player-mobile__side player-mobile__side--end">
            <button
              type="button"
              class="player-mobile__touch"
              :class="{ 'player-mobile__touch--active': extrasPanel !== null }"
              :aria-label="t('common.more')"
              :title="t('common.more')"
              @click="extrasPanel = extrasPanel === null ? 'root' : null"
            >
              <Icon name="more-horizontal" :size="22" />
            </button>
          </div>
        </div>
      </div>

      <!-- Teleport 到 body：遮罩脱离播放条 footer 的层叠上下文，避免被裁剪。
           @pointerdown.self 关闭可规避「点开面板的同一次触摸穿透到刚插入的遮罩」。 -->
      <Teleport to="body">
        <div
          v-if="extrasPanel !== null"
          class="mobile-extras__layer"
          @pointerdown.self="closeExtras"
        >
          <section class="mobile-extras" :aria-label="t('android.ui.playbackOptions')">
        <header class="mobile-extras__header">
          <button
            v-if="extrasPanel !== 'root'"
            type="button"
            class="player-mobile__touch"
            :aria-label="t('android.ui.backToOptions')"
            :title="t('android.ui.backToOptions')"
            @click="extrasPanel = 'root'"
          >
            <Icon name="chevron-left" :size="20" />
          </button>
          <span v-else class="mobile-extras__spacer" />
          <h2 class="mobile-extras__title">
            {{
              extrasPanel === 'sleep'
                ? t('player.sleepTimer')
                : extrasPanel === 'rate'
                  ? t('player.playbackRate')
                  : extrasPanel === 'signal'
                    ? t('chain.title')
                    : t('android.ui.playbackOptions')
            }}
          </h2>
          <button
            type="button"
            class="player-mobile__touch"
            :aria-label="t('common.close')"
            :title="t('common.close')"
            @click="closeExtras"
          >
            <Icon name="close" :size="20" />
          </button>
        </header>

        <div v-if="extrasPanel === 'root'" class="mobile-extras__grid">
          <button type="button" class="mobile-extra" @click="openMobileQueue">
            <Icon name="queue" :size="22" />
            <span>{{ t('player.queuePanel') }}</span>
          </button>
          <button
            type="button"
            class="mobile-extra"
            :class="{ 'mobile-extra--active': sleepTimer.active }"
            @click="extrasPanel = 'sleep'"
          >
            <Icon name="timer" :size="22" />
            <span>{{ t('player.sleepTimer') }}</span>
          </button>
          <button
            type="button"
            class="mobile-extra"
            :class="{ 'mobile-extra--active': Math.abs(snapshot.rate - 1) > 0.001 }"
            @click="extrasPanel = 'rate'"
          >
            <Icon name="equalizer" :size="22" />
            <span>{{ formatRate(snapshot.rate) }}</span>
          </button>
          <button type="button" class="mobile-extra" @click="openMobileEq">
            <Icon name="equalizer" :size="22" />
            <span>{{ t('player.eqNonVolume') }}</span>
          </button>
          <button type="button" class="mobile-extra" @click="extrasPanel = 'signal'">
            <Icon name="info" :size="22" />
            <span>{{ t('chain.shortTitle') }}</span>
          </button>
        </div>

        <div v-else-if="extrasPanel === 'signal'" class="mobile-extras__signal">
          <SignalChainPanel :show-loudness="true" compact />
        </div>

        <div v-else-if="extrasPanel === 'sleep'" class="mobile-extras__options">
          <button
            v-for="minutes in SLEEP_PRESETS"
            :key="minutes"
            type="button"
            class="mobile-extras__option"
            @click="setSleepPreset(minutes)"
          >{{ t('player.sleepPreset', { minutes }) }}</button>
          <button type="button" class="mobile-extras__option" @click="setSleepAfterTrack">
            {{ t('player.sleepAfterTrack') }}
          </button>
          <button
            v-if="sleepTimer.active"
            type="button"
            class="mobile-extras__option"
            @click="cancelSleep"
          >{{ t('player.cancelTimer') }}</button>
        </div>

        <div v-else class="mobile-extras__options">
          <button
            v-for="rate in RATE_PRESETS"
            :key="rate"
            type="button"
            class="mobile-extras__option"
            :class="{ 'mobile-extras__option--active': Math.abs(snapshot.rate - rate) < 0.001 }"
            @click="setRatePreset(rate)"
          >{{ formatRate(rate) }}</button>
        </div>

        <div v-if="extrasPanel === 'root'" class="mobile-extras__volume">
          <div class="mobile-extras__volume-track">
            <input
              class="mobile-extras__slider"
              type="range"
              min="0"
              max="100"
              step="1"
              :value="volumePercent"
              :style="{ '--value': `${volumePercent}%` }"
              :aria-label="t('player.volume')"
              @input="onVolumeInput"
              @change="onVolumeChange"
            />
          </div>
          <button
            type="button"
            class="player-mobile__touch"
            :aria-label="snapshot.muted ? t('player.unmute') : t('player.mute')"
            :title="snapshot.muted ? t('player.unmute') : t('player.mute')"
            @click="toggleMute"
          >
            <Icon :name="snapshot.muted ? 'volume-mute' : volumeIcon" :size="20" />
          </button>
          <span class="mobile-extras__volume-value">
            {{ Math.round((snapshot.muted ? 0 : snapshot.volume) * 100) }}
          </span>
        </div>
          </section>
        </div>
      </Teleport>
    </template>

    <template v-else>
    <!-- 实验室·音频可视化：仅开启时显示一条频谱条 -->
    <AudioVisualizer v-if="showViz" />
    <!-- 左：当前曲目 -->
    <div class="now-playing">
      <button
        type="button"
        class="now-playing__cover"
        :title="t('player.enlargeCoverLyrics')"
        :aria-label="t('player.enlargeCoverLyricsAria')"
        :disabled="!hasTrack"
        @click="openNowPlaying"
      >
        <!-- 有曲目：真实封面（内嵌/边车/在线），整条链未命中时回落内置默认封面 -->
        <img
          v-if="hasTrack"
          class="now-playing__cover-img"
          :src="coverUrl ?? defaultCover"
          alt=""
          draggable="false"
        />
        <Icon v-else name="music-note" :size="20" />
      </button>
      <div class="now-playing__text">
        <div v-if="track" class="now-playing__title-row">
          <p
            class="now-playing__title"
            :class="{ 'now-playing__title--active': true }"
            :title="t('player.openAlbum')"
            @click="openAlbum"
          >
            {{ track.title }}
          </p>
          <AudioQualityBadge v-if="quality" :level="quality" :label="qualityLabel" :title="qualityTitle" class="now-playing__quality" />
        </div>
        <p v-else class="now-playing__title now-playing__title--idle">{{ t('player.idle') }}</p>
        <p v-if="track" class="now-playing__artist" @click="openArtist">
          {{ track.artists.join(' / ') }}
        </p>
      </div>
      <button
        v-if="track"
        type="button"
        class="now-playing__favorite"
        :class="{ 'now-playing__favorite--on': isFavorite }"
        :aria-label="isFavorite ? t('player.unfavorite') : t('player.favorite')"
        :title="isFavorite ? t('player.unfavoriteHint') : t('player.favoriteHint')"
        @click="toggleFavorite"
      >
        <Icon :name="isFavorite ? 'heart-filled' : 'heart'" :size="18" />
      </button>
    </div>

    <!-- 中：传输 + 进度 -->
    <div class="transport">
      <div class="transport__buttons">
        <button
          type="button"
          class="transport__mode"
          :aria-label="modeLabel"
          :title="modeLabel"
          @click="openModeMenu($event)"
        >
          <Icon :name="modeMeta.icon" :size="17" />
        </button>
        <button
          type="button"
          class="transport__skip"
          :aria-label="t('common.previous')"
          :title="t('common.previous')"
          :disabled="!hasTrack || inflightTransport"
          @click="playerStore.previous()"
        >
          <Icon name="previous" :size="20" />
        </button>
        <button
          type="button"
          class="transport__play"
          :aria-label="isPlaying ? t('common.pause') : t('common.play')"
          :disabled="(!hasTrack && !isLoading) || inflightTransport"
          @click="onToggle"
        >
          <Icon v-if="isLoading" name="loader" :size="20" spin />
          <Icon v-else :name="isPlaying ? 'pause' : 'play'" :size="20" />
        </button>
        <button
          type="button"
          class="transport__skip"
          :aria-label="t('common.next')"
          :title="t('common.next')"
          :disabled="!hasTrack || inflightTransport"
          @click="playerStore.next()"
        >
          <Icon name="next" :size="20" />
        </button>
      </div>
      <div class="transport__timeline">
        <ProgressBar
          :position-ms="snapshot.positionMs"
          :duration-ms="snapshot.durationMs"
          :disabled="!hasTrack"
          @seek="onSeek"
        />
      </div>
    </div>

    <!-- 右：桌面歌词 / 面板 + 音量 -->
    <div class="player-bar__side">
      <button
        type="button"
        class="side-btn"
        :class="{ 'side-btn--active': isDesktopLyricsVisible }"
        :aria-label="t('player.desktopLyrics')"
        :title="isDesktopLyricsVisible ? t('player.desktopLyricsHide') : t('player.desktopLyricsShow')"
        @click="toggleDesktopLyrics"
      >
        <Icon name="captions" :size="18" />
      </button>
      <button
        type="button"
        class="side-btn"
        :class="{ 'side-btn--active': isPanelOpen && panelTab === 'queue' }"
        :aria-label="t('player.queuePanel')"
        :title="t('player.queuePanelHint')"
        @click="togglePanelTab('queue')"
      >
        <Icon name="queue" :size="18" />
      </button>
      <button
        type="button"
        class="side-btn"
        :class="{
          'side-btn--active':
            sleepTimer.active || Math.abs(snapshot.rate - 1) > 0.001 || eqOpen,
        }"
        :aria-label="t('player.moreMenu')"
        :title="t('player.moreMenuHint')"
        @click="openMoreMenu($event)"
      >
        <Icon name="more-horizontal" :size="18" />
      </button>
      <VolumeControl />
    </div>

    </template>

    <EqPanel v-if="eqOpen" :open="eqOpen" @close="eqOpen = false" />
  </div>
</template>

<style scoped>
.player-bar {
  display: grid;
  grid-template-columns: minmax(200px, 1fr) minmax(0, 560px) minmax(200px, 1fr);
  align-items: center;
  gap: var(--space-4);
  height: 100%;
  padding: 0 var(--space-4);
  background-color: var(--color-bg-elevated);
  /* 封面皮肤：右缘极淡主色染（--color-cover-wash 默认透明） */
  background-image: radial-gradient(
    70% 220% at 100% 0%,
    var(--color-cover-wash, transparent),
    transparent 60%
  );
}

/* ---- 当前曲目 ---- */
.now-playing {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  min-width: 0;
}

.now-playing__cover {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-cover-md);
  height: var(--size-cover-md);
  flex: 0 0 auto;
  padding: 0;
  overflow: hidden;
  color: var(--color-text-tertiary);
  background: var(--color-cover-placeholder);
  border: none;
  border-radius: var(--radius-sm);
  cursor: pointer;
  /* 封面取色开启时，封面周围晕染当前曲目主色（--color-cover-accent-glow 由 useCoverTheme 注入） */
  box-shadow: 0 0 0 1px var(--color-border-subtle),
    0 4px 16px -4px var(--color-cover-accent-glow, transparent);
  transition: transform 0.12s ease, box-shadow 0.12s ease;
}

.now-playing__cover:hover:not(:disabled) {
  transform: scale(1.05);
  box-shadow: var(--shadow-elevation-2);
}

.now-playing__cover:disabled {
  cursor: default;
}

.now-playing__cover-img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.now-playing__text {
  flex: 1 1 auto;
  min-width: 0;
}

.now-playing__title {
  margin: 0;
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
  cursor: pointer;
}

.now-playing__title-row {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.now-playing__quality {
  flex: 0 0 auto;
}

.now-playing__title--active {
  color: var(--color-brand);
}

.now-playing__title--active:hover {
  color: var(--color-brand-hover);
}

.now-playing__title--idle {
  color: var(--color-text-tertiary);
  font-weight: var(--font-weight-regular);
  cursor: default;
}

.now-playing__artist {
  margin: 2px 0 0;
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
  cursor: pointer;
}

.now-playing__artist:hover {
  color: var(--color-text-primary);
}

.now-playing__favorite {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  color: var(--color-text-tertiary);
  border-radius: var(--radius-sm);
}

.now-playing__favorite:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.now-playing__favorite--on {
  color: var(--color-brand);
}

/* ---- 传输区 ---- */
.transport {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--space-1);
  min-width: 0;
}

.transport__buttons {
  display: flex;
  align-items: center;
  gap: var(--space-2);
}

.transport__mode,
.transport__skip {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  color: var(--color-text-secondary);
  border-radius: var(--radius-sm);
}

.transport__mode:hover,
.transport__skip:hover:not(:disabled) {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.transport__skip:disabled {
  color: var(--color-text-disabled);
}

.transport__play {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 40px;
  height: 40px;
  color: var(--color-on-brand);
  background-color: var(--color-brand-solid);
  border-radius: var(--radius-full);
}

.transport__play:hover:not(:disabled) {
  background-color: var(--color-brand-hover);
}

.transport__play:disabled {
  background-color: var(--color-bg-hover);
  color: var(--color-text-disabled);
}

.transport__timeline {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 1px;
  align-self: stretch;
  min-width: 0;
}

.transport__timeline :deep(.progress) {
  align-self: stretch;
}

/* ---- 右侧 ---- */
.player-bar__side {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: var(--space-1);
  min-width: 0;
}

.side-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  color: var(--color-text-secondary);
  border-radius: var(--radius-sm);
}

.side-btn:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-hover);
}

.side-btn--active {
  color: var(--color-brand);
}

/* ---- Android 分层播放条 ---- */
.player-bar--mobile {
  display: block;
  height: 100%;
  padding: var(--space-2) var(--space-3);
  background-image: none;
}

.player-mobile {
  display: grid;
  grid-template-rows: auto auto minmax(0, 1fr);
  gap: var(--space-2);
  height: 100%;
  min-width: 0;
}

/* 第 1 层：曲目信息 */
.player-mobile__info {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  min-width: 0;
}

.player-mobile__cover {
  display: flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: var(--pb-mobile-cover, 48px);
  height: var(--pb-mobile-cover, 48px);
  padding: 0;
  overflow: hidden;
  color: var(--color-text-tertiary);
  background: var(--color-cover-placeholder);
  border: none;
  border-radius: var(--radius-sm);
  cursor: pointer;
}
/* 车机 / 平板：封面放大到 64px（热区 + 可读性兼顾） */
@media (hover: none) and (min-width: 720px) {
  .player-mobile__cover { --pb-mobile-cover: 64px; }
}

.player-mobile__cover:disabled {
  cursor: default;
}

.player-mobile__cover-img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.player-mobile__text {
  flex: 1 1 auto;
  min-width: 0;
}

.player-mobile__title {
  margin: 0;
  overflow: hidden;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-medium);
  color: var(--color-brand);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.player-mobile__title--idle {
  color: var(--color-text-tertiary);
  font-weight: var(--font-weight-regular);
}

.player-mobile__artist {
  margin: 2px 0 0;
  overflow: hidden;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.player-mobile__favorite {
  flex: 0 0 auto;
}

/* 第 2 层：进度条独占一行，不与任何按钮争热区 */
.player-mobile__progress {
  display: flex;
  align-items: center;
  min-width: 0;
}

.player-mobile__progress :deep(.progress) {
  width: 100%;
}

/* 第 3 层：1fr / auto / 1fr —— 中间列恒定位于容器中轴 */
.player-mobile__controls {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
  align-items: center;
  width: 100%;
  min-width: 0;
}

.player-mobile__side {
  display: flex;
  align-items: center;
  justify-content: flex-start;
  min-width: 0;
}

.player-mobile__side--end {
  justify-content: flex-end;
}

.player-mobile__transport {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: clamp(var(--space-2), 3vw, var(--space-5));
}

.player-mobile__touch {
  display: flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 44px;
  height: 44px;
  color: var(--color-text-secondary);
  background-color: transparent;
  border: none;
  border-radius: var(--radius-sm);
  cursor: pointer;
}

.player-mobile__touch:active {
  background-color: var(--color-bg-hover);
}

.player-mobile__touch:disabled {
  color: var(--color-text-disabled);
  cursor: default;
}

.player-mobile__touch--active {
  color: var(--color-brand);
}

.player-mobile__touch:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px var(--color-focus-ring);
}

.player-mobile__play {
  display: flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 52px;
  height: 52px;
  color: var(--color-on-brand);
  background-color: var(--color-brand-solid);
  border: none;
  border-radius: var(--radius-full);
  cursor: pointer;
}

.player-mobile__play:disabled {
  color: var(--color-text-disabled);
  background-color: var(--color-bg-hover);
}

.player-mobile__play:focus-visible {
  outline: none;
  box-shadow: 0 0 0 3px var(--color-focus-ring);
}

/* 第 4 层：辅助功能面板，Teleport 到 body 后置于播放条上方、不覆盖主控件 */
.mobile-extras__layer {
  position: fixed;
  inset: 0;
  z-index: calc(var(--z-titlebar, 40) + 5);
  display: flex;
  align-items: flex-end;
  justify-content: center;
  padding: 0 var(--app-inset-right, 0px)
    calc(var(--app-playerbar-h) + var(--app-inset-bottom, 16px)) var(--app-inset-left, 0px);
  background-color: color-mix(in srgb, var(--color-bg-base) 70%, transparent);
}

.mobile-extras {
  width: 100%;
  max-height: 60vh;
  overflow-y: auto;
  padding: var(--space-3);
  background-color: var(--color-bg-elevated);
  border-top: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-lg, 12px) var(--radius-lg, 12px) 0 0;
  box-shadow: var(--shadow-elevation-2);
}

.mobile-extras__header {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-height: 48px;
}

.mobile-extras__spacer {
  width: 44px;
  flex: 0 0 auto;
}

.mobile-extras__title {
  flex: 1 1 auto;
  min-width: 0;
  margin: 0;
  font-size: var(--font-size-sm);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
  text-align: center;
}

.mobile-extras__grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(88px, 1fr));
  gap: var(--space-2);
  padding: var(--space-2) 0;
}

.mobile-extra {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
  min-height: 76px;
  padding: var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  cursor: pointer;
  overflow-wrap: anywhere;
  text-align: center;
}

.mobile-extra:active {
  background-color: var(--color-bg-hover);
}

.mobile-extra--active {
  color: var(--color-brand);
  border-color: var(--color-brand);
}

.mobile-extras__options {
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  padding: var(--space-2) 0;
}

.mobile-extras__option {
  min-height: 48px;
  padding: var(--space-2) var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
  text-align: left;
  background-color: transparent;
  border: none;
  border-radius: var(--radius-sm);
  cursor: pointer;
}

.mobile-extras__option:active {
  background-color: var(--color-bg-hover);
}

.mobile-extras__option--active {
  color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.mobile-extras__signal {
  padding: var(--space-2) 0;
}

.mobile-extras__volume {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--space-3);
  padding-top: var(--space-2);
  border-top: 1px solid var(--color-border-subtle);
}

/* 竖向音量：range 旋转 -90°，外层固定尺寸避免旋转元素撑开布局 */
.mobile-extras__volume-track {
  position: relative;
  width: 24px;
  height: 132px;
  flex: 0 0 auto;
}

.mobile-extras__slider {
  position: absolute;
  top: 50%;
  left: 50%;
  width: 132px;
  height: 24px;
  margin: 0;
  transform: translate(-50%, -50%) rotate(-90deg);
  appearance: none;
  -webkit-appearance: none;
  background: transparent;
  accent-color: var(--color-brand);
}

.mobile-extras__slider::-webkit-slider-runnable-track {
  height: 6px;
  border-radius: var(--radius-full);
  background: linear-gradient(
    to right,
    var(--color-brand) 0%,
    var(--color-brand) var(--value, 50%),
    var(--color-bg-hover) var(--value, 50%),
    var(--color-bg-hover) 100%
  );
}

.mobile-extras__slider::-webkit-slider-thumb {
  width: 18px;
  height: 18px;
  margin-top: -6px;
  appearance: none;
  -webkit-appearance: none;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}

.mobile-extras__slider::-moz-range-track {
  height: 6px;
  border-radius: var(--radius-full);
  background-color: var(--color-bg-hover);
}

.mobile-extras__slider::-moz-range-progress {
  height: 6px;
  border-radius: var(--radius-full);
  background-color: var(--color-brand);
}

.mobile-extras__slider::-moz-range-thumb {
  width: 18px;
  height: 18px;
  border: none;
  background-color: var(--color-brand);
  border-radius: var(--radius-full);
}

.mobile-extras__volume-value {
  flex: 0 0 auto;
  min-width: 28px;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  text-align: center;
}

/* 横屏手机：播放条收窄为单排——信息 / 进度 / 传输并排，
   避免 160px 高条挤占本已稀缺的竖向空间（与 .app-shell--mobile 横屏高度对应）。 */
@media (orientation: landscape) and (max-height: 520px) {
  .player-bar--mobile .player-mobile {
    display: flex;
    align-items: center;
    gap: var(--space-3);
    grid-template-rows: none;
  }

  .player-bar--mobile .player-mobile__info {
    flex: 1 1 200px;
    min-width: 0;
  }

  .player-bar--mobile .player-mobile__progress {
    flex: 2 1 auto;
    min-width: 0;
  }

  .player-bar--mobile .player-mobile__controls {
    flex: 0 0 auto;
  }

  /* 横屏播放条已收窄，底部操作面板避让高度同步下调 */
  .mobile-extras__layer {
    padding-bottom: calc(104px + var(--app-inset-bottom, 16px));
  }
}
</style>
