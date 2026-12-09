/**
 * 网格分页：大曲库一次挂载数千张卡会拖慢首屏与滚动。这里先渲染 pageSize 张，
 * 底部哨兵进入视口时再追加下一批，DOM 实例数与实时节点数随滚动线性增长而非
 * 一次性全量创建。与 CSS content-visibility 叠加后，离屏卡片既不布局也不绘制。
 *
 * 交互（右键/播放/打开）与完整列表一致，只是按需挂载；搜索词变化由 source
 * 引用变化驱动 watch 自动重置到第一页。
 */
import { computed, onScopeDispose, ref, watch, type Ref } from 'vue'

const DEFAULT_PAGE_SIZE = 120

export function useGridPaging<T>(source: Ref<T[]>, pageSize = DEFAULT_PAGE_SIZE) {
  const limit = ref(pageSize)
  const sentinel = ref<HTMLElement | null>(null)
  let observer: IntersectionObserver | null = null

  const visibleItems = computed(() => source.value.slice(0, limit.value))
  const hasMore = computed(() => limit.value < source.value.length)

  onScopeDispose(dispose)

  function loadMore(): void {
    if (!hasMore.value) return
    limit.value = Math.min(limit.value + pageSize, source.value.length)
  }

  function reset(): void {
    limit.value = pageSize
  }

  // 数据源变化（搜索/重扫/切换筛选）时回到第一页，避免停留在大 limit 白白挂载。
  watch(source, reset)

  function dispose(): void {
    observer?.disconnect()
    observer = null
  }

  // 模板用 :ref="sentinel" 绑定底部元素；元素出现/消失时自动挂/摘观察器。
  watch(sentinel, (el) => {
    dispose()
    if (!el || typeof IntersectionObserver === 'undefined') return
    observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) loadMore()
      },
      { rootMargin: '600px 0px' },
    )
    observer.observe(el)
  })

  return { visibleItems, hasMore, loadMore, reset, sentinel }
}
