import { beforeEach, describe, expect, it, vi } from 'vitest'

import {
  DEFAULT_TRACK_COLUMNS,
  resetTrackColumns,
  toggleTrackColumn,
  useTrackColumns,
} from './useTrackColumns'

/**
 * 曲目列显隐（#218）：
 * - 默认全开；隐藏方向写内联 --tc-* 0px 变量（TrackListHeader / TrackRow 共用）；
 * - 选择持久化到 localStorage，且只认显式 false（缺键 / 损坏回落默认）。
 */
describe('useTrackColumns（#218 曲目列显隐）', () => {
  beforeEach(() => {
    localStorage.clear()
    resetTrackColumns()
  })

  it('默认全部列可见，hiddenStyle 为空对象', () => {
    const { hiddenStyle, allVisible } = useTrackColumns()
    expect(allVisible.value).toBe(true)
    expect(hiddenStyle.value).toEqual({})
  })

  it('隐藏列 → 对应 --tc-* 轨道塌缩 0px；再切回恢复', () => {
    const { hiddenStyle } = useTrackColumns()
    toggleTrackColumn('album')
    expect(hiddenStyle.value).toEqual({ '--tc-album': '0px' })
    toggleTrackColumn('album')
    expect(hiddenStyle.value).toEqual({})
  })

  it('多列隐藏各自映射到正确轨道变量', () => {
    const { hiddenStyle } = useTrackColumns()
    toggleTrackColumn('artist')
    toggleTrackColumn('duration')
    expect(hiddenStyle.value).toEqual({
      '--tc-artist': '0px',
      '--tc-duration': '0px',
    })
  })

  it('选择持久化到 localStorage，重置恢复默认', () => {
    toggleTrackColumn('artist')
    toggleTrackColumn('duration')
    expect(JSON.parse(localStorage.getItem('tplayer.trackColumns') ?? '{}')).toEqual({
      ...DEFAULT_TRACK_COLUMNS,
      artist: false,
      duration: false,
    })
    resetTrackColumns()
    expect(JSON.parse(localStorage.getItem('tplayer.trackColumns') ?? '{}')).toEqual(
      DEFAULT_TRACK_COLUMNS,
    )
    expect(useTrackColumns().allVisible.value).toBe(true)
  })

  it('损坏的存储值整体回落默认，不抛异常', async () => {
    localStorage.setItem('tplayer.trackColumns', 'not-json{{{')
    vi.resetModules()
    const fresh = await import('./useTrackColumns')
    expect(fresh.useTrackColumns().allVisible.value).toBe(true)
    expect(fresh.useTrackColumns().hiddenStyle.value).toEqual({})
  })

  it('部分缺键 / 类型异常的存储值只认显式 false', async () => {
    localStorage.setItem(
      'tplayer.trackColumns',
      JSON.stringify({ album: false, artist: 'nope', duration: 1 }),
    )
    vi.resetModules()
    const fresh = await import('./useTrackColumns')
    const { columns, hiddenStyle } = fresh.useTrackColumns()
    expect(columns.value).toEqual({ ...DEFAULT_TRACK_COLUMNS, album: false })
    expect(hiddenStyle.value).toEqual({ '--tc-album': '0px' })
  })
})
