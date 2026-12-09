/**
 * 曲目列表列的用户自定义显隐
 *
 * 与「宽度自适应收列」是两层独立机制，叠加生效：
 *  - 自适应（CSS 容器查询）：列表变窄时依次收起 格式 → 专辑 → 时长 → 艺术家；
 *  - 用户显隐（本文件）：用户主动关掉的列在任何宽度下都不出现。
 *
 * 实现方式：用户隐藏的列以**内联 CSS 变量**（`--tc-album: 0px`）写到网格元素上。
 * 只写「隐藏」方向的变量、从不写「显示」方向的，因此：
 *  - 内联样式权重最高，用户隐藏的列不会被任何样式表规则（含容器查询）重新打开；
 *  - 用户保持显示的列不产生内联变量，容器查询的自适应收起照常生效。
 */
import { computed, ref } from 'vue'

/** 可独立开关的列（标题列常驻，不提供开关） */
export type TrackColumnKey = 'index' | 'artist' | 'album' | 'format' | 'duration'

export type TrackColumns = Record<TrackColumnKey, boolean>

/** 菜单顺序 + 列名 i18n 键（复用表头已有的文案键） */
export const TRACK_COLUMN_DEFS: readonly { key: TrackColumnKey; labelKey: string }[] = [
  { key: 'index', labelKey: 'track.columnIndex' },
  { key: 'artist', labelKey: 'track.artist' },
  { key: 'album', labelKey: 'track.album' },
  { key: 'format', labelKey: 'track.format' },
  { key: 'duration', labelKey: 'track.duration' },
]

/** key → 网格轨道变量名 */
const TRACK_VAR: Record<TrackColumnKey, string> = {
  index: '--tc-index',
  artist: '--tc-artist',
  album: '--tc-album',
  format: '--tc-format',
  duration: '--tc-duration',
}

const STORAGE_KEY = 'tplayer.trackColumns'

export const DEFAULT_TRACK_COLUMNS: TrackColumns = {
  index: true,
  artist: true,
  album: true,
  format: true,
  duration: true,
}

function read(): TrackColumns {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return { ...DEFAULT_TRACK_COLUMNS }
    const parsed = JSON.parse(raw) as Partial<TrackColumns>
    const next = { ...DEFAULT_TRACK_COLUMNS }
    for (const key of Object.keys(next) as TrackColumnKey[]) {
      if (parsed[key] === false) next[key] = false
    }
    return next
  } catch {
    return { ...DEFAULT_TRACK_COLUMNS }
  }
}

const columns = ref<TrackColumns>(read())

/** 其它窗口的同键写入（如主窗口改了列，小组件窗口同步） */
if (typeof window !== 'undefined') {
  window.addEventListener('storage', (event) => {
    if (event.key === STORAGE_KEY) columns.value = read()
  })
}

function persist(): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(columns.value))
  } catch {
    /* 存储不可用：本次会话仍然生效，仅不影响下次启动 */
  }
}

export function isTrackColumnVisible(key: TrackColumnKey): boolean {
  return columns.value[key]
}

export function toggleTrackColumn(key: TrackColumnKey): void {
  columns.value = { ...columns.value, [key]: !columns.value[key] }
  persist()
}

export function resetTrackColumns(): void {
  columns.value = { ...DEFAULT_TRACK_COLUMNS }
  persist()
}

/**
 * 隐藏列 → 轨道宽度 0px 的内联样式。
 *
 * 全部单元格始终渲染（不再 v-if 删除），靠轨道塌缩隐藏：
 * 网格是顺序自动放置，删掉某个单元格会让后续列整体左移、表头与行错位。
 */
export function useTrackColumns() {
  const hiddenStyle = computed<Record<string, string>>(() => {
    const style: Record<string, string> = {}
    for (const key of Object.keys(TRACK_VAR) as TrackColumnKey[]) {
      if (!columns.value[key]) style[TRACK_VAR[key]] = '0px'
    }
    return style
  })
  const allVisible = computed(
    () => Object.values(columns.value).every((visible) => visible === true),
  )
  return { columns, hiddenStyle, allVisible, toggleTrackColumn, resetTrackColumns }
}
