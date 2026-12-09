<script setup lang="ts">
/**
 * 实验室·触屏界面 —— 「全部功能」底部抽屉
 *
 * 设计意图：新界面用底部导航替代原顶部横向页签，但**不删减任何入口**。
 * 这里把原界面能到达的每一个路由与设置页签集中成一张大触屏网格，
 * 避免"新界面功能变少"。数据源一律复用 useNavGroups() / 路由表，不硬编码导航项顺序。
 */
import { computed, ref } from 'vue'
import { useRouter, useRoute } from 'vue-router'

import { useNavGroups } from '../../composables/useNavGroups'
import { resolveNavLabel } from '../../i18n/nav'
import { t } from '../../i18n'
import { PLATFORM_CAPS } from '../../utils/platform'
import { CONVERTER_UI_ENABLED } from '../../utils/hiddenPages'
import { carAutoDriveEnabled, isCarDevice, setCarAutoDrive } from '../../services/androidEnv'
import Icon from '../common/Icon.vue'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{
  (e: 'close'): void
  (e: 'back-to-classic'): void
}>()

const router = useRouter()
const route = useRoute()
const { sections } = useNavGroups()

/** 曲库组全部一级页签（songs/recent/favorites/artists/albums/cue/playlists） */
const libraryItems = computed(
  () => sections.value.find((s) => s.group === 'library')?.items ?? [],
)
/** 设置页各分页签：Android 不生成 tools / update，与 SettingsView.TAB_GROUPS 保持一致 */
const settingsTabs = computed(() => {
  const tabs = [
    { key: 'appearance', labelKey: 'settings.appearance', icon: 'sun' },
    { key: 'playback', labelKey: 'settings.playback', icon: 'play' },
    { key: 'library', labelKey: 'settings.library', icon: 'disc' },
    { key: 'lyrics', labelKey: 'settings.lyrics', icon: 'lyrics' },
    { key: 'report', labelKey: 'settings.report', icon: 'clock' },
    { key: 'lab', labelKey: 'settings.lab', icon: 'settings' },
    { key: 'about', labelKey: 'settings.about', icon: 'info' },
  ]
  if (PLATFORM_CAPS.updater) {
    tabs.push({ key: 'update', labelKey: 'settings.update', icon: 'download' })
  }
  // 格式转换 / 分轨导出入口默认隐藏，与 CONVERTER_UI_ENABLED 一起恢复
  if (CONVERTER_UI_ENABLED && PLATFORM_CAPS.audioConverter) {
    tabs.push({ key: 'tools', labelKey: 'settings.tools', icon: 'swap' })
  }
  return tabs
})

function go(path: string): void {
  if (route.path !== path) void router.push(path)
  emit('close')
}

/** 车机形态下的「自动进入驾驶模式」开关（localStorage 持久化，见 services/androidEnv） */
const carAutoDrive = ref(carAutoDriveEnabled())
function onCarAutoDriveChange(event: Event): void {
  const checked = (event.target as HTMLInputElement).checked
  carAutoDrive.value = checked
  setCarAutoDrive(checked)
}
</script>

