/**
 * 多主题界面（实验室：penpot-ui）判定入口
 *
 * 与 useAmberUi 对称：组件/视图经本 composable 判定多主题界面是否生效，
 * 不直接 import mount.ts 的 isFeatureEnabled，便于后续门控策略调整。
 */
import { computed, type ComputedRef } from 'vue'

import { isFeatureEnabled } from '../lab/mount'

export function usePenpotUi(): ComputedRef<boolean> {
  return computed(() => isFeatureEnabled('penpot-ui'))
}
