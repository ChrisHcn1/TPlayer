/**
 * 模块化工作台 — 类型定义
 *
 * 所有模块都是独立的桌面悬浮窗，可拖动 / 缩放 / 隐藏；工作台窗口只管理清单。
 * 几何与显隐状态持久化到 localStorage，成熟后可毕业为正式功能。
 */

/** 模块类型（模块库的稳定 id，决定渲染哪个内容组件） */
export type ModuleType =
  | 'now-playing'
  | 'lyrics'
  | 'visualizer'
  | 'queue'
  | 'library-stats'
  | 'recent'
  | 'controls'
  | 'equalizer'

/** 模块在画布上的几何信息（相对画布左上角，px） */
export interface ModuleGeometry {
  x: number
  y: number
  width: number
  height: number
}

/** 画布上一个具体的模块实例 */
export interface ModuleInstance {
  /** 实例唯一 id */
  id: string
  /** 模块类型 */
  type: ModuleType
  geometry: ModuleGeometry
  /** 层级（越大越靠上） */
  zIndex: number
}

/** 模块库条目元数据 */
export interface ModuleDef {
  type: ModuleType
  /** i18n 名称键 */
  nameKey: string
  /** i18n 描述键 */
  descKey: string
  /** Icon.vue 图标名 */
  icon: string
  /** 默认尺寸 */
  defaultSize: { width: number; height: number }
  /** 最小尺寸 */
  minSize: { width: number; height: number }
}

/** 桌面独立悬浮窗模块（所有模块都以这种形式存在，不再嵌套在工作台画布里） */
export interface DetachedModule {
  /** 模块实例 id，同时用于派生悬浮窗 label */
  id: string
  type: ModuleType
  /** 屏幕坐标（CSS 像素），用于重建悬浮窗位置 */
  x: number
  y: number
  width: number
  height: number
  zIndex: number
  /** 当前是否显示；关闭窗口只隐藏，不从清单删除 */
  visible?: boolean
}

/** 持久化快照 */
export interface WorkspaceSnapshot {
  version: number
  modules: ModuleInstance[]
  /** 脱离到桌面的卡片（v2 起；旧快照缺失时按空数组处理） */
  detachedModules?: DetachedModule[]
  /** 模块之间的比例关系（吸附命中后建立，拖动/缩放时维持） */
  relations: import('./snapping').SnapRelation[]
  /** 是否吸附到网格 */
  snapToGrid: boolean
  /** 吸附配置（触发距离等） */
  snapConfig: import('./snapping').SnapConfig
  updatedAt: number
}

/** 缩放手柄 */
export type ResizeHandle = 'n' | 's' | 'e' | 'w' | 'ne' | 'nw' | 'se' | 'sw'
