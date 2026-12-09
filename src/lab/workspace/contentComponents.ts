/**
 * 模块类型 → 真实内容组件 的唯一映射。
 *
 * 工作台画布（WorkspaceView）与桌面卡片小组件窗口（src/widget/App.vue）
 * 共用这份表，保证卡片脱离窗口后展示的内容完全一致。
 */
import type { Component } from 'vue'

import type { ModuleType } from './types'

import NowPlayingModule from './modules/NowPlayingModule.vue'
import ControlsModule from './modules/ControlsModule.vue'
import LyricsModule from './modules/LyricsModule.vue'
import VisualizerModule from './modules/VisualizerModule.vue'
import QueueModule from './modules/QueueModule.vue'
import LibraryStatsModule from './modules/LibraryStatsModule.vue'
import RecentModule from './modules/RecentModule.vue'
import EqualizerModule from './modules/EqualizerModule.vue'

export const CONTENT_COMPONENTS: Record<ModuleType, Component> = {
  'now-playing': NowPlayingModule,
  controls: ControlsModule,
  lyrics: LyricsModule,
  visualizer: VisualizerModule,
  queue: QueueModule,
  'library-stats': LibraryStatsModule,
  recent: RecentModule,
  equalizer: EqualizerModule,
}
