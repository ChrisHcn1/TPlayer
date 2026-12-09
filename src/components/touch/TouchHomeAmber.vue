<script setup lang="ts">
/**
 * 实验室·琥珀金界面（amber-ui）—— 触屏主页卡片网格
 *
 * 设计稿「移动端曲库主页」：卡片网格替代横向快捷条，分类一步直达。
 * 数据源复用 useNavGroups()（amber 开启时含「播放列表」组：DSD 精选 / 歌单 /
 * 用户歌单），不硬编码导航项；搜索作为独立卡片收尾。
 * 由 TouchShell 在 amber-ui 开启且位于主页（/songs）时渲染。
 */
import { computed } from 'vue'
import { useRouter } from 'vue-router'

import { useNavGroups } from '../../composables/useNavGroups'
import { t } from '../../i18n'
import Icon from '../common/Icon.vue'

const router = useRouter()
const { sections } = useNavGroups()

/** 卡片：播放列表组（DSD 精选 / 歌单 / 用户歌单）+ 曲库分类（去掉当前主页项）+ 搜索 */
const cards = computed(() => {
  const playlists = sections.value.find((section) => section.group === 'playlists')?.items ?? []
  const library = (sections.value.find((section) => section.group === 'library')?.items ?? []).filter(
    (item) => item.name !== 'songs',
  )
  return [
    ...playlists,
    ...library,
    { name: 'search', path: '/search', label: t('nav.search'), icon: 'search' },
  ]
})
</script>

<template>
  <nav class="amber-home" :aria-label="t('lab.touchUi.librarySection')">
    <button
      v-for="card in cards"
      :key="card.name"
      type="button"
      class="amber-home__card"
      @click="router.push(card.path)"
    >
      <Icon :name="card.icon" :size="20" />
      <span class="amber-home__label">{{ card.label }}</span>
    </button>
  </nav>
</template>

<style scoped>
/*
 * 主页顶部只占「一行」高度：卡片横向滚动，绝不再堆成多行网格。
 * 原版 4 列网格在分类/歌单较多时会占 2~3 行，把下方 SongsView 播放列表挤到
 * 只剩几行（用户反馈「顶部按钮太多看不到几行」）。改为单行滑动条后纵向固定。
 */
.amber-home {
  flex: 0 0 auto;
  display: flex;
  flex-wrap: nowrap;
  gap: var(--space-2);
  padding: var(--space-2) var(--space-3);
  overflow-x: auto;
  overflow-y: hidden;
  scroll-snap-type: x proximity;
  scrollbar-width: none;
  border-bottom: 1px solid var(--color-border-subtle);
}

.amber-home::-webkit-scrollbar {
  display: none;
}

.amber-home__card {
  display: flex;
  flex: 0 0 auto;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-1);
  width: 80px;
  min-height: 64px;
  padding: var(--space-1);
  font: inherit;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-lg);
  cursor: pointer;
  scroll-snap-align: start;
  -webkit-tap-highlight-color: transparent;
}

.amber-home__card:active {
  color: var(--color-brand);
  background-color: var(--color-bg-selected);
  border-color: var(--color-brand);
}

.amber-home__label {
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
