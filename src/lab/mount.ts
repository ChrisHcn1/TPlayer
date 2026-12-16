/**
 * 实验室功能「挂载映射」——功能本体与「启用方式 / 挂载宿主」之间的唯一契约。
 *
 * 设计前提：功能本身不因挂载位置不同而变化，改变的只是**启用方式**与**宿主**。
 * 因此调整挂载位置只需改本表的一行，功能文件原地保留，禁止删除后重建：
 *
 *  - 功能「毕业」进入正式版：把 `gate` 从 `lab-switch` 改为 `always`、`host` 改为
 *    新的正式宿主（如 `skin-system`）即可，能力本体（src/lab/features/*.ts、
 *    src/skins/visuals.ts）一行都不用动；
 *  - 临时停用：`gate` 改为 `disabled`，保留实现，仅关闭入口；
 *  - 换宿主（启动钩子 → 组件 / 正式视图）：只改 `host`。
 *
 * 功能本体不得 `import { useLabStore }`、不得自行 `watch` 开关，统一通过本模块导出的
 * `isFeatureEnabled(id)` 判定启用；门控解析集中在此，避免能力实现与 lab 状态耦合。
 *
 * 注意：`LAB_FEATURES`（registry.ts）仍是实验室 UI 的元数据登记表；新增实验功能需
 * 同时在两处登记（此处登记启用方式、彼处登记名称与默认开关）。`mount.test.ts` 会校验
 * 两者的 id 集合一致，防止漏登记。
 */
import { useLabStore } from '../stores/lab'

/** 启用方式 */
export type FeatureGate =
  /** 由实验室开关决定（默认；关闭时功能零影响） */
  | { kind: 'lab-switch'; id: string }
  /** 常开：功能已毕业为正式能力，不再受实验室开关门控 */
  | { kind: 'always' }
  /** 临时停用：保留实现，仅关闭入口 */
  | { kind: 'disabled' }

/** 承载 / 激活该功能的宿主 */
export type FeatureHost =
  /** App 启动钩子统一激活（activate.ts） */
  | 'activate'
  /** 业务组件按需挂载，内部自门控 */
  | 'component'
  /** 后端原子开关，前端无反应式钩子 */
  | 'backend'
  /** 应用外壳 / 导航层 */
  | 'shell'
  /** 已毕业：正式皮肤系统（stores/skins.ts + skins/visuals.ts） */
  | 'skin-system'
  /** 已毕业：设置页正式功能卡片（settings/播放 页签） */
  | 'settings'

export interface FeatureMount {
  id: string
  gate: FeatureGate
  host: FeatureHost
}

/**
 * 挂载表（唯一事实源：某功能「由谁启用、挂在哪里」）。
 * 顺序与 `LAB_FEATURES` 保持一致，便于人工核对。
 */
