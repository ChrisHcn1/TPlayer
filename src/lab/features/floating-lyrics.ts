/**
 * 实验室·悬浮歌词
 *
 * 按平台能力分流到三种呈现：
 *  - 桌面 Tauri：后端创建独立 WebView 窗口（label = "floating-lyrics"），可拖动 /
 *    置顶 / 半透明；窗口挂载 src/floating-lyrics/App.vue，主窗口最小化不影响显示。
 *  - Android Tauri：**原生系统级悬浮窗**（WindowManager，覆盖其他 App / 锁屏 / 车机），
 *    由 src/native/floatingLyrics 桥把歌词 / 进度 / 样式推给原生层，详见下方同步逻辑。
 *  - 浏览器预览：无窗口 / 无原生悬浮能力，使用应用内浮层（FloatingLyricsOverlay）。
 *
 * 三个分支共用 enable / open / close / toggleVisible 对外契约，调用方无需判平台。
 */
import { computed, ref } from 'vue'

import { isTauriRuntime, callCommand } from '../../services/ipc'
import { listen } from '@tauri-apps/api/event'
import { isAndroid, isWindows } from '../../utils/platform'
import { isFeatureEnabled } from '../mount'
import { androidFloatingLyrics } from '../../native/floatingLyrics'
import { useFloatingLyricsSettings } from '../../stores/floatingLyricsSettings'

const isTauri = isTauriRuntime()
/** Android Tauri：原生悬浮窗 */
const useNative = isAndroid()
/** 桌面 Tauri：独立窗口 */
const useWindow = isTauri && !useNative
/** 浏览器预览 / 其他：应用内浮层（即 open/close 的最终兜底分支） */

/** 应用内浮层（web）与原生悬浮窗（android）共用的「期望可见」状态 */
const overlayVisible = ref(false)
/** 桌面端悬浮窗口是否已开的乐观状态 */
const windowOpen = ref(false)
/** Windows 桌面任务栏歌词窗口是否已开 */
const taskbarOpen = ref(false)

/** 从持久化配置恢复显隐状态（在 App.vue 数据就绪后调用，避免 Pinia 未初始化） */
function restoreVisibility(): void {
  const s = useFloatingLyricsSettings()
  overlayVisible.value = s.visible
  windowOpen.value = s.visible
  taskbarOpen.value = s.taskbarVisible
}

/** 持久化显隐状态：退出前什么样，下次启动就什么样 */
function persistVisibility(): void {
  const s = useFloatingLyricsSettings()
  s.visible = useWindow ? windowOpen.value : overlayVisible.value
  s.taskbarVisible = taskbarOpen.value
}
/** 任务栏歌词是否可用：仅 Windows 桌面 Tauri（其余平台无任务栏概念） */
const taskbarAvailable = useWindow && isWindows()

// 桌面浮窗 / 任务栏窗是独立 WebView，关闭按钮在它们自己的上下文执行，
// 主窗口 localStorage 收不到更新。后端在 close 命令里广播，主窗口监听后把
// 「期望可见」写成 false，下次启动才不会误恢复。（浮窗自身也会收到，但无害）
if (isTauri && !useNative && typeof window !== 'undefined') {
  void listen<{ visible: boolean }>('floating-lyrics-visibility', (event) => {
    if (event.payload.visible === false) {
      windowOpen.value = false
      persistVisibility()
    }
  })
  void listen<{ visible: boolean }>('taskbar-lyrics-visibility', (event) => {
    if (event.payload.visible === false) {
      taskbarOpen.value = false
      persistVisibility()
    }
  })
}

// 原生悬浮窗关闭按钮回传（仅 Android）：同步「期望可见」状态，避免开关与实际显示脱节。
if (typeof window !== 'undefined' && isAndroid()) {
  window.addEventListener('android-floating-lyrics', (ev) => {
    const detail = (ev as CustomEvent<{ visible: boolean }>).detail
    if (detail && typeof detail.visible === 'boolean' && !detail.visible) {
      overlayVisible.value = false
      persistVisibility()
    }
  })
}

export function useFloatingLyrics() {
  const enabled = computed(() => isFeatureEnabled('floating-lyrics'))
  /** 当前是否「显示」：按实际呈现方式取对应状态 */
  const isOpen = computed(() => (useWindow ? windowOpen.value : overlayVisible.value))

  async function open(): Promise<void> {
    if (useWindow) {
      try {
        await callCommand('floating_lyrics_open')
        windowOpen.value = true
        persistVisibility()
      } catch (e) {
        console.error('[floating-lyrics] 打开悬浮窗口失败:', e)
        throw e
      }
      return
    }
    if (useNative) {
      overlayVisible.value = true
      persistVisibility()
      // 未授予「显示在其他应用上」权限时无法显示：引导去系统设置，返回后再次切换即可。
      if (!androidFloatingLyrics.canDrawOverlay()) {
        androidFloatingLyrics.requestPermission()
        return
      }
      androidFloatingLyrics.show()
      return
    }
    overlayVisible.value = true
    persistVisibility()
  }

  async function close(): Promise<void> {
    if (useWindow) {
      try {
        await callCommand('floating_lyrics_close')
      } catch (e) {
        console.error('[floating-lyrics] 关闭悬浮窗口失败:', e)
      }
      windowOpen.value = false
      persistVisibility()
      return
    }
    if (useNative) {
      androidFloatingLyrics.hide()
      overlayVisible.value = false
      persistVisibility()
      return
    }
    overlayVisible.value = false
    persistVisibility()
  }

  async function toggleVisible(): Promise<void> {
    if (isOpen.value) await close()
    else await open()
  }

  /** 原生关闭按钮回传：同步「期望可见」状态，避免开关与实际显示脱节 */
  function syncNativeHidden(): void {
    if (useNative) {
      overlayVisible.value = false
      persistVisibility()
    }
  }

  /** 打开任务栏歌词（启动时恢复用；不走 toggle 避免误关） */
  async function openTaskbar(): Promise<void> {
    if (!taskbarAvailable || taskbarOpen.value) return
    try {
      await callCommand('taskbar_lyrics_open')
      taskbarOpen.value = true
    } catch (e) {
      console.error('[floating-lyrics] 恢复任务栏歌词失败:', e)
    }
    persistVisibility()
  }

  async function toggleTaskbar(): Promise<void> {
    if (!taskbarAvailable) return
    try {
      if (taskbarOpen.value) {
        await callCommand('taskbar_lyrics_close')
        taskbarOpen.value = false
      } else {
        await callCommand('taskbar_lyrics_open')
        taskbarOpen.value = true
      }
    } catch (e) {
      console.error('[floating-lyrics] 切换任务栏歌词失败:', e)
    }
    persistVisibility()
  }

  return {
    restoreVisibility,
    enabled,
    isOpen,
    overlayVisible,
    windowOpen,
    taskbarAvailable,
    taskbarOpen,
    openTaskbar,
    toggleTaskbar,
    open,
    close,
    toggleVisible,
    syncNativeHidden,
  }
}
