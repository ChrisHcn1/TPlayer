/**
 * 实验室 store
 *
 * 单一事实源：config.json 的 lab 段（经 services/lab 读写）。集中管理各实验功能的
 * **开关**（只有关闭 / 开启两种状态，默认全关），提供 `isEnabled(id)` 供各处判断
 * 某实验功能是否生效。与主设置 / 其他 store 完全解耦。
 *
 * 关于「上线」：功能满足需求后由开发者把它从实验室并入正式版（代码迁移到主项目），
 * 届时它不再是实验室条目、也不再需要开关——所以这里刻意不做「上线 / 废除」状态机。
 */
import { defineStore } from 'pinia'
import { computed, ref } from 'vue'

import { LAB_FEATURES } from '../lab/registry'
import { labGet, labSetFeature, type LabState } from '../services/lab'
import { normalizeError } from '../services/ipc'

export interface LabFeatureView {
  id: string
  nameKey: string
  descriptionKey: string
  /** 是否开启（默认 false） */
  enabled: boolean
}

/** 互斥外壳：两套新界面都注入同名主题令牌，同时开启会互相覆盖、造成重复/混色界面。 */
const EXCLUSIVE_SHELLS = ['amber-ui', 'penpot-ui'] as const

export const useLabStore = defineStore('lab', () => {
  const state = ref<LabState>({ features: {} })
  const loaded = ref(false)
  const error = ref<string | null>(null)

  /** 启动时加载一次实验室配置；历史配置若两套外壳同时开启，保留 Penpot 并落盘修正。 */
  async function init(): Promise<void> {
    const next = await labGet()
    const amber = next.features['amber-ui'] ?? false
    const penpot = next.features['penpot-ui'] ?? false
    if (amber && penpot) {
      next.features['amber-ui'] = false
      try {
        await labSetFeature('amber-ui', false)
      } catch (cause) {
        error.value = normalizeError(cause).message
      }
    }
    state.value = next
    loaded.value = true
  }

  /** 全部功能视图（合并注册表元数据 + 持久化开关） */
  const features = computed<LabFeatureView[]>(() =>
    LAB_FEATURES.map((def) => ({
      id: def.id,
      nameKey: def.nameKey,
      descriptionKey: def.descriptionKey,
      enabled: state.value.features[def.id] ?? def.defaultEnabled,
    })),
  )

  /** 生效中的功能 id 列表 */
  const activeIds = computed(() => features.value.filter((f) => f.enabled).map((f) => f.id))

  /** 某功能是否开启（缺省 false）。各处据此判断是否加载实验功能，确保关闭时零影响。 */
  function isEnabled(id: string): boolean {
    const def = LAB_FEATURES.find((f) => f.id === id)
    return state.value.features[id] ?? def?.defaultEnabled ?? false
  }

  async function setEnabled(id: string, enabled: boolean): Promise<void> {
    // 乐观更新，失败回滚
    const prev = state.value.features[id]
    const rivalId = enabled && EXCLUSIVE_SHELLS.includes(id as (typeof EXCLUSIVE_SHELLS)[number])
      ? EXCLUSIVE_SHELLS.find((other) => other !== id)
      : undefined
    const prevRival = rivalId ? state.value.features[rivalId] : undefined
    state.value.features[id] = enabled
    if (rivalId) state.value.features[rivalId] = false
    try {
      if (rivalId) await labSetFeature(rivalId, false)
      await labSetFeature(id, enabled)
      error.value = null
    } catch (cause) {
      state.value.features[id] = prev ?? false
      if (rivalId && prevRival !== undefined) state.value.features[rivalId] = prevRival
      error.value = normalizeError(cause).message
    }
  }

  return {
    state,
    loaded,
    error,
    features,
    activeIds,
    isEnabled,
    init,
    setEnabled,
  }
})
