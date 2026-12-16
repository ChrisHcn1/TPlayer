<script setup lang="ts">
/**
 * 曲目列表表头（DESIGN §4.6）：与 TrackRow 同列网格；sticky 置顶；
 * 全选三态复选框；标题/艺术家/专辑/时长可排序。
 */
import { computed } from 'vue'

import Icon from '../common/Icon.vue'
import { t } from '../../i18n'
import { useAmberUi } from '../../composables/useAmberUi'
import { useTrackColumns, TRACK_COLUMN_DEFS } from '../../composables/useTrackColumns'
import { useContextMenu, type MenuItem } from '../../composables/useContextMenu'
import { useSettingsStore } from '../../stores/settings'

// 琥珀金界面（amber-ui）：格式列表头（与 TrackRow 的格式列同列）
const amberOn = useAmberUi()

export type TrackSortField = 'title' | 'artist' | 'album' | 'duration'
export type SortDirection = 'asc' | 'desc'

interface Props {
  showArtist?: boolean
  showAlbum?: boolean
  allSelected: boolean
  partial: boolean
  sortField: TrackSortField | null
  sortDir: SortDirection
  trackCount: number
}

const props = withDefaults(defineProps<Props>(), {
  showArtist: true,
  showAlbum: true,
})

const emit = defineEmits<{
  (e: 'toggle-all'): void
  (e: 'sort', field: TrackSortField): void
}>()

function sortIconFor(field: TrackSortField, sortField: TrackSortField | null, sortDir: SortDirection): string {
  if (field !== sortField) return 'arrow-up-down'
  return sortDir === 'asc' ? 'arrow-up' : 'arrow-down'
}

// ---- 列显隐（#218）：与 TrackRow 同源的 --tc-* 内联变量 -----------------
// 用户隐藏的列以 0px 内联变量塌缩轨道（内联权重最高，容器查询无法重新打开）；
// 视图级 showArtist/showAlbum 与用户显隐叠加生效。全部单元格始终渲染，
// 轨道塌缩即隐藏——删格子会让后续列整体左移、与行错位。
const { columns, hiddenStyle, allVisible, toggleTrackColumn, resetTrackColumns } = useTrackColumns()
const { open: openMenu } = useContextMenu()
const settingsStore = useSettingsStore()

const headerStyle = computed<Record<string, string>>(() => {
  const style: Record<string, string> = { ...hiddenStyle.value }
  if (!props.showArtist) style['--tc-artist'] = '0px'
  if (!props.showAlbum) style['--tc-album'] = '0px'
  return style
})

/** 表头右端「列显示」菜单：勾选 = 显示；存在隐藏列时附「重置」项 */
function openColumnsMenu(event: MouseEvent): void {
  const items: MenuItem[] = [
    // 封面在标题列内（非独立网格列），与设置页「曲目封面」共用同一开关
    {
      key: 'cover',
      label: t('track.cover'),
      icon: settingsStore.showTrackCover !== false ? 'check' : undefined,
      onClick: () => void settingsStore.setShowTrackCover(settingsStore.showTrackCover === false),
    },
    { divider: true },
  ]
  items.push(...TRACK_COLUMN_DEFS.map((def) => ({
    key: def.key,
    label: t(def.labelKey),
    icon: columns.value[def.key] ? 'check' : undefined,
    onClick: () => toggleTrackColumn(def.key),
  })))
  if (!allVisible.value || settingsStore.showTrackCover === false) {
    items.push(
      { divider: true },
      { key: 'reset', label: t('common.reset'), onClick: resetTrackColumns },
    )
  }
  openMenu(event, items, t('track.columnsMenu'))
}
</script>

<template>
  <div
    class="track-header"
    :class="{ 'track-header--amber': amberOn }"
    :style="headerStyle"
    role="row"
  >
    <div class="track-header__check">
      <button
        type="button"
        class="track-header__checkbox"
        :class="{
          'track-header__checkbox--checked': allSelected,
          'track-header__checkbox--partial': partial,
        }"
        role="checkbox"
        :aria-checked="allSelected ? 'true' : partial ? 'mixed' : 'false'"
        :aria-label="allSelected ? t('track.deselectAll') : t('track.selectAll')"
        :disabled="trackCount === 0"
        @click="emit('toggle-all')"
      >
        <Icon v-if="allSelected" name="check" :size="12" />
        <span v-else-if="partial" class="track-header__checkbox-dash" aria-hidden="true"></span>
      </button>
    </div>
    <div class="track-header__index">#</div>

    <button type="button" class="track-header__cell track-header__cell--title" @click="emit('sort', 'title')">
      <span>{{ t('track.title') }}</span>
      <Icon :name="sortIconFor('title', sortField, sortDir)" :size="13" />
    </button>

    <button
      type="button"
      class="track-header__cell track-header__cell--artist"
      @click="emit('sort', 'artist')"
    >
      <span>{{ t('track.artist') }}</span>
      <Icon :name="sortIconFor('artist', sortField, sortDir)" :size="13" />
    </button>

    <button
      type="button"
      class="track-header__cell track-header__cell--album"
      @click="emit('sort', 'album')"
    >
      <span>{{ t('track.album') }}</span>
      <Icon :name="sortIconFor('album', sortField, sortDir)" :size="13" />
    </button>

    <!-- 格式列表头（不可排序）：经典界面无文案、轨道 0px；琥珀金界面显示文案 -->
    <div class="track-header__format">{{ amberOn ? t('track.format') : '' }}</div>

    <button
      type="button"
      class="track-header__cell track-header__cell--duration"
      @click="emit('sort', 'duration')"
    >
      <Icon :name="sortIconFor('duration', sortField, sortDir)" :size="13" />
    </button>

    <div class="track-header__spacer">
      <button
        type="button"
        class="track-header__cols"
        :aria-label="t('track.columnsMenu')"
        aria-haspopup="menu"
        :title="t('track.columnsMenu')"
        @click="openColumnsMenu($event)"
      >
        <Icon name="columns" :size="16" />
      </button>
    </div>
  </div>
