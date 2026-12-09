/**
 * 导航文案映射模块（titleKey → 展示文案）
 *
 * 职责：侧栏 / 导航相关文案的唯一出口。路由表只声明 i18n 键（meta.titleKey），
 * 组件只调用本模块解析；组件与路由表内不得再出现导航文案字面量
 * （旧版把导航文案硬编码散落在视图与侧栏两处，是重复逻辑的来源之一）。
 *
 * DESIGN 依据：§1.1 主导航项清单、§1.4「侧栏导航由 meta.nav + meta.titleKey 驱动生成」、
 * §4.2 SideBar / NavItem 规格（分组标题、底部固定组的主题切换与折叠按钮文案同样纳入本模块）。
 *
 * M0 形态与演进：
 *  1. 当前为同步静态词条表（默认语言 zh-CN），零依赖、零异步，首屏不出现文案闪烁；
 *     "当前语言"的唯一来源是 settings store 的 locale（constants.LOCALE_STORAGE_KEY）。
 *  2. public/locales/*.json 是最终资源位：M3 接入 i18n 运行时后改由其驱动，
 *     本模块收敛为"键表 + 缺键兜底"，届时词条值不再在此维护（避免两处事实源）。
 *
 * 现状（M3 已落地）：resolveNavLabel / resolveGroupLabel 只做键解析，文案唯一来源
 * 是 public/locales/<code>.json 的 t()。不再保留任何静态语言兜底表，避免英文界面
 * 在资源缺键时漏出中文；t() 自身已有「当前语言 → 默认语言 → 键尾段」的兜底链。
 */

import { t } from './index'

/** 侧栏分组键与顺序（DESIGN §1.1：曲库组 → 工具组 → 底部固定组） */
export const NAV_GROUPS = ['library', 'tools', 'bottom'] as const

export type NavGroup = (typeof NAV_GROUPS)[number]

/**
 * 解析 titleKey → 展示文案。
 * 文案唯一来源是 public/locales/*.json：不再保留任何语言的静态兜底表，
 * 否则英文界面在资源缺键 / 未就绪时会直接漏出中文。t() 自身已有
 * 「当前语言 → 默认语言 → 键尾段」的兜底链。
 */
export function resolveNavLabel(titleKey: string): string {
  return t(titleKey)
}

/** 解析分组 → 分组标题；bottom 组返回空串，由组件据此跳过标题渲染（§4.2） */
export function resolveGroupLabel(group: string): string {
  if (group === 'bottom') return ''
  return t(`nav.group.${group}`)
}

/** 分组键守卫：避免组件内散写 'library' / 'tools' / 'bottom' 魔法字符串（脏 meta 一律视为非法） */
export function isNavGroup(value: unknown): value is NavGroup {
  return typeof value === 'string' && (NAV_GROUPS as readonly string[]).includes(value)
}
