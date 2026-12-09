/**
 * useWindowShape —— 把窗口形态同步到 `<html data-window-shape>`
 *
 * 唯一消费者是 assets/styles/window-radius.css：窗口化（normal）时给全窗各表层加圆角，
 * 最大化 / 全屏时恢复直角（贴边圆角会被屏幕裁掉，观感更差）。
 * 移动端 / 车机没有「窗口化」概念，直接不写该属性 → 样式完全不生效。
 */
import { onBeforeUnmount, onMounted } from 'vue'

import { readWindowShape, watchWindowShape, type WindowShape } from '../services/window'
import { PLATFORM_CAPS } from '../utils/platform'

export function useWindowShape(): void {
  if (!PLATFORM_CAPS.desktopLayout) return

  let stop: (() => void) | null = null
  let alive = true

  function apply(shape: WindowShape): void {
    if (alive) document.documentElement.setAttribute('data-window-shape', shape)
  }

  // 首帧先按窗口化（圆角）渲染，异步查询结果再纠正：避免启动瞬间「直角 → 圆角」闪一下
  apply('normal')

  onMounted(() => {
    void readWindowShape().then(apply)
    stop = watchWindowShape(apply)
  })

  onBeforeUnmount(() => {
    alive = false
    stop?.()
  })
}
