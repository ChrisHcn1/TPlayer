<script setup lang="ts">
/**
 * 曲目行（DESIGN §4.5）
 *
 * 列（固定 8 条轨道，隐藏 = 轨道塌缩为 0px）：
 * 选择框 40 · 序号 40 · 标题（弹性）· 艺术家 2fr · 专辑 2fr · 格式 76 · 时长 64 · 更多 40
 * 单元格**始终渲染**：网格是顺序自动放置，删掉某个单元格会让后续列整体左移、与表头错位。
 * 状态：default / hover / selected / playing（左缘 3px 指示条 + 均衡器）；
 * 交互：双击播放、勾选多选（Shift 连选由 TrackList 处理）、右键菜单、更多按钮。
 */
import { computed, onMounted } from 'vue'

import type { Track } from '../../types'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'
import StarRating from '../common/StarRating.vue'
import AudioQualityBadge from '../common/AudioQualityBadge.vue'
import { useLibraryStore } from '../../stores/library'
import { classifyQuality, qualityChainDescKey, QUALITY_LEVELS } from '../../services/audio-quality'
import { useLyricsMetadata } from '../../lab/features/lyrics-metadata'
import { useMetaRetryStore } from '../../stores/metaRetry'
import { useSettingsStore } from '../../stores/settings'
import { useAmberUi } from '../../composables/useAmberUi'
import { formatLabel, isDsdTrack } from '../../composables/useFormatChip'
import { useTrackColumns } from '../../composables/useTrackColumns'
import { useTrackCover } from '../../composables/useTrackCover'
import defaultCover from '../../assets/default-cover.svg'

interface Props {
  track: Track
  /** 基于 1 的展示序号（内部转 index 文本） */
  displayIndex: number
  selected: boolean
  /** 当前曲目 id 等于本行（无论是否在播放） */
  isCurrent: boolean
  isPlaying: boolean
  showArtist?: boolean
  showAlbum?: boolean
  /** 分轨专辑行：展示该轨在整盘中的起止时间提示等（预留） */
}

const props = withDefaults(defineProps<Props>(), {
  showArtist: true,
  showAlbum: true,
})

const emit = defineEmits<{
  (e: 'dblplay', track: Track): void
  (e: 'toggle-select', track: Track, event: MouseEvent): void
  (e: 'row-click', track: Track, event: MouseEvent): void
  (e: 'context-menu', track: Track, event: MouseEvent): void
}>()

const libraryStore = useLibraryStore()

// 琥珀金界面（amber-ui）：格式徽标列（专辑与时长之间）。关闭开关时单元格不渲染、
// amber 网格类不生效，行结构与原界面逐字节一致。
const amberOn = useAmberUi()
const formatText = computed(() => formatLabel(props.track))
const isDsd = computed(() => isDsdTrack(props.track))

/** 列宽塌缩样式：用户隐藏的列 + 本视图不展示的列（如专辑页隐藏专辑列） */
const { hiddenStyle } = useTrackColumns()
const rowStyle = computed(() => {
  const style: Record<string, string> = { ...hiddenStyle.value }
  if (!props.showArtist) style['--tc-artist'] = '0px'
  if (!props.showAlbum) style['--tc-album'] = '0px'
  return style
})

/** 就地打分：复用 libraryStore 的乐观更新（点当前星级清除） */
function onRatingChange(rating: number | null): void {
  void libraryStore.setRating(props.track.id, rating)
}

// 实验室：歌词边车元数据补全（开启后，曲目渲染时按需回填未知艺术家/专辑）
useLyricsMetadata(() => props.track?.id)

// 实验室·元数据补全：单曲识别记录（列表内展示「已识别」标记）
const metaRetry = useMetaRetryStore()
const retryRecord = computed(() => metaRetry.recordOf(props.track.id))
const retryStatusText = computed(() => {
  const rec = retryRecord.value
  if (!rec) return ''
  return rec.status === 'ok'
    ? t('track.retryOk')
    : rec.status === 'failed'
      ? t('track.retryFailed')
      : t('track.retryUnchanged')
})
/** 标记文案：状态 + 识别时间（HH:MM），完整时间与详情见悬停提示 */
const retryBadgeText = computed(() => {
  const rec = retryRecord.value
  if (!rec) return ''
  const time = rec.at.length >= 16 ? rec.at.slice(11, 16) : rec.at
  return `${retryStatusText.value} ${time}`
})
const retryBadgeTitle = computed(() => {
  const rec = retryRecord.value
  if (!rec) return ''
  return t('track.retryBadgeTitle', {
    time: rec.at,
    status: retryStatusText.value,
    detail: rec.detail,
  })
})
onMounted(() => {
  void metaRetry.ensureLoaded()
})