<template>
  <Transition name="touch-sheet">
    <div v-if="props.open" class="touch-more" role="dialog" :aria-label="t('lab.touchUi.allFunctions')">
      <button class="touch-more__scrim" type="button" :aria-label="t('lab.touchUi.moreSheetClose')" @click="emit('close')" />
      <section class="touch-more__panel" :aria-label="t('lab.touchUi.allFunctions')">
        <header class="touch-more__head">
          <span class="touch-more__grabber" aria-hidden="true" />
          <h2 class="touch-more__title">{{ t('lab.touchUi.allFunctions') }}</h2>
        </header>

        <div class="touch-more__scroll u-scroll">
          <!-- 曲库：数据来自路由 meta，顺序与原侧栏/顶部页签完全一致 -->
          <h3 class="touch-more__section">{{ t('lab.touchUi.librarySection') }}</h3>
          <div class="touch-more__grid">
            <button
              v-for="item in libraryItems"
              :key="item.name"
              type="button"
              class="touch-more__tile"
              :class="{ 'touch-more__tile--active': route.path === item.path }"
              @click="go(item.path)"
            >
              <span class="touch-more__tile-icon"><Icon :name="item.icon" :size="22" /></span>
              <span class="touch-more__tile-label">{{ item.label }}</span>
            </button>
            <!-- 搜索：原界面由标题栏承载，不进 useNavGroups，此处显式补齐 -->
            <button type="button" class="touch-more__tile" :class="{ 'touch-more__tile--active': route.path === '/search' }" @click="go('/search')">
              <span class="touch-more__tile-icon"><Icon name="search" :size="22" /></span>
              <span class="touch-more__tile-label">{{ resolveNavLabel('nav.search') }}</span>
            </button>
            <!-- 收听报告：路由存在但无 nav meta，桌面侧栏也没有入口，此处补齐 -->
            <button type="button" class="touch-more__tile" :class="{ 'touch-more__tile--active': route.path === '/stats' }" @click="go('/stats')">
              <span class="touch-more__tile-icon"><Icon name="clock" :size="22" /></span>
              <span class="touch-more__tile-label">{{ t('lab.touchUi.stats') }}</span>
            </button>
          </div>

          <!-- 设置：每个页签直达，避免用户在新界面里找不到二级设置项 -->
          <h3 class="touch-more__section">{{ t('lab.touchUi.settingsSection') }}</h3>
          <div class="touch-more__grid">
            <button
              v-for="tabItem in settingsTabs"
              :key="tabItem.key"
              type="button"
              class="touch-more__tile"
              :class="{ 'touch-more__tile--active': route.path === `/settings/${tabItem.key}` }"
              @click="go(`/settings/${tabItem.key}`)"
            >
              <span class="touch-more__tile-icon"><Icon :name="tabItem.icon" :size="22" /></span>
              <span class="touch-more__tile-label">{{ t(tabItem.labelKey) }}</span>
            </button>
          </div>

          <!-- 车机：驾驶模式自动进入开关（仅识别为车机/桌面基座时出现） -->
          <div v-if="isCarDevice" class="touch-more__car">
            <span class="touch-more__car-label">
              <Icon name="disc" :size="20" />
              <span>{{ t('lab.touchUi.carAutoDrive') }}</span>
            </span>
            <input
              type="checkbox"
              class="touch-more__car-switch"
              :checked="carAutoDrive"
              :aria-label="t('lab.touchUi.carAutoDrive')"
              @change="onCarAutoDriveChange"
            />
          </div>

          <!-- 对比入口：一键关掉实验开关回到原界面 -->
          <div class="touch-more__compare">
            <button type="button" class="touch-more__classic" @click="emit('back-to-classic')">
              <Icon name="back" :size="18" />
              <span>{{ t('lab.touchUi.backToClassic') }}</span>
            </button>
          </div>
        </div>
      </section>
    </div>
  </Transition>
</template>

<style scoped>
.touch-more {
  position: fixed;
  inset: 0;
  /* 低于 --z-modal-backdrop / --z-modal：切换界面时全局弹窗仍应盖在最上层 */
  z-index: var(--z-dropdown, 100);
  display: flex;
  flex-direction: column;
  justify-content: flex-end;
  /* fixed 抽屉不受外壳 padding 影响，左右安全区需要在这里单独避让 */
  padding-left: var(--app-inset-left, 0px);
  padding-right: var(--app-inset-right, 0px);
}

.touch-more__scrim {
  position: absolute;
  inset: 0;
  width: 100%;
  border: 0;
  background-color: rgb(0 0 0 / 55%);
  -webkit-tap-highlight-color: transparent;
}

