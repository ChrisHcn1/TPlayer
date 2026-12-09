<script setup lang="ts">
/**
 * 琥珀金交互外壳（AmberShell）—— 与默认五区外壳 / 触屏外壳**并列的替代外壳**
 *
 * 设计概念：专业音频机控制台。主网格两行三列：
 *   行：36px 标题行 / 1fr 内容；列：64px 图标轨 / 1fr 内容 / 340px 播放甲板。
 * 交互模型与默认外壳彻底不同：
 *  - 无底部播放条：走带 / 进度 / 音量 / 歌词 / 队列全部内嵌进右侧常驻甲板（AmberDeck）；
 *  - 左侧 64px 极窄图标轨（AmberRail）：icon-only 导航 + hover tooltip + 金色胶囊激活态；
 *  - 中央内容宿主（ShellViewHost）原样承载全部路由视图（KeepAlive 策略与其它外壳同源）；
 *    页面标题由各视图自身的页头提供，本外壳不再额外渲染一层页头，避免标题重复。
 *
 * 根节点保留 `.app-shell` class：lab-backdrop.css 以全局选择器
 * `html[data-backdrop] .app-shell` 命中它，皮肤配色 / 壁纸实验功能不受影响；
 * 双类选择器 `.app-shell.amber-shell` 特异性更高，可稳定压过父级外壳网格规则。
 * Toast / Dialog / ContextMenu / CommandPalette 等全局浮层由 App.vue 在外壳之外
 * 统一渲染，本组件不重复挂载。
 */
import { PLATFORM_CAPS } from '../../utils/platform'
import TitleBar from '../layout/TitleBar.vue'
import ShellViewHost from '../layout/ShellViewHost.vue'
import AmberRail from './AmberRail.vue'
import AmberDeck from './AmberDeck.vue'

/** 底纹层（皮肤配色实验）：由 App.vue 传入，保持与原外壳一致的表现 */
const props = withDefaults(defineProps<{ backdrop?: boolean }>(), { backdrop: false })

const caps = PLATFORM_CAPS
</script>

<template>
  <div class="app-shell amber-shell" :class="{ 'amber-shell--backdrop': props.backdrop }">
    <!-- 皮肤管理系统·窗口底纹层：铺满全窗、置于内容之下 -->
    <div v-if="props.backdrop" class="app-backdrop" aria-hidden="true" />

    <!-- 标题行（跨全宽）：拖拽区 + 窗口控制由 TitleBar 承担 -->
    <header class="amber-shell__titlebar" :class="{ 'u-drag-region': caps.windowControls }">
      <TitleBar />
    </header>

    <!-- 左侧 64px 极窄图标轨 -->
    <AmberRail class="amber-shell__rail" />

    <!-- 中央内容区：全部路由视图（页面标题由视图自身页头提供，避免重复渲染） -->
    <main class="amber-shell__content">
      <div class="amber-shell__scroll u-scroll" data-scroll-root>
        <div class="amber-shell__pad">
          <!-- 三个外壳共用的内容宿主：RouterView + 常驻 KeepAlive -->
          <ShellViewHost />
        </div>
      </div>
    </main>

    <!-- 右侧 340px 常驻播放甲板（取代底部播放条） -->
    <AmberDeck class="amber-shell__deck" />
  </div>
</template>

<style scoped>
/* 双类选择器：特异性高于父级（App.vue）的 .app-shell / .app-shell--mobile scoped
   网格规则，避免默认五区布局覆盖本外壳的两行三列网格 */
.app-shell.amber-shell {
  /* 甲板列宽 340px：设计规格值，theme.css 无对应区域级 token，在组件根定义 */
  --amber-deck-w: 340px;
  display: grid;
  grid-template-columns: var(--size-sidebar-collapsed) minmax(0, 1fr) var(--amber-deck-w);
  grid-template-rows: var(--size-titlebar-h) minmax(0, 1fr);
  grid-template-areas:
    'title title title'
    'rail content deck';
  height: 100vh;
  /* 整窗不滚动，滚动只发生在内容区 / 甲板页签内部 */
  overflow: hidden;
  color: var(--color-text-primary);
  background-color: var(--color-bg-base);
}

/* 皮肤配色 / 壁纸实验开启时：外壳与各表层半透明，与 lab-backdrop.css
   对原外壳的处理保持一致，避免底纹被实底盖住 */
.amber-shell--backdrop.app-shell.amber-shell {
  background-color: transparent;
}

.amber-shell--backdrop .amber-shell__titlebar,
.amber-shell--backdrop .amber-shell__content,
.amber-shell--backdrop .amber-shell__rail,
.amber-shell--backdrop .amber-shell__deck {
  background-color: color-mix(in srgb, var(--color-bg-surface) 88%, transparent);
}

.amber-shell__titlebar {
  grid-area: title;
  min-width: 0;
  background-color: var(--color-bg-sidebar);
  border-bottom: 1px solid var(--color-border-subtle);
}

.amber-shell__rail {
  grid-area: rail;
  min-width: 0;
  min-height: 0;
}

.amber-shell__deck {
  grid-area: deck;
  min-width: 0;
  min-height: 0;
}

.amber-shell__content {
  grid-area: content;
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  /* 内容区底色与外壳一致，视图卡片以外的剩余区域不再是一整块空白面板 */
  background-color: var(--color-bg-base);
}

/* 滚动容器自身不带 padding：滚动位置保持与视图内 sticky 表头不受内边距干扰 */
.amber-shell__scroll {
  flex: 1 1 auto;
  min-height: 0;
  /* 内容区只纵向滚动：任何子元素的横向溢出都不应在窗口底部生成横向滚动条，
     否则会留下一条"原播放条位置"的空带 */
  overflow-x: hidden;
}

.amber-shell__pad {
  padding: var(--space-4);
  background-color: var(--color-bg-surface);
  border-radius: var(--radius-md);
  box-shadow: 0 2px 12px rgba(15, 17, 21, 0.08);
}
</style>
