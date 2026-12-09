/**
 * 实验室功能激活入口
 *
 * App 启动、lab store `init()` 之后调用一次。**按挂载表（mount.ts）路由激活**：
 * 遍历 `host === 'activate'` 的挂载项并调用对应激活器；其余宿主由各自负责按需挂载，
 * 关闭的功能完全不加载，确保对现有功能零影响。
 *
 * 「调整挂载位置」只需改 `mount.ts` 里的一项（`host` / `gate`），功能本体与激活器
 * 都不用删除重建——例如把某功能从启动钩子迁到组件，只改 `host` 即可。
 *
 * 已毕业功能（不再是实验室条目）：
 * - 皮肤配色（强调色 + 窗口底纹）、自定义壁纸 → 并入统一皮肤管理系统
 *   （stores/skins.ts + skins/visuals.ts + views/SkinManagementView.vue），
 *   挂载表中记为 `gate: always` / `host: skin-system`，由 App.vue 启动时
 *   applyAllOnBoot() 恢复，与 lab 开关无关；
 * - 均衡器 → 代码迁至主项目 src/features。
 */
import { mountsByHost } from './mount'
import { useFloatingLyrics } from './features/floating-lyrics'

/**
 * 启动钩子宿主可用的激活器。
 * 激活器本身不含开关判断——是否启用由功能本体通过 `isFeatureEnabled()` 自门控，
 * 这样把激活器换到别的宿主时行为不变。
 */
const ACTIVATORS: Record<string, () => void> = {
  'floating-lyrics': () => {
    useFloatingLyrics()
  },
}

export function activateLabFeatures(): void {
  for (const mount of mountsByHost('activate')) {
    ACTIVATORS[mount.id]?.()
  }

  // 音频可视化：纯 UI 驱动——画布组件（AudioVisualizer.vue）按 isFeatureEnabled 挂载于
  // 播放条，订阅后端 audio-analyser 事件渲染；后端分析器由 lab_set_feature 的原子开关
  // 即时启停，无需在此挂载反应式钩子。

  // 元数据补全：后端扫描期原子开关，在 `lab_set_feature` 中实时同步 ENHANCED_METADATA，
  // 且切换时触发一次强制重扫，使已扫描曲目按新模式重新解析，无需前端钩子。

  // CUE/SACD 分轨转换已作为「工具」页的原生能力：ConverterView 统一接收 .cue / .iso，
  // 由后端 expand_input 自动展开分轨，不再有实验室开关，也无需在此挂载钩子。

  // 歌词边车元数据补全：已并入「元数据补全」（enhanced-metadata），无独立开关；
  // 挂载于共享的 TrackRow 组件，开启元数据补全后曲目行渲染时从同名 .lrc 边车回填。
}
