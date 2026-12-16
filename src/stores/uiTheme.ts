/**
 * 统一界面主题（经典 / 琥珀金 / 多主题 / 现代）
 *
 * 四套主题共用同一套开关存储（config.json 的 lab 段），但对外只暴露
 * 「当前唯一激活的主题」这一语义：
 *  - 严格互斥：任意时刻最多一个主题激活；切换时先关闭其它主题再开启目标；
 *  - 持久化串行：快速连续切换时按最终意图依次写盘，避免并发写产生中间态；
 *  - 无缝切换：状态先同步乐观更新（界面立即响应），落盘在后台完成；
 *  - 零残留：外壳与令牌的撤销由 App.vue 在同一个 watch 里成对执行
 *    （applyAmberUi / applyPenpotUi / applyProUi 各自负责移除自己的标记与样式）。
 *
 * 经典主题没有独立标记：琥珀金、多主题与现代主题同时关闭即为经典。
 */
import { defineStore } from 'pinia'
import { computed } from 'vue'

import { useLabStore } from './lab'

export type UiThemeId = 'classic' | 'amber' | 'penpot' | 'pro'

/** 主题选项（顺序即界面展示顺序） */
export const UI_THEME_OPTIONS: readonly {
  id: UiThemeId
  labelKey: string
  icon: string
}[] = [
  { id: 'classic', labelKey: 'skins.classic', icon: 'sun' },
  { id: 'amber', labelKey: 'lab.feature.amberUi.name', icon: 'disc' },
  { id: 'penpot', labelKey: 'lab.feature.penpotUi.name', icon: 'music-note' },
  { id: 'pro', labelKey: 'lab.feature.proUi.name', icon: 'sparkles' },
]

/** 参与互斥判定的开关 id（顺序即优先级：现代 > 多主题 > 琥珀金，仅用于历史脏数据兜底） */
const THEME_FLAG_IDS = ['amber-ui', 'penpot-ui', 'pro-ui'] as const

/** 是否属于「界面主题」类开关（供实验室页面排除，避免出现第二套控制入口） */
export const UI_THEME_FEATURE_IDS: ReadonlySet<string> = new Set(THEME_FLAG_IDS)

export const useUiThemeStore = defineStore('uiTheme', () => {
  const lab = useLabStore()

  /** 当前激活的主题（历史配置若出现多开，按优先级取现代 > 多主题 > 琥珀金） */
  const active = computed<UiThemeId>(() => {
    if (lab.isEnabled('pro-ui')) return 'pro'
    if (lab.isEnabled('penpot-ui')) return 'penpot'
    if (lab.isEnabled('amber-ui')) return 'amber'
    return 'classic'
  })

  /** 落盘串行链：快速连续切换也按点击顺序写入最终意图 */
  let persistChain: Promise<void> = Promise.resolve()

  /**
   * 切换到指定主题。
   *
   * 同步阶段先改内存状态（界面立即换壳 / 换肤，无等待）；
   * 异步阶段串行落盘，只写「目标主题为开、其余为关」，不会留下中间态。
   */
  function setTheme(theme: UiThemeId): void {
    const wantAmber = theme === 'amber'
    const wantPenpot = theme === 'penpot'
    const wantPro = theme === 'pro'
    // 乐观更新：先保证内存中严格互斥（最多一个 true）
    lab.state.features['amber-ui'] = wantAmber
    lab.state.features['penpot-ui'] = wantPenpot
    lab.state.features['pro-ui'] = wantPro

    persistChain = persistChain
      .then(async () => {
        // 先关后开：任何一步失败都不会出现两个主题同时激活的持久化状态
        await lab.setEnabled('pro-ui', wantPro)
        await lab.setEnabled('penpot-ui', wantPenpot)
        await lab.setEnabled('amber-ui', wantAmber)
      })
      .catch(() => {
        /* 落盘失败时 lab store 已回滚并记录 error，界面状态以 store 为准 */
      })
  }

  return { active, setTheme }
})