// 音质分级标识：依据格式 / 比特率 / 采样率 / SACD-DSD 归类；标准音质不展示。
// 受全局「显示音质标识」开关控制，关闭后隐藏（状态已持久化）。
const settingsStore = useSettingsStore()
const quality = computed(() => {
  if (!settingsStore.showAudioQuality) return null
  const q = classifyQuality(props.track)
  return q && q !== 'standard' ? q : null
})
const qualityTitle = computed(() => {
  if (!quality.value) return ''
  const desc = t(QUALITY_LEVELS[quality.value].descKey)
  const chain = t(`chain.path.${qualityChainDescKey(props.track)}`)
  return `${desc} · ${chain}`
})

const durationText = computed(() => {
  const totalSeconds = Math.round(props.track.duration)
  const minutes = Math.floor(totalSeconds / 60)
  const seconds = totalSeconds % 60
  return `${minutes}:${seconds.toString().padStart(2, '0')}`
})

function onCheckboxClick(event: MouseEvent): void {
  emit('toggle-select', props.track, event)
}

/** 每行用 track id 加载小封面（与播放条 / 放大层共享同一张缓存）；封面开关关闭时不发起加载 */
const showCover = computed(() => settingsStore.showTrackCover !== false)
const { coverUrl: rowCover } = useTrackCover(() => (showCover.value ? props.track.id : undefined))
</script>

<template>
  <div
    class="track-row"
    :class="{
      'track-row--selected': selected,
      'track-row--current': isCurrent,
      'track-row--playing': isPlaying,
      'track-row--amber': amberOn,
    }"
    :style="rowStyle"
    role="row"
    @click="emit('row-click', track, $event)"
    @dblclick="emit('dblplay', track)"
    @contextmenu="emit('context-menu', track, $event)"
  >
    <span class="track-row__indicator" aria-hidden="true"></span>

    <div class="track-row__check">
      <button
        type="button"
        class="track-row__checkbox"
        :class="{ 'track-row__checkbox--checked': selected }"
        role="checkbox"
        :aria-checked="selected"
        :aria-label="selected ? t('track.deselect') : t('track.select')"
        :tabindex="selected ? 0 : -1"
        @click.stop="onCheckboxClick($event)"
      >
        <Icon v-if="selected" name="check" :size="12" />
      </button>
    </div>

    <div class="track-row__index">
      <span class="track-row__index-num u-tabular">{{ displayIndex }}</span>
      <Icon name="play" :size="14" class="track-row__index-play" />
      <span v-if="isCurrent" class="track-row__equalizer" aria-hidden="true">
        <span></span><span></span><span></span>
      </span>
    </div>

    <div class="track-row__title">
      <div v-if="showCover" class="track-row__cover" aria-hidden="true">
        <img
          :src="rowCover ?? defaultCover"
          alt=""
          loading="lazy"
          draggable="false"
        />
      </div>
      <span class="track-row__title-text" :class="{ 'track-row__title-text--current': isCurrent }">
        {{ track.title }}
      </span>
      <AudioQualityBadge v-if="quality" :level="quality" :title="qualityTitle" class="track-row__quality" />
      <StarRating
        class="track-row__rating"
        :value="track.rating"
        :size="12"
        @change="onRatingChange"
      />
      <span
        v-if="retryRecord"
        class="track-row__retry-badge"
        :class="`track-row__retry-badge--${retryRecord.status}`"
        :title="retryBadgeTitle"
        >{{ retryBadgeText }}</span
      >
    </div>

    <div class="track-row__artist">
      <span class="u-truncate">{{ track.artists.join(' / ') }}</span>
    </div>

    <div class="track-row__album">
      <span class="u-truncate">{{ track.album }}</span>
    </div>

    <!-- 琥珀金界面：格式徽标列（DSD 金色 chip，其余灰色小 chip）。
         非琥珀界面下由 --tc-format 默认 0px 塌缩，单元格仍占轨道。 -->
    <div class="track-row__format">
      <span
        v-if="formatText"
        class="track-row__format-chip"
        :class="{ 'track-row__format-chip--dsd': isDsd }"
        >{{ formatText }}</span
      >
    </div>

    <div class="track-row__duration u-tabular">{{ durationText }}</div>

    <div class="track-row__actions">
      <button
        type="button"
        class="track-row__more"
        :aria-label="t('track.moreActions')"
        @click.stop="emit('context-menu', track, $event)"
      >
        <Icon name="more-horizontal" :size="16" />
      </button>
    </div>
  </div>
</template>

