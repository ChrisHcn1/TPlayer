/**
 * 模块库注册表 — 唯一事实源
 *
 * 新增模块：在这里加一条 + 在 modules/ 下建同名组件 + 在 WorkspaceView 的
 * componentMap 中登记 + 补齐 i18n 键。模块类型 id 是稳定契约，不可随意更改。
 */
import type { ModuleDef, ModuleType } from './types'

export const MODULE_DEFS: readonly ModuleDef[] = [
  {
    type: 'now-playing',
    nameKey: 'lab.workspace.module.nowPlaying',
    descKey: 'lab.workspace.module.nowPlayingDesc',
    icon: 'music-note',
    defaultSize: { width: 300, height: 260 },
    minSize: { width: 220, height: 180 },
  },
  {
    type: 'controls',
    nameKey: 'lab.workspace.module.controls',
    descKey: 'lab.workspace.module.controlsDesc',
    icon: 'play',
    defaultSize: { width: 340, height: 150 },
    minSize: { width: 260, height: 120 },
  },
  {
    type: 'lyrics',
    nameKey: 'lab.workspace.module.lyrics',
    descKey: 'lab.workspace.module.lyricsDesc',
    icon: 'lyrics',
    defaultSize: { width: 320, height: 300 },
    minSize: { width: 220, height: 180 },
  },
  {
    type: 'visualizer',
    nameKey: 'lab.workspace.module.visualizer',
    descKey: 'lab.workspace.module.visualizerDesc',
    icon: 'equalizer',
    defaultSize: { width: 360, height: 180 },
    minSize: { width: 240, height: 120 },
  },
  {
    type: 'queue',
    nameKey: 'lab.workspace.module.queue',
    descKey: 'lab.workspace.module.queueDesc',
    icon: 'queue',
    defaultSize: { width: 320, height: 340 },
    minSize: { width: 240, height: 200 },
  },
  {
    type: 'library-stats',
    nameKey: 'lab.workspace.module.libraryStats',
    descKey: 'lab.workspace.module.libraryStatsDesc',
    icon: 'grid',
    defaultSize: { width: 300, height: 200 },
    minSize: { width: 220, height: 160 },
  },
  {
    type: 'recent',
    nameKey: 'lab.workspace.module.recent',
    descKey: 'lab.workspace.module.recentDesc',
    icon: 'clock',
    defaultSize: { width: 320, height: 300 },
    minSize: { width: 240, height: 180 },
  },
  {
    type: 'equalizer',
    nameKey: 'lab.workspace.module.equalizer',
    descKey: 'lab.workspace.module.equalizerDesc',
    icon: 'equalizer',
    defaultSize: { width: 360, height: 260 },
    minSize: { width: 280, height: 200 },
  },
] as const

const DEF_MAP = new Map<ModuleType, ModuleDef>(MODULE_DEFS.map((def) => [def.type, def]))

export function getModuleDef(type: ModuleType): ModuleDef | undefined {
  return DEF_MAP.get(type)
}
