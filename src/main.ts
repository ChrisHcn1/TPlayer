/**
 * 应用入口（M0 骨架）
 * 职责：创建 Vue 应用、装配 Pinia 与 Router、挂载根组件。
 * 明确约束：入口层不承载任何业务逻辑，业务一律下沉到 stores / services。
 */
import { createApp } from 'vue'
import { createPinia } from 'pinia'
import { invoke } from '@tauri-apps/api/core'

import App from './App.vue'
import { router } from './router'
import { applySessionCapabilities, currentPlatform } from './utils/platform'
import { initAppVisibility } from './composables/useAppVisibility'
import { bufferAndroidMediaEvents } from './services/androidMedia'
import { THEME_STORAGE_KEY } from './constants'
import { applyAccent } from './skins/visuals'
import './assets/styles/theme.css'
import './assets/styles/main.css'
// 实验室·窗口底纹：必须在 main.css 之后导入，才能以同源后置规则覆盖 body / 表层的
// 不透明背景（仅当 <html data-backdrop> 存在时生效，关闭时零影响）。
import './assets/styles/lab-backdrop.css'
// 窗口化圆角：必须在 main.css / lab-backdrop.css 之后，才能覆盖 body 的不透明底色
// （仅 <html data-window-shape="normal"> 时生效，见 composables/useWindowShape.ts）
import './assets/styles/window-radius.css'
// 曲目虚拟列表（RecycleScroller）基础样式
import 'vue-virtual-scroller/dist/vue-virtual-scroller.css'

/**
 * 桌面小组件窗口请求跳转的页签：先写入 localStorage 再唤起主窗口，
 * 主窗口无论是已存在（storage 事件）还是刚被创建（启动时读取）都能落到目标页。
 */
const PENDING_ROUTE_KEY = 'tplayer.widget.pendingRoute'

async function consumePendingRoute(): Promise<void> {
  let path: string | null = null
  try {
    path = localStorage.getItem(PENDING_ROUTE_KEY)
  } catch {
    return
  }
  if (!path) return
  try {
    localStorage.removeItem(PENDING_ROUTE_KEY)
  } catch {
    /* 清理失败不影响本次跳转 */
  }
  try {
    await router.push(path)
  } catch {
    /* 路由不可用：停留在当前页 */
  }
}

/** 多窗口外观同步：主题 / 强调色在小组件里切换后，主窗口实时跟随 */
function setupCrossWindowAppearance(): void {
  const ACCENT_KEY = 'tplayer.skins.accent'
  window.addEventListener('storage', (event) => {
    if (event.key === THEME_STORAGE_KEY) {
      const theme = event.newValue === 'light' ? 'light' : 'dark'
      document.documentElement.setAttribute('data-theme', theme)
    } else if (event.key === ACCENT_KEY) {
      applyAccent(event.newValue)
    } else if (event.key === PENDING_ROUTE_KEY && event.newValue) {
      void consumePendingRoute()
    }
  })
}

async function bootstrap(): Promise<void> {
  // 挂载前建立统一可见性状态：后台启动时不按前台频率渲染，也避免漏掉首个状态变化。
  initAppVisibility()
  // 车机语音/浏览指令可能早于 Vue 挂载；先缓冲，App.vue 挂载时回放。
  bufferAndroidMediaEvents()
  const app = createApp(App)

  app.use(createPinia())
  // 路由插件必须在 mount 前注册：App.vue 与各布局组件均依赖 useRoute/useRouter 注入，
  // 漏注册会导致 setup 阶段注入缺失并使整站白屏（本轮实测 P0 缺陷）。
  app.use(router)

  setupCrossWindowAppearance()
  void consumePendingRoute()

  // 默认语言已内联到 i18n 模块，首屏同步可用；不再 await fetch。
  // 用户选择的非默认语言在 App.vue 恢复设置后通过 initI18n 应用。
  // L-05：Wayland 会话下系统级全局快捷键不可用，挂载前向 Rust 取会话类型
  // 校正能力表——必须早于 app.mount，保证组件 setup 读到的就是最终值。
  if (currentPlatform() === 'linux') {
    try {
      applySessionCapabilities({ wayland: await invoke<boolean>('session_is_wayland') })
    } catch {
      /* 探测失败保持默认（按可用处理），系统快捷键注册失败本就静默降级 */
    }
  }
  app.mount('#app')
}

void bootstrap()
