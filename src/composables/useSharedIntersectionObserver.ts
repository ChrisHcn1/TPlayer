/**
 * 共享的 IntersectionObserver：网格里每张卡各自 new 一个观察器（数百~数千实例）
 * 会造成明显的内存与调度开销。这里全局只建一个观察器，回调按元素分发，
 * 触发后自动停止观察该元素（一次性懒加载语义）。
 */
type LazyCallback = () => void

let observer: IntersectionObserver | null = null
const callbacks = new Map<Element, LazyCallback>()

function ensureObserver(): IntersectionObserver | null {
  if (typeof IntersectionObserver === 'undefined') return null
  if (observer) return observer
  observer = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue
        const cb = callbacks.get(entry.target)
        if (!cb) continue
        callbacks.delete(entry.target)
        observer?.unobserve(entry.target)
        cb()
      }
    },
    { rootMargin: '300px 0px' },
  )
  return observer
}

/**
 * 观察元素直到首次进入视口附近，随后执行一次回调并自动解除观察。
 * 返回清理函数，供组件卸载时调用（避免元素已移除仍持有引用）。
 */
export function observeOnce(el: Element, callback: LazyCallback): () => void {
  const io = ensureObserver()
  if (!io) {
    // 环境不支持观察器：立即加载（仍走封面模块缓存，代价可控）
    callback()
    return () => {}
  }
  callbacks.set(el, callback)
  io.observe(el)
  return () => {
    if (!callbacks.delete(el)) return
    observer?.unobserve(el)
  }
}
