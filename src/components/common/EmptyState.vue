<script setup lang="ts">
/**
 * 空状态占位组件（通用）
 * 统一各页面的“无数据”表现，避免每个视图各写一套。
 */
import { computed } from 'vue'

import Icon from './Icon.vue'
import { t } from '../../i18n'

interface Props {
  /** 主文案 */
  title?: string
  /** 补充说明 */
  description?: string
  /** 语义图标名（默认空盒；loading/error 未显式给时用内置图标） */
  icon?: string
  /** 状态变体：空 / 加载中 / 错误。统一六态中的三种占位呈现与无障碍语义 */
  variant?: 'empty' | 'loading' | 'error'
}

const props = withDefaults(defineProps<Props>(), {
  title: '',
  description: '',
  icon: '',
  variant: 'empty',
})

const resolvedIcon = computed(
  () => props.icon || (props.variant === 'loading' ? 'loader' : props.variant === 'error' ? 'alert-triangle' : 'inbox'),
)
const titleText = computed(() => {
  if (props.title) return props.title
  if (props.variant === 'loading') return t('emptyState.loading')
  if (props.variant === 'error') return t('emptyState.error')
  return t('emptyState.defaultTitle')
})
</script>

<template>
  <div
    class="empty-state"
    :class="`empty-state--${variant}`"
    :role="variant === 'error' ? 'alert' : variant === 'loading' ? 'status' : undefined"
    :aria-live="variant === 'error' ? 'assertive' : variant === 'loading' ? 'polite' : undefined"
  >
    <Icon
      class="empty-state__icon"
      :name="resolvedIcon"
      :size="32"
      :spin="variant === 'loading'"
    />
    <p class="empty-state__title">{{ titleText }}</p>
    <p v-if="description" class="empty-state__description">{{ description }}</p>
    <div v-if="$slots.default" class="empty-state__action">
      <slot />
    </div>
  </div>
</template>

<style scoped>
.empty-state {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
  min-height: 200px;
  padding: var(--space-8) var(--space-4);
  color: var(--color-text-secondary);
  text-align: center;
}

.empty-state__icon {
  color: var(--color-text-tertiary);
}

.empty-state--error .empty-state__icon {
  color: var(--color-error, #f87171);
}

.empty-state__title {
  margin: 0;
  font-size: var(--font-size-md);
  color: var(--color-text-secondary);
}

.empty-state__description {
  margin: 0;
  font-size: var(--font-size-sm);
  color: var(--color-text-tertiary);
}

.empty-state__action {
  margin-top: var(--space-3);
}
</style>
