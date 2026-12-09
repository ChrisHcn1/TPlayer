/**
 * Android / 车机返回键统一处理。
 *
 * 背景：Tauri 默认没有接管物理返回键与方向盘返回键，按一次直接退出 Activity
 * （音频随之后台化甚至被杀）。Android 的交互约定是「先关最上层浮层，再退页面，
 * 到首页后才退到后台（音频继续播放）」。
 *
 * 实现分两段：
 *  1. 原生（MainActivity）在返回键回调里 evaluateJavascript 调用
 *     `window.__tplayerHandleBack()`；返回 true 表示前端已消费，false 表示
 *     前端无法再回退，由原生 moveTaskToBack(true) 把任务退到后台。
 *  2. 前端各层按 BACK_PRIORITY 从高到低注册自己的关闭逻辑，谁先命中谁消费。
 *     浮层之间是覆盖关系而不是并列关系，因此优先级必须与视觉 z 序一致，
 *     否则会出现「关掉下面的页面、上面的浮层还在」的错位。
 */

export type BackHandler = () => boolean

export const BACK_PRIORITY = {
  /** 确认框 / 输入框：最顶层模态，必须最先关闭 */
  dialog: 100,
  /** 右键菜单 */
  contextMenu: 98,
  /** 命令浮层 */
  commandPalette: 96,
  /** 驾驶模式内的队列快选浮层（z 430，盖住驾驶模式本体） */
  drivingQueue: 95,
  /** 驾驶模式：z-index 420，视觉上盖住面板与封面放大层，返回必须先关它 */
  drivingOverlay: 94,
  /** 封面放大层 */
  nowPlaying: 90,
  /** 悬浮歌词（Android 为原生系统悬浮窗） */
  floatingLyrics: 88,
  /** 歌词 / 队列 / 曲目信息面板（触屏与经典外壳共用同一状态） */
  panel: 82,
  /** 全屏播放页内部的展开区（均衡器、工具面板） */
  innerOverlay: 79,
  /** 全屏播放页 / 「更多」抽屉 */
  shellOverlay: 78,
  /** 车机壳（CarShell）：整壳级分层——队列 → 驾驶/停车 → 退出车机回曲库 */
  carShell: 40,
  /** 路由回退：最低优先级，只有其它层都关完了才走 */
  route: 10,
} as const

interface Registration {
  handler: BackHandler
  priority: number
  seq: number
}

const registrations: Registration[] = []
let seq = 0

/**
 * 注册一层返回逻辑，返回注销函数。
 * handler 返回 true 表示已消费本次返回；返回 false 表示不归它管，继续向下传递。
 */
export function registerBackHandler(handler: BackHandler, priority: number): () => void {
  const entry: Registration = { handler, priority, seq: ++seq }
  registrations.push(entry)
  return () => {
    const index = registrations.indexOf(entry)
    if (index >= 0) registrations.splice(index, 1)
  }
}

/** 依次询问各层，任一消费即返回 true */
export function dispatchBack(): boolean {
  const ordered = [...registrations].sort(
    (a, b) => b.priority - a.priority || b.seq - a.seq,
  )
  for (const entry of ordered) {
    try {
      if (entry.handler()) return true
    } catch {
      // 单层逻辑异常不应阻断返回，继续尝试下一层
    }
  }
  return false
}

let installed = false

/**
 * 向 window 挂载原生调用入口。幂等：重复调用不会覆盖已注册的层。
 * 必须返回真正的布尔值（原生用 evaluateJavascript 的 JSON 结果比对 "true"）。
 */
export function installAndroidBack(): void {
  if (installed) return
  installed = true
  ;(window as Window & { __tplayerHandleBack?: () => boolean }).__tplayerHandleBack = () =>
    dispatchBack()
}
