<script setup lang="ts">
/**
 * 外壳内容宿主：RouterView + 常驻 KeepAlive 的唯一装配处。
 *
 * 三个界面外壳（经典 App.vue / 琥珀金 AmberShell / 清新 PenpotShell）此前各自复制
 * 了一份相同装配，容易在调整缓存策略时彼此漂移；这里收敛为单一实现：
 *  - `meta.keepAlive === true` 的路由进入 KeepAlive（列表页数据 / 滚动位置保持）；
 *  - 非缓存路由（详情页等）每次进入重新创建，期间用空占位替换 KeepAlive 子节点，
 *    保证列表页缓存不被挤出。
 */
import { defineComponent } from 'vue'
import { RouterView, type RouteMeta } from 'vue-router'

/** 非缓存路由期间 KeepAlive 内部的空占位 */
const IdlePlaceholder = defineComponent({
  name: 'ShellIdlePlaceholder',
  render: () => null,
})

/** meta 为弱类型（RouteMeta 索引签名），显式布尔守卫，避免脏 meta 直接参与分支 */
function isCacheable(meta: RouteMeta): boolean {
  return meta.keepAlive === true
}
</script>

<template>
  <RouterView v-slot="{ Component, route: currentRoute }">
    <!-- 常驻 KeepAlive：缓存开关由路由 meta.keepAlive 决定 -->
    <KeepAlive :max="12">
      <component
        :is="isCacheable(currentRoute.meta) ? Component : IdlePlaceholder"
        :key="isCacheable(currentRoute.meta) ? `view:${String(currentRoute.name)}` : 'idle'"
      />
    </KeepAlive>
    <!-- 非缓存路由（详情页等）：每次进入重新创建，配合上面 KeepAlive 保住列表页缓存 -->
    <component v-if="!isCacheable(currentRoute.meta)" :is="Component" :key="currentRoute.fullPath" />
  </RouterView>
</template>
