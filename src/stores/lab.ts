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

/**
 * 互斥外壳：三套新界面都注入主题令牌 / 替换外壳，同时开启会互相覆盖、造成重复或混色界面。
 * 顺序即优先级：现代 > 多主题 > 琥珀金（与 uiTheme store 的 active 判定一致）。
 */
const EXCLUSIVE_SHELLS = ['amber-ui', 'penpot-ui', 'pro-ui'] as const

export const useLabStore = defineStore('lab', () => {
  const state = ref<LabState>({ features: {} })
  const loaded = ref(false)
  const error = ref<string | null>(null)

  /**
   * 启动时加载一次实验室配置；历史配置若多个互斥外壳同时开启，
   * 只保留优先级最高者（pro > penpot > amber，顺序见 EXCLUSIVE_SHELLS），其余落盘关闭。
   */
  async function init(): Promise<void> {
    const next = await labGet()
    const openShells = EXCLUSIVE_SHELLS.filter((id) => next.features[id] ?? false)
    if (openShells.length > 1) {
      const winner = openShells[openShells.length - 1]
      for (const id of openShells) {
        if (id === winner) continue
        next.features[id] = false
        try {
          await labSetFeature(id, false)
        } catch (cause) {
          error.value = normalizeError(cause).message
        }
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
    // 乐观更新，失败回滚。开启互斥外壳时关闭其余全部（三套主题严格互斥）。
    const prev = state.value.features[id]
    const isShell = enabled && (EXCLUSIVE_SHELLS as readonly string[]).includes(id)
    const rivals = isShell
      ? EXCLUSIVE_SHELLS.filter((other) => other !== id)
      : []
    const prevRivals = rivals.map((other) => state.value.features[other])
    state.value.features[id] = enabled
    for (const other of rivals) state.value.features[other] = false
    try {
      for (const other of rivals) await labSetFeature(other, false)
      await labSetFeature(id, enabled)
      error.value = null
    } catch (cause) {
      state.value.features[id] = prev ?? false
      rivals.forEach((other, i) => {
        if (prevRivals[i] !== undefined) state.value.features[other] = prevRivals[i]
      })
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