<style scoped>
.track-row {
  position: relative;
  display: grid;
  /* 固定 8 条轨道：隐藏一列 = 把对应的 --tc-* 变成 0px（用户显隐走内联样式、
     自适应收起走下方容器查询），单元格始终渲染，行与表头不会因删格子而错位。 */
  grid-template-columns:
    var(--tc-check, 40px) var(--tc-index, 40px) var(--tc-title, minmax(0, 3fr))
    var(--tc-artist, minmax(0, 2fr)) var(--tc-album, minmax(0, 2fr)) var(--tc-format, 0px)
    var(--tc-duration, 64px) var(--tc-actions, 40px);
  align-items: center;
  min-height: var(--size-row-h);
  padding: 0 var(--space-2) 0 var(--space-1);
  border-radius: var(--radius-sm);
  cursor: default;
}

/* 琥珀金界面（amber-ui）：格式列 76px（专辑与时长之间）。关闭开关时该宽度回落为 0px。 */
.track-row--amber {
  --tc-format: 76px;
}

/* 轨道塌缩到 0px 时内容不得溢出到相邻列 */
.track-row > div {
  min-width: 0;
  overflow: hidden;
}

.track-row__format {
  display: flex;
  align-items: center;
  min-width: 0;
  padding-right: var(--space-2);
}

.track-row__format-chip {
  max-width: 100%;
  padding: 0 6px;
  overflow: hidden;
  font-size: 10px;
  line-height: 16px;
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs);
}

