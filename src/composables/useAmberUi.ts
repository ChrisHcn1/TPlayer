/**
 * 琥珀金新界面（实验室：amber-ui）判定入口
 *
 * 统一收口：组件/视图一律经本 composable 判定琥珀金界面是否生效，
 * 不直接 import mount.ts 的 isFeatureEnabled，便于后续门控策略调整。
 *
 * 响应性：isFeatureEnabled 内部读取 lab store 的 state（ref），在 computed
 * 渲染上下文中天然响应——开关切换即时生效，无需事件通知。
 */
import { computed, type ComputedRef } from 'vue'

import { isFeatureEnabled } from '../lab/mount'

export function useAmberUi(): ComputedRef<boolean> {
  return computed(() => isFeatureEnabled('amber-ui'))
}