.touch-more__panel {
  position: relative;
  display: flex;
  flex-direction: column;
  max-height: min(82vh, 720px);
  padding-bottom: calc(var(--space-4) + var(--app-inset-bottom, 0px));
  background-color: var(--color-bg-elevated);
  border-radius: var(--radius-lg, 20px) var(--radius-lg, 20px) 0 0;
  box-shadow: 0 -8px 32px rgb(0 0 0 / 30%);
  overflow: hidden;
}

.touch-more__head {
  flex: 0 0 auto;
  padding: var(--space-2) var(--space-4) var(--space-3);
  text-align: center;
}

.touch-more__grabber {
  display: block;
  width: 36px;
  height: 4px;
  margin: 0 auto var(--space-3);
  border-radius: var(--radius-full);
  background-color: var(--color-text-tertiary);
  opacity: 0.5;
}

.touch-more__title {
  margin: 0;
  font-size: var(--font-size-lg);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
}

.touch-more__scroll {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  padding: 0 var(--space-4);
}

.touch-more__section {
  margin: var(--space-3) 0 var(--space-2);
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-tertiary);
}

/* 紧凑双列列表：一行一个入口，去掉大圆底图标，滚动距离与视觉噪声同步减半 */
.touch-more__grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: var(--space-2);
}

.touch-more__tile {
  display: flex;
  flex-direction: row;
  align-items: center;
  gap: var(--space-2);
  min-height: 48px;
  padding: 0 var(--space-3);
  font: inherit;
  color: var(--color-text-secondary);
  background-color: var(--color-bg-surface);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-md, 14px);
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
  transition: var(--transition-colors);
}

.touch-more__tile:active {
  background-color: var(--color-bg-active);
  transform: scale(0.98);
}

.touch-more__tile--active {
  color: var(--color-brand);
  border-color: var(--color-brand);
  background-color: var(--color-bg-selected);
}

.touch-more__tile-icon {
  display: inline-flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: center;
  color: var(--color-text-tertiary);
}

.touch-more__tile--active .touch-more__tile-icon {
  color: var(--color-brand);
}

.touch-more__tile-label {
  font-size: var(--font-size-sm);
  line-height: 1.2;
  text-align: left;
  word-break: break-word;
}

.touch-more__car {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
  margin: var(--space-4) 0 0;
  padding: var(--space-2) var(--space-3);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-lg);
}

.touch-more__car-label {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  min-height: 44px;
  font-size: var(--font-size-sm);
  color: var(--color-text-primary);
}

.touch-more__car-switch {
  width: 48px;
  height: 28px;
  accent-color: var(--color-brand);
  cursor: pointer;
}

.touch-more__compare {
  margin: var(--space-4) 0 var(--space-3);
}

.touch-more__classic {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  min-height: 44px;
  padding: 0 var(--space-4);
  font: inherit;
  font-size: var(--font-size-sm);
  color: var(--color-brand);
  background-color: transparent;
  border: 1px solid var(--color-brand);
  border-radius: var(--radius-full);
  cursor: pointer;
}

/* 平板：抽屉改为居中卡片，避免大屏上贴底出现过宽长条 */
@media (min-width: 720px) {
  .touch-more {
    align-items: center;
    justify-content: center;
  }

  .touch-more__panel {
    width: min(560px, 84vw);
    max-height: min(76vh, 680px);
    border-radius: var(--radius-lg, 20px);
  }
}

.touch-sheet-enter-active,
.touch-sheet-leave-active {
  transition: opacity 180ms ease;
}

.touch-sheet-enter-active .touch-more__panel,
.touch-sheet-leave-active .touch-more__panel {
  transition: transform 220ms cubic-bezier(0.2, 0.8, 0.2, 1);
}

.touch-sheet-enter-from,
.touch-sheet-leave-to {
  opacity: 0;
}

.touch-sheet-enter-from .touch-more__panel,
.touch-sheet-leave-to .touch-more__panel {
  transform: translateY(24px);
}
</style>
