/**
 * 应用前台可见性（全平台唯一的前后台 / 焦点判定入口）
 *
 * 背景：过去『是否后台』散落在各组件里直接读 document.visibilityState，
 * Android / 桌面 / 车机的行为不一致；桌面切到后台仍以 4Hz 接收 Progress，
 * 反复唤醒 Vue 响应式、歌词计算与原生桥调用，是后台播放耗电/耗 CPU 的主因。
 *
 * 本模块统一：
 *  - WebView 的 visibilitychange / pagehide / pageshow；
 *  - 桌面窗口 blur / focus：窗口仍可见但失焦时只做轻量降频，不挂起频谱；
 *  - Android 原生生命周期经 `tplayer-app-visibility` 事件下发（车机等 WebView
 *    不一定会触发 visibilitychange）；
 *  - 桌面端后端窗口事件（最小化 / 隐藏到托盘 / 失焦）经 `main://visibility`
 *    下发，作为可见性的**权威来源**；
 *  - 状态变化时一次性通知后端：真正后台降低 Progress 推送频率并挂起 FFT；
 *    仅失焦时只降频，保证用户仍在看播放器时可视化正常工作。
 *
 * 播放本身（音频线程、MediaSession、原生悬浮歌词）不依赖本状态，
 * 降频只影响渲染与跨进程通信，不会打断播放。
 */
import { computed, readonly, ref, type ComputedRef, type Ref } from 'vue'
import { listen } from '@tauri-apps/api/event'

import { callCommand, isTauriRuntime } from '../services/ipc'

/**
 * 真正进入后台多久后才暂停重绘（频谱 rAF、模板高频刷新等）。
 *
 * 立即隐藏主界面会造成两个问题：浅色主题下整窗露出 body 白底（用户看到"白屏"），
 * 以及恢复时需要重新布局/首帧，出现可感知的等待。改为"保留界面 + 延迟休眠"：
 * 短暂切窗、被遮挡几秒都完全无感；确实长时间在后台才停掉绘制循环。
 */
const SUSPEND_DELAY_MS = 5000

const hiddenRef = ref(false)
const focusedRef = ref(true)
let initialized = false
/**
 * 是否曾真正获得过焦点。
 * 浏览器预览 / 无头环境下首次 hasFocus() 常为 false，若据此立即停渲染会白屏；
 * 只有「先聚焦、后失焦」才视为用户切到了别的窗口。
 */
const everFocusedRef = ref(false)
/** 上一次通知后端的 (hidden, focused) 组合，避免失焦抖动导致重复 IPC */
let lastKey: string | null = null
const listeners = new Set<(hidden: boolean) => void>()
const renderListeners = new Set<(active: boolean) => void>()
/** 已因长时间后台而暂停绘制（延迟生效，避免短暂切窗触发） */
const suspendedRef = ref(false)
let suspendTimer: ReturnType<typeof setTimeout> | null = null

/** 不考虑延迟的即时判定：窗口是否处于"应绘制"状态 */
const immediateActive = computed(
  () => !hiddenRef.value && (focusedRef.value || !everFocusedRef.value),
)

function setSuspended(next: boolean): void {
  if (suspendedRef.value === next) return
  suspendedRef.value = next
  for (const listener of renderListeners) listener(!next)
}

/** 后台超过 SUSPEND_DELAY_MS 才挂起绘制；回到前台立即恢复且不留残余计时器 */
function updateSuspension(): void {
  if (immediateActive.value) {
    if (suspendTimer !== null) {
      clearTimeout(suspendTimer)
      suspendTimer = null
    }
    setSuspended(false)
    return
  }
  if (suspendedRef.value || suspendTimer !== null) return
  suspendTimer = setTimeout(() => {
    suspendTimer = null
    setSuspended(true)
  }, SUSPEND_DELAY_MS)
}
/**
 * 后端下发的权威可见性（桌面端窗口事件）；null = 尚未收到（Android / 浏览器预览）。
 *
 * 桌面端以后端为准：WebView2 在窗口最小化 / 隐藏时不保证派发 DOM 事件，
 * 且还原后 `document.visibilityState` 可能仍滞后为 'hidden'。
 * 若以 DOM 为准，会出现「已最小化却在继续绘制」与「已还原却仍不绘制」两种反噬。
 */
let backendVisibility: { hidden: boolean; focused: boolean } | null = null

function readDocumentHidden(): boolean {
  return typeof document !== 'undefined' && document.visibilityState === 'hidden'
}

function readFocused(): boolean {
  if (typeof document === 'undefined' || typeof document.hasFocus !== 'function') return true
  return document.hasFocus()
}

