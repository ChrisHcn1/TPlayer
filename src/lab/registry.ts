/**
 * 实验室功能注册表（UI 元数据）
 *
 * 所有实验功能在此登记元数据（id / 名称 / 说明 / 默认开关）。开关状态存于 config.json
 * 的 lab 段（见 services/lab），与功能本体解耦。
 *
 * 与 `mount.ts` 的分工：
 *  - 本表 = 实验室面板呈现的元数据（名称 / 说明 / 默认开关）；
 *  - `mount.ts` = 功能「由谁启用、挂在哪里」（gate / host），是挂载位置的唯一事实源。
 *
 * 「调整挂载位置 / 功能毕业」时**不要删除功能实现**：在 `mount.ts` 把该项的 `gate`
 * 改为 `always`、`host` 改为新宿主，并从本表移除 UI 条目即可；能力本体原地复用。
 * 新增实验功能需两处同时登记，`src/lab/mount.test.ts` 会校验 id 集合一致。
 *
 * 约束：默认一律 `defaultEnabled: false`（含 `tray-release-memory`——W-02：
 * 默认释放内存会让重开主界面付出 1–2 秒重建代价，改由用户在实验室显式开启）。
 * 每个 id 对应 `src/lab/features/<id>.ts` 的隔离实现。
 */

export interface LabFeatureDef {
  /** 唯一标识（同时作为 config.lab.features / statuses 的键） */
  id: string
  /** 显示名的 i18n 键 */
  nameKey: string
  /** 一句话说明的 i18n 键 */
  descriptionKey: string
  /** 默认开关：实验室功能通常默认关闭，低内存场景可例外开启 */
  defaultEnabled: boolean
}

/**
 * 皮肤配色（theme-colors）与自定义壁纸（custom-wallpaper）已毕业：
 * 二者并入统一皮肤管理系统（stores/skins.ts / skins/visuals.ts /
 * views/SkinManagementView.vue），不再是实验室条目，也不再由开关门控。
 * 悬浮歌词（floating-lyrics）亦已毕业至设置页「播放」页签。
 */
export const LAB_FEATURES: LabFeatureDef[] = [
  {
    id: 'enhanced-metadata',
    nameKey: 'lab.feature.enhancedMetadata.name',
    descriptionKey: 'lab.feature.enhancedMetadata.description',
    defaultEnabled: false,
  },
  {
    id: 'audio-visualizer',
    nameKey: 'lab.feature.audioVisualizer.name',
    descriptionKey: 'lab.feature.audioVisualizer.description',
    defaultEnabled: false,
  },
  {
    // 网络 NAS：UPnP/DLNA 发现 + SMB2 浏览，运行时由 lab 开关门控，
    // 能力默认编入正式包，打开开关即可使用（无需重新构建）。
    id: 'network-nas',
    nameKey: 'lab.feature.networkNas.name',
    descriptionKey: 'lab.feature.networkNas.description',
    defaultEnabled: false,
  },
  // 模块化工作台已毕业：与悬浮歌词一样常驻设置页「播放」分组，独立窗口可显示 / 隐藏。
  {
    // 独立功能：关闭主窗口到托盘时销毁主界面、释放其渲染进程内存（数百 MB 级）。
    // 与「悬浮歌词」解耦——悬浮歌词为独立窗口，无论是否启用均不受影响；若仅留托盘，
    // 由 RunEvent::ExitRequested 保活，可再次从托盘唤回主界面。
    // W-02：默认关闭——释放内存的代价是重开主界面需 1–2 秒重建（WebView 重建），
    // 由用户按需在实验室开启，说明文案里写明该代价。
    id: 'tray-release-memory',
    nameKey: 'lab.feature.trayReleaseMemory.name',
    descriptionKey: 'lab.feature.trayReleaseMemory.description',
    defaultEnabled: false,
  },
  {
    // 移动端专属：一套面向触屏的替代外壳（底部导航 + 悬浮迷你播放器 + 全屏播放页
    // + 底部抽屉）。仅替换导航与呈现层，全部路由 / 视图 / 播放功能原样复用；
    // 关闭后回到原界面，便于 A/B 对比。仅移动端生效，桌面端保持原外壳。
    id: 'touch-ui',
    nameKey: 'lab.feature.touchUi.name',
    descriptionKey: 'lab.feature.touchUi.description',
    defaultEnabled: false,
  },
  {
    // 车机主题（Car Design System）：驾驶模式 / 停车模式双形态，仅非桌面平台显示。
    id: 'car-ui',
    nameKey: 'lab.feature.carUi.name',
    descriptionKey: 'lab.feature.carUi.description',
    defaultEnabled: false,
  },
  {
    // 无网同步续播：把"刚听完的歌"延后到本轮靠后，而不是从一轮中剔除。
    // 随机播放的核心语义（一轮 = 每首恰好一次 → 重新洗牌 → 下一轮 → 无限循环）不变，
    // 关闭时洗牌退化为纯随机，与历史版本完全一致。
    id: 'sync-resume',
    nameKey: 'lab.feature.syncResume.name',
    descriptionKey: 'lab.feature.syncResume.description',
    defaultEnabled: false,
  },
  {
    // 琥珀金新界面（新设计语言）：专业音频机的琥珀金 + 深灰视觉 + 结构性布局
    // （格式筛选芯片 / 格式徽标列 / DSD 精选入口 / 触屏 4 tab 导航 / 卡片式播放页）。
    // 开关只控制外观层，全部路由 / 播放功能原样复用；关闭后回到原界面（零影响）。
    id: 'amber-ui',
    nameKey: 'lab.feature.amberUi.name',
    descriptionKey: 'lab.feature.amberUi.description',
    defaultEnabled: false,
  },
  {
    // 多主题新界面（Penpot 交付包）：4 品牌色（新芽绿/天蓝/珊瑚橙/莫兰迪紫）
    // × 明暗 = 8 套主题的设计系统，令牌注入方式与 amber-ui 同构（skins/penpot.ts）。
    // 品牌色在实验室卡片内切换；开关只控制外观层，关闭后零残留。
    id: 'penpot-ui',
    nameKey: 'lab.feature.penpotUi.name',
    descriptionKey: 'lab.feature.penpotUi.description',
    defaultEnabled: false,
  },
  {
    // 现代新界面（ui-pro）：大封面 + 品牌色传输 + 圆润控件，外壳由 ui-pro/ModernShell.vue
    // 提供、令牌由 skins/pro.ts 注入。与 amber-ui/penpot-ui 同构，开关只控制外观层，
    // 关闭后零残留。作为界面主题在设置页切换，不在实验室卡片重复展示。
    id: 'pro-ui',
    nameKey: 'lab.feature.proUi.name',
    descriptionKey: 'lab.feature.proUi.description',
    defaultEnabled: false,
  },
  {
    // CD 封面流主题：把封面播放页（桌面）与驾驶模式（移动端）的封面区换成
    // 「CD 盒 Cover Flow」——中心盒正脸 + 光盘抽出，两侧斜放露竖排书脊。
    // 同一组件（components/player/CdCoverFlow.vue）呈现，关闭后封面页回到原样式。
    id: 'cd-coverflow',
    nameKey: 'lab.feature.cdCoverflow.name',
    descriptionKey: 'lab.feature.cdCoverflow.description',
    defaultEnabled: false,
  },
]

/** 取某个功能定义（不存在返回 undefined） */
export function getLabFeature(id: string): LabFeatureDef | undefined {
  return LAB_FEATURES.find((f) => f.id === id)
}