.track-row__format-chip--dsd {
  font-weight: var(--font-weight-medium);
  color: var(--q-dsd-fg, #ffffff);
  background: var(--q-dsd-bg, #722ed1);
  border-color: transparent;
}

/* 自适应收列（容器查询：以曲目列表实际宽度为基准，非视口宽度）。
   收窄时按优先级依次把轨道宽度置 0：格式 → 专辑 → 时长 → 艺术家，变宽时按
   相反顺序自动恢复；标题列始终保留最小可读宽度 180px。
   用户手动隐藏的列由内联 --tc-* 控制，权重高于这里，不会被重新打开。 */
@container (max-width: 900px) {
  .track-row {
    --tc-title: minmax(180px, 3fr);
    --tc-format: 0px;
  }
}

@container (max-width: 800px) {
  .track-row {
    --tc-album: 0px;
  }
}

@container (max-width: 680px) {
  .track-row {
    --tc-duration: 0px;
  }
}

@container (max-width: 560px) {
  .track-row {
    --tc-artist: 0px;
  }
}

@container (max-width: 460px) {
  /* 极窄（手机）：选择框与序号让位，标题仍占满剩余宽度 */
  .track-row {
    --tc-check: 0px;
    --tc-index: 0px;
    --tc-title: minmax(0, 1fr);
  }
}

/* 左缘播放指示条 */
.track-row__indicator {
  position: absolute;
  left: 0;
  top: 50%;
  width: 3px;
  height: 0;
  border-radius: var(--radius-full);
  background-color: var(--color-brand);
  transform: translateY(-50%);
  transition: height var(--transition-colors);
}

.track-row--current .track-row__indicator {
  height: 16px;
}

.track-row:hover {
  background-color: var(--color-bg-hover);
}

.track-row--selected {
  background-color: var(--color-bg-selected);
}

.track-row--selected:hover {
  background-color: var(--color-bg-active);
}

/* 选择框 */
.track-row__check,
.track-row__index {
  display: flex;
  align-items: center;
  justify-content: center;
}

.track-row__checkbox {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  color: transparent;
  background: transparent;
  border: 1px solid var(--color-border-strong);
  border-radius: var(--radius-xs);
  opacity: 0;
  transition:
    opacity var(--transition-colors),
    background-color var(--transition-colors),
    border-color var(--transition-colors);
}

.track-row:hover .track-row__checkbox,
.track-row--selected .track-row__checkbox,
.track-row__checkbox:focus-visible {
  opacity: 1;
}

.track-row__checkbox--checked {
  opacity: 1;
  color: var(--color-on-brand);
  background-color: var(--color-brand-solid);
  border-color: var(--color-brand-solid);
}

/* 序号 / 悬停播放 / 均衡器三态切换 */
.track-row__index {
  position: relative;
  color: var(--color-text-tertiary);
  font-size: var(--font-size-sm);
}

.track-row__index-play {
  position: absolute;
  color: var(--color-text-primary);
  opacity: 0;
}

.track-row:hover .track-row__index-num,
.track-row--current .track-row__index-num {
  opacity: 0;
}

.track-row:hover .track-row__index-play {
  opacity: 1;
}

.track-row--current .track-row__index-play {
  opacity: 0;
}

.track-row__title-text--current {
  color: var(--color-brand);
}

.track-row--current .track-row__index {
  color: var(--color-brand);
}

/* 均衡器（播放中） */
.track-row__equalizer {
  position: absolute;
  display: flex;
  align-items: flex-end;
  gap: 2px;
  height: 14px;
}

.track-row__equalizer span {
  width: 3px;
  height: 100%;
  background-color: var(--color-brand);
  border-radius: 1px;
  animation: eq-bounce 0.9s ease-in-out infinite;
  transform-origin: bottom;
}

.track-row__equalizer span:nth-child(1) {
  animation-delay: -0.4s;
}
.track-row__equalizer span:nth-child(2) {
  animation-delay: -0.2s;
}
.track-row__equalizer span:nth-child(3) {
  animation-delay: -0.6s;
}

.track-row:not(.track-row--playing) .track-row__equalizer span {
  animation-play-state: paused;
  transform: scaleY(0.4);
}

@keyframes eq-bounce {
  0%,
  100% {
    transform: scaleY(0.35);
  }
  50% {
    transform: scaleY(1);
  }
}

/* 文本列 */
.track-row__title {
  display: flex;
  align-items: center;
  justify-content: flex-start;
  gap: var(--space-2);
  min-width: 0;
  padding-right: var(--space-2);
}

.track-row__title-text,
.track-row__artist span,
.track-row__album span {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 每行封面缩略图（100% 同专辑共享解码、lazy load 避免长列表抖动） */
.track-row__cover {
  flex: none;
  width: var(--row-cover-size, 36px);
  height: var(--row-cover-size, 36px);
  overflow: hidden;
  border-radius: var(--radius-sm);
  background: var(--color-bg-secondary);
}
.track-row__cover img {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
  /* 小尺寸缩略图抗锯齿；默认值在高 DPI 屏幕上边缘易糊 */
  image-rendering: -webkit-optimize-contrast;
}
/* 车机 / 平板（hover:none 且 min-width ≥ 720px）加大封面热区 */
@media (hover: none) and (min-width: 720px) {
  .track-row__cover { --row-cover-size: 52px; }
}
@media (hover: none) and (min-width: 1080px) {
  .track-row__cover { --row-cover-size: 64px; }
}

.track-row__title-text {
  flex: 0 1 auto;
  min-width: 0;
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
}

/* 音质标识紧贴标题，随标题长短自适应，不再被拉伸到列右缘 */
.track-row__quality {
  align-self: center;
}

/* 就地打分：默认半透明避免抢眼，悬停整行时完全显示；点击不触发行选中/播放 */
.track-row__rating {
  align-self: center;
  opacity: 0.35;
  transition: opacity var(--transition-colors);
}
.track-row:hover .track-row__rating,
.track-row__rating:focus-within {
  opacity: 1;
}

/* 窄屏（视口）附加：标题列空间有限时隐藏就地打分（仍可在右面板/信息页打分）。
   该规则不涉及列网格，与容器查询的字段收放互不冲突。 */
@media (max-width: 720px) {
  .track-row__rating {
    display: none;
  }
}

/* 单曲识别标记（悬停查看识别时间 / 状态 / 变更详情） */
.track-row__retry-badge {
  flex: none;
  padding: 0 5px;
  font-size: 10px;
  line-height: 15px;
  white-space: nowrap;
  color: var(--color-text-secondary);
  border: 1px solid var(--color-border-strong);
  border-radius: var(--radius-xs);
  cursor: help;
}

.track-row__retry-badge--ok {
  color: var(--color-brand);
  border-color: var(--color-brand);
}

.track-row__retry-badge--failed {
  color: var(--color-danger);
  border-color: var(--color-danger);
}

.track-row__artist,
.track-row__album {
  min-width: 0;
  padding-right: var(--space-3);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}

.track-row__duration {
  font-size: var(--font-size-sm);
  color: var(--color-text-tertiary);
  text-align: right;
}

/* 更多按钮 */
.track-row__actions {
  display: flex;
  align-items: center;
  justify-content: center;
}

.track-row__more {
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--size-control-h);
  height: var(--size-control-h);
  color: var(--color-text-secondary);
  border-radius: var(--radius-sm);
  opacity: 0;
  transition: opacity var(--transition-colors);
}

.track-row:hover .track-row__more,
.track-row--selected .track-row__more {
  opacity: 1;
}

.track-row__more:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-active);
}

/* 触摸设备（无 hover）：始终显示「更多」操作按钮并放大热区，
   否则靠 hover 显隐的上下文菜单在 Android 上完全不可达。 */
@media (hover: none) {
  .track-row__more {
    opacity: 1;
    width: 40px;
    height: 40px;
  }
}
</style>