/** 可见性 / 焦点变化 → 后端节流 + 前端订阅者；同一组合只通知一次 */
function apply(hidden: boolean, focused: boolean, source: 'dom' | 'backend' = 'dom'): void {
  if (source === 'backend') {
    backendVisibility = { hidden, focused }
  } else if (backendVisibility) {
    // 后端已给出权威的"是否可见"：DOM 只能补充焦点信息，不能覆盖隐藏判定
    hidden = backendVisibility.hidden
  }
  const hiddenChanged = hiddenRef.value !== hidden
  const firstApply = lastKey === null
  hiddenRef.value = hidden
  focusedRef.value = focused
  if (focused) everFocusedRef.value = true
  if (typeof document !== 'undefined') {
    document.documentElement.dataset.appVisible = hidden ? 'false' : 'true'
  }
  // 前后台/焦点变化后重新评估"延迟休眠"（短暂切窗不会触发）
  updateSuspension()

  const key = `${hidden ? '1' : '0'}${focused ? '1' : '0'}`
  if (key === lastKey) return
  lastKey = key

  // onHiddenChange 的订阅者只关心真正的前后台切换，失焦不触发渲染层暂停。
  if (firstApply || hiddenChanged) {
    for (const listener of listeners) listener(hidden)
  }
  if (isTauriRuntime()) {
    // 失败静默：浏览器预览 / 旧版后端缺命令时不影响播放与界面。
    void callCommand('player_set_app_backgrounded', {
      backgrounded: hidden,
      unfocused: !focused && !hidden,
    }).catch(() => {})
  }
}

/** 重新读取当前可见性并应用（窗口恢复 / 后端广播后调用） */
function refresh(): void {
  apply(readDocumentHidden(), readFocused(), 'dom')
}

function onVisibilityChange(): void {
  apply(readDocumentHidden(), readFocused())
}

function onPageHide(): void {
  apply(true, readFocused())
}

function onPageShow(): void {
  apply(readDocumentHidden(), readFocused())
}

function onWindowBlur(): void {
  apply(readDocumentHidden(), false)
}

function onWindowFocus(): void {
  apply(readDocumentHidden(), true)
}

function onNativeVisibility(event: Event): void {
  const detail = (event as CustomEvent<{ hidden?: boolean }>).detail
  apply(typeof detail?.hidden === 'boolean' ? detail.hidden : readDocumentHidden(), readFocused())
}

/**
 * 桌面端：挂接后端窗口事件监听。
 *
 * - `main://visibility`：后端在最小化 / 还原 / 隐藏到托盘 / 焦点变化时下发，
 *   是桌面端可见性的权威来源（后端同时据此降频推送、挂起 FFT）；
 * - `main://resumed`：窗口恢复可见，重新对齐一次本地可见性（DOM 状态可能滞后）。
 */
function attachTauriWindowEvents(): void {
  if (!isTauriRuntime()) return
  void listen<{ hidden?: boolean; focused?: boolean }>('main://visibility', (e) => {
    const detail = e.payload
    apply(
      typeof detail?.hidden === 'boolean' ? detail.hidden : readDocumentHidden(),
      typeof detail?.focused === 'boolean' ? detail.focused : readFocused(),
      'backend',
    )
  }).catch(() => {
    // 浏览器预览 / 旧版后端无此事件：忽略，DOM 判定继续生效
  })
  void listen('main://resumed', () => {
    refresh()
  }).catch(() => {})
}

/** 挂载全局监听（幂等）；在 main.ts 挂载应用前调用，避免首帧仍按前台频率渲染 */
export function initAppVisibility(): void {
  if (initialized || typeof document === 'undefined') return
  initialized = true
  document.addEventListener('visibilitychange', onVisibilityChange)
  window.addEventListener('pagehide', onPageHide)
  window.addEventListener('pageshow', onPageShow)
  window.addEventListener('blur', onWindowBlur)
  window.addEventListener('focus', onWindowFocus)
  window.addEventListener('tplayer-app-visibility', onNativeVisibility)
  attachTauriWindowEvents()
  apply(readDocumentHidden(), readFocused())
}

export interface AppVisibility {
  /** true = 应用不可见（后台 / 息屏 / 最小化） */
  hidden: Readonly<Ref<boolean>>
  /** hidden 的反义，便于模板条件渲染 */
  visible: ComputedRef<boolean>
  /** true = 窗口有焦点 */
  focused: Readonly<Ref<boolean>>
  /**
   * 是否应绘制主界面：后台（最小化 / 息屏 / 切到其他 App）或失焦被覆盖时为 false。
   * 初始未聚焦视为前台，避免浏览器预览 / 无头环境首帧白屏。
   */
  renderActive: ComputedRef<boolean>
  /** 非响应式读取，供工具函数避免建立依赖 */
  isHidden: () => boolean
  /** 重新读取当前可见性并应用（窗口恢复 / 后端广播后调用） */
  refresh: () => void
  /** 订阅前后台变化，返回取消订阅函数（失焦不触发） */
  onHiddenChange: (listener: (hidden: boolean) => void) => () => void
  /** 订阅绘制开关变化（后台与失焦都触发），返回取消订阅函数 */
  onRenderActiveChange: (listener: (active: boolean) => void) => () => void
}

/** 延迟休眠后的绘制开关：true 表示可以绘制（前台立即为 true，后台超过 5s 为 false） */
const renderActive = computed(() => !suspendedRef.value)

export function useAppVisibility(): AppVisibility {
  initAppVisibility()
  return {
    hidden: readonly(hiddenRef),
    visible: computed(() => !hiddenRef.value),
    focused: readonly(focusedRef),
    renderActive,
    isHidden: () => hiddenRef.value,
    refresh,
    onHiddenChange(listener) {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    onRenderActiveChange(listener) {
      renderListeners.add(listener)
      return () => renderListeners.delete(listener)
    },
  }
}
