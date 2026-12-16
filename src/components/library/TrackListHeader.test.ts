import { beforeEach, describe, expect, it } from 'vitest'
import { mount, type VueWrapper } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'

import TrackListHeader from './TrackListHeader.vue'
import { useContextMenu } from '../../composables/useContextMenu'
import {
  DEFAULT_TRACK_COLUMNS,
  TRACK_COLUMN_DEFS,
  resetTrackColumns,
  toggleTrackColumn,
} from '../../composables/useTrackColumns'

/**
 * 曲目表头列显隐（#218）：
 * - 隐藏列 / 视图级 showAlbum 以内联 --tc-* 变量塌缩轨道（与 TrackRow 同源）；
 * - 表头右端「列显示」按钮打开全局菜单，列出全部可切换列 + 重置项。
 */
function mountHeader(extra: Record<string, unknown> = {}): VueWrapper {
  return mount(TrackListHeader, {
    props: {
      allSelected: false,
      partial: false,
      sortField: null,
      sortDir: 'asc',
      trackCount: 10,
      ...extra,
    },
  })
}

describe('TrackListHeader 列显隐（#218）', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    localStorage.clear()
    resetTrackColumns()
    useContextMenu().close()
  })

  it('默认不产生内联列变量', () => {
    const wrapper = mountHeader()
    expect(wrapper.attributes('style') ?? '').not.toContain('--tc-album')
  })

  it('隐藏专辑列 → 根节点内联 --tc-album: 0px（与 TrackRow 同一变量）', async () => {
    const wrapper = mountHeader()
    toggleTrackColumn('album')
    await wrapper.vm.$nextTick()
    expect(wrapper.attributes('style') ?? '').toContain('--tc-album: 0px')
    // 再切回：内联变量消失，容器查询的自适应收起照常接管
    toggleTrackColumn('album')
    await wrapper.vm.$nextTick()
    expect(wrapper.attributes('style') ?? '').not.toContain('--tc-album')
  })

  it('视图级 showAlbum=false 与用户显隐叠加生效', async () => {
    const wrapper = mountHeader({ showAlbum: false })
    await wrapper.vm.$nextTick()
    expect(wrapper.attributes('style') ?? '').toContain('--tc-album: 0px')
  })

  it('列显示按钮打开菜单：默认列出全部可切换列（勾选=显示），无重置项', async () => {
    const wrapper = mountHeader()
    const btn = wrapper.find('.track-header__cols')
    expect(btn.exists()).toBe(true)

    await btn.trigger('click')
    const menu = useContextMenu()
    expect(menu.state.open).toBe(true)
    // 菜单首项为「封面」开关 + 分隔线，其后是全部可切换列
    const nonDividerItems = menu.state.items.filter((item) => !item.divider)
    expect(nonDividerItems).toHaveLength(TRACK_COLUMN_DEFS.length + 1) // +1 for cover
    expect(nonDividerItems.every((item) => item.icon === 'check')).toBe(true)
    expect(nonDividerItems.map((item) => item.key)).toEqual(
      ['cover', ...TRACK_COLUMN_DEFS.map((def) => def.key)],
    )

    // 执行第二项 onClick：index 列翻转为隐藏并持久化
    nonDividerItems[1]?.onClick?.()
    expect(nonDividerItems[1]?.key).toBe('index')
    expect(JSON.parse(localStorage.getItem('tplayer.trackColumns') ?? '{}').index).toBe(false)
  })

  it('存在隐藏列时菜单附「重置」项，点击恢复默认', async () => {
    toggleTrackColumn('duration')
    const wrapper = mountHeader()
    await wrapper.find('.track-header__cols').trigger('click')

    const menu = useContextMenu()
    const actions = menu.state.items.filter((item) => !item.divider)
    expect(actions).toHaveLength(TRACK_COLUMN_DEFS.length + 2) // +2: cover + reset
    const reset = actions.at(-1)
    expect(reset?.key).toBe('reset')
    // 隐藏中的列不带勾选图标
    const durationItem = menu.state.items.find((item) => item.key === 'duration')
    expect(durationItem?.icon).toBeUndefined()

    reset?.onClick?.()
    expect(JSON.parse(localStorage.getItem('tplayer.trackColumns') ?? '{}')).toEqual(
      DEFAULT_TRACK_COLUMNS,
    )
    // 重开菜单：重置项消失（已恢复全显示）
    useContextMenu().close()
    await wrapper.find('.track-header__cols').trigger('click')
    expect(
      useContextMenu().state.items.filter((item) => !item.divider),
    ).toHaveLength(TRACK_COLUMN_DEFS.length + 1) // cover + defs, no reset
  })
})