export const FEATURE_MOUNTS: readonly FeatureMount[] = [
  {
    id: 'enhanced-metadata',
    gate: { kind: 'lab-switch', id: 'enhanced-metadata' },
    host: 'component',
  },
  {
    id: 'audio-visualizer',
    gate: { kind: 'lab-switch', id: 'audio-visualizer' },
    host: 'component',
  },
  {
    id: 'network-nas',
    gate: { kind: 'lab-switch', id: 'network-nas' },
    host: 'component',
  },
  {
    id: 'tray-release-memory',
    gate: { kind: 'lab-switch', id: 'tray-release-memory' },
    host: 'backend',
  },
  {
    id: 'touch-ui',
    gate: { kind: 'lab-switch', id: 'touch-ui' },
    host: 'shell',
  },
  {
    id: 'car-ui',
    gate: { kind: 'lab-switch', id: 'car-ui' },
    host: 'shell',
  },
  {
    // 无网同步续播：后端运行时门控（关闭时清空冷却标记，洗牌退化为纯随机）。
    id: 'sync-resume',
    gate: { kind: 'lab-switch', id: 'sync-resume' },
    host: 'backend',
  },
  {
    // 琥珀金新界面：外壳层外观开关（令牌注入 + 结构性 UI 条件渲染），
    // 各组件经 isFeatureEnabled('amber-ui') 判定，关闭时零影响。
    id: 'amber-ui',
    gate: { kind: 'lab-switch', id: 'amber-ui' },
    host: 'shell',
  },
  {
    // 多主题新界面（Penpot 交付包）：外壳层令牌注入（skins/penpot.ts），
    // 4 品牌 × 明暗 8 套主题；关闭时移除样式与标记，零残留。
    id: 'penpot-ui',
    gate: { kind: 'lab-switch', id: 'penpot-ui' },
    host: 'shell',
  },
  {
    // 现代新界面（ui-pro）：外壳层令牌注入（skins/pro.ts）+ ModernShell 渲染，
    // 与 amber/penpot 同属「界面主题」互斥组；关闭时移除样式与标记，零残留。
    id: 'pro-ui',
    gate: { kind: 'lab-switch', id: 'pro-ui' },
    host: 'shell',
  },
  {
    // CD 封面流主题：呈现层组件自门控（NowPlayingOverlay / TouchDrivingMode 内
    // isFeatureEnabled('cd-coverflow')），无启动钩子、无后端开关，关闭时零影响。
    id: 'cd-coverflow',
    gate: { kind: 'lab-switch', id: 'cd-coverflow' },
    host: 'component',
  },
  // 喜马拉雅 XM 插件暂不展示：保留实现与门控记录，恢复时改回 lab-switch 并重新登记 UI 元数据即可。
  {
    id: 'ximalaya-xm',
    gate: { kind: 'disabled' },
    host: 'component',
  },
  // —— 已毕业，不再是实验室条目 ——
  // 皮肤配色 / 自定义壁纸的能力本体保留在 src/skins/visuals.ts（与 lab 无关的纯函数），
  // 由 stores/skins.ts 在 applyAllOnBoot() 中驱动。这里只记录「启用方式改为常开、
  // 宿主改为皮肤系统」，不删除、不重建任何实现。
  {
    id: 'theme-colors',
    gate: { kind: 'always' },
    host: 'skin-system',
  },
  {
    id: 'custom-wallpaper',
    gate: { kind: 'always' },
    host: 'skin-system',
  },
  // 悬浮歌词：毕业为设置页「播放」页签的正式功能（含桌面独立窗 / 任务栏 / Android 原生浮层）。
  // 能力本体保留在 src/lab/features/floating-lyrics.ts 与 src/floating-lyrics/，仅改门控与宿主。
  {
    id: 'floating-lyrics',
    gate: { kind: 'always' },
    host: 'settings',
  },
  // 模块化工作台：毕业为设置页「播放」分组的常驻独立窗口，开关形态与悬浮歌词一致。
  // 能力本体保留在 src/workspace/ 与 src/lab/workspace/，不再受实验室开关门控。
  {
    id: 'modular-workspace',
    gate: { kind: 'always' },
    host: 'settings',
  },
]

const MOUNT_MAP = new Map(FEATURE_MOUNTS.map((m) => [m.id, m]))

/** 取某功能的挂载声明 */
export function getFeatureMount(id: string): FeatureMount | undefined {
  return MOUNT_MAP.get(id)
}

/** 按宿主列出挂载项（供 activate.ts 等按位置路由激活入口） */
export function mountsByHost(host: FeatureHost): FeatureMount[] {
  return FEATURE_MOUNTS.filter((m) => m.host === host)
}

/**
 * 功能本体唯一的启用判定入口。
 * 未登记的功能一律视为关闭——新增功能必须先在 FEATURE_MOUNTS 登记，避免"幽灵功能"。
 */
export function isFeatureEnabled(id: string): boolean {
  const mount = MOUNT_MAP.get(id)
  if (!mount) return false
  switch (mount.gate.kind) {
    case 'always':
      return true
    case 'disabled':
      return false
    case 'lab-switch':
      return useLabStore().isEnabled(mount.gate.id)
  }
}
