<script setup lang="ts">
/**
 * 五星评分（可点击 / 只读）。
 * 与 TrackInfoPanel 的打分逻辑一致：点击第 n 颗设为 n 星，再次点击当前值清除。
 * 用于曲目行、信息面板等需要就地打分的场景；后端走 libraryStore.setRating（乐观更新）。
 */
import { t } from '../../i18n'
import Icon from './Icon.vue'

const props = withDefaults(
  defineProps<{
    value: number | null | undefined
    size?: number
    /** 只读展示（如虚拟轨 / 无权限场景） */
    readonly?: boolean
  }>(),
  { size: 14, readonly: false },
)

const emit = defineEmits<{
  (e: 'change', rating: number | null): void
}>()

const STARS = [1, 2, 3, 4, 5]

function isOn(star: number): boolean {
  return (props.value ?? 0) >= star
}

function onStar(star: number): void {
  if (props.readonly) return
  const next = props.value === star ? null : star
  emit('change', next)
}
</script>

<template>
  <span
    class="star-rating"
    :class="{ 'star-rating--readonly': readonly }"
    :aria-label="t('info.rating')"
    @click.stop
    @dblclick.stop
  >
    <button
      v-for="star in STARS"
      :key="star"
      type="button"
      class="star-rating__star"
      :class="{ 'star-rating__star--on': isOn(star) }"
      :disabled="readonly"
      :aria-label="t('info.ratingSet', { stars: star })"
      :title="t('info.ratingSet', { stars: star })"
      @click="onStar(star)"
    >
      <Icon :name="isOn(star) ? 'star-filled' : 'star'" :size="size" />
    </button>
  </span>
</template>

<style scoped>
.star-rating {
  display: inline-flex;
  align-items: center;
  gap: 1px;
  flex: 0 0 auto;
}

.star-rating__star {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 1px;
  color: var(--color-text-tertiary);
  background: transparent;
  border: 0;
  cursor: pointer;
  line-height: 1;
}

.star-rating__star:hover:not(:disabled) {
  color: var(--color-warning, #eab308);
}

.star-rating__star--on {
  color: var(--color-warning, #eab308);
}

.star-rating--readonly .star-rating__star {
  cursor: default;
}
</style>