</template>

<style scoped>
.track-header {
  position: sticky;
  top: 0;
  /* 独立合成层：避免长列表快速滚动 / 平滑定位时 WebView2 出现行内容残影 */
  z-index: 3;
  transform: translateZ(0);
  display: grid;
  /* 8 条轨道与 TrackRow 逐一对齐：隐藏一列 = 对应 --tc-* 变成 0px（用户显隐与
     视图级 showArtist/showAlbum 走内联样式、自适应收起走下方容器查询）。单元格
     始终渲染，轨道塌缩即隐藏——删格子会让后续列整体左移、与行错位。 */
  grid-template-columns:
    var(--tc-check, 40px) var(--tc-index, 40px) var(--tc-title, minmax(0, 3fr))
    var(--tc-artist, minmax(0, 2fr)) var(--tc-album, minmax(0, 2fr)) var(--tc-format, 0px)
    var(--tc-duration, 64px) var(--tc-actions, 40px);
  align-items: center;
  min-height: var(--size-header-h);
  padding: 0 var(--space-2) 0 var(--space-1);
  background-color: var(--color-bg-surface);
  border-bottom: 1px solid var(--color-border-subtle);
  /* 吸顶时与滚过的曲目行形成明确层次，消除“悬浮 / 缝隙”观感 */
  box-shadow: var(--shadow-elevation-2);
}

/* 琥珀金界面（amber-ui）：格式列 76px，与 TrackRow 的 --amber 网格严格同步；
   用户隐藏格式列时内联 --tc-format:0px 权重更高，优先级正确。 */
.track-header--amber {
  --tc-format: 76px;
}

/* 轨道塌缩到 0px 时内容不得溢出到相邻列（与 TrackRow 一致） */
.track-header > * {
  min-width: 0;
  overflow: hidden;
}

.track-header__format {
  min-width: 0;
  padding-right: var(--space-3);
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-tertiary);
}

.track-header__check,
.track-header__index {
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.track-header__checkbox {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  color: transparent;
  background: transparent;
  border: 1px solid var(--color-border-strong);
  border-radius: var(--radius-xs);
}

.track-header__checkbox:disabled {
  opacity: 0.4;
}

.track-header__checkbox--checked {
  color: var(--color-on-brand);
  background-color: var(--color-brand-solid);
  border-color: var(--color-brand-solid);
}

.track-header__checkbox-dash {
  width: 10px;
  height: 2px;
  border-radius: 1px;
  background-color: var(--color-on-brand);
}

.track-header__checkbox--partial {
  color: transparent;
  background-color: var(--color-brand-solid);
  border-color: var(--color-brand-solid);
}

.track-header__cell {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  min-width: 0;
  padding-right: var(--space-3);
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-tertiary);
  text-align: left;
}

.track-header__cell:hover {
  color: var(--color-text-primary);
}

.track-header__cell--duration {
  justify-content: flex-end;
  padding-right: var(--space-2);
}

.track-header__spacer {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 100%;
}

/* 「列显示」开关（表头右端；桌面悬停显示，触摸设备常显——与 TrackRow 更多按钮同策略） */
.track-header__cols {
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

.track-header:hover .track-header__cols,
.track-header__cols:focus-visible {
  opacity: 1;
}

.track-header__cols:hover {
  color: var(--color-text-primary);
  background-color: var(--color-bg-active);
}

@media (hover: none) {
  .track-header__cols {
    opacity: 1;
    width: 40px;
    height: 40px;
  }
}

/* 表头文案不换行：中文列表头在窄屏曾被压成竖排（「艺/术/家」） */
.track-header__cell span {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 自适应列（容器查询：以曲目列表实际宽度为基准，断点与 --tc-* 变量赋值严格
   对齐 TrackRow——表头与行必须用同一套变量与断点，网格才不会错位）。
   收窄时依次收起 格式 → 专辑 → 时长 → 艺术家；标题列保留最小可读宽度 180px。
   用户手动隐藏的列由内联 --tc-* 控制，权重高于这里，不会被重新打开。 */
@container (max-width: 900px) {
  .track-header {
    --tc-format: 0px;
    --tc-title: minmax(180px, 3fr);
  }
}

@container (max-width: 800px) {
  .track-header {
    --tc-album: 0px;
  }
}

@container (max-width: 680px) {
  .track-header {
    --tc-duration: 0px;
  }
}

@container (max-width: 560px) {
  .track-header {
    --tc-artist: 0px;
  }
}

@container (max-width: 460px) {
  .track-header {
    --tc-check: 0px;
    --tc-index: 0px;
    --tc-title: minmax(0, 1fr);
  }
}
</style>
