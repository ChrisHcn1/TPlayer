/**
 * 导航项数据源（路由 meta 驱动）
 *
 * 侧栏（桌面）与移动端顶部横向页签共用同一份数据、同一顺序：
 * 组与组内顺序均取路由表声明顺序，组件内不得硬编码导航项与文案。
 *
 * 数据来源：路由表 meta —— nav（分组）+ titleKey（文案键）+ icon（语义图标名）。
 * 过滤规则：
 *  - nav 必须属于 NAV_GROUPS；
 *  - 二级详情页（meta.parent 存在）不占导航位；
 *  - 未声明 icon 的路由（如 /search）由其它入口承载，不进导航。
 */
import { computed, type ComputedRef } from 'vue'
import type { RouteMeta } from 'vue-router'

import { NAV_GROUPS, resolveGroupLabel, resolveNavLabel } from '../i18n/nav'
import { router } from '../router'

export interface NavItem {
  /** 路由 name：当前项判定与二级父项高亮的依据 */
  name: string
  path: string
  /** 已解析的展示文案 */
  label: string
  /** 语义图标名（来自路由 meta.icon） */
  icon: string
}

export interface NavSection {
  group: string
  label: string
  items: NavItem[]
}

/** meta 为弱类型（RouteMeta 索引签名），逐字段守卫后再使用 */
function metaString(meta: RouteMeta | undefined, key: string): string | undefined {
  const value = meta?.[key]
  return typeof value === 'string' && value.length > 0 ? value : undefined
}

function buildSections(): NavSection[] {
  return NAV_GROUPS.map((group) => ({
    group,
    label: resolveGroupLabel(group),
    items: router.getRoutes().reduce<NavItem[]>((items, record) => {
      if (typeof record.name !== 'string') return items
      if (metaString(record.meta, 'nav') !== group) return items
      if (metaString(record.meta, 'parent') !== undefined) return items
      const icon = metaString(record.meta, 'icon')
      if (icon === undefined) return items
      const titleKey = metaString(record.meta, 'titleKey')
      if (titleKey === undefined) return items
      items.push({
        name: record.name,
        path: record.path,
        label: resolveNavLabel(titleKey),
        icon,
      })
      return items
    }, []),
  })).filter((section) => section.items.length > 0)
}

/**
 * 导航分组。
 * - `sections`：全部分组（含底部固定组）
 * - `scrollSections`：可滚动区域的分组（曲库 / 工具）
 * - `bottomItems`：底部固定组（设置等），吸附底栏
 */
export function useNavGroups(): {
  sections: ComputedRef<NavSection[]>
  scrollSections: ComputedRef<NavSection[]>
  bottomItems: ComputedRef<NavItem[]>
} {
  const sections = computed(buildSections)
  const scrollSections = computed(() => sections.value.filter((s) => s.group !== 'bottom'))
  const bottomItems = computed(
    () => sections.value.find((section) => section.group === 'bottom')?.items ?? [],
  )
  return { sections, scrollSections, bottomItems }
}
