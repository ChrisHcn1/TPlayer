/**
 * 桌面卡片小组件窗口入口（独立 WebView）
 *
 * 由 widget.html?id=<模块实例id>&type=<模块类型> 启动。
 * 与工作台窗口共用同一份 localStorage（布局 store）与后端 AppState，
 * 因此卡片脱离画布后展示的仍是真实播放 / 曲库数据。
 */
import { createApp } from 'vue'
import { createPinia } from 'pinia'

import App from './App.vue'
import { initI18n, t } from '../i18n'
import { getModuleDef } from '../lab/workspace/registry'
import { THEME_STORAGE_KEY } from '../constants'
import { applyAccent } from '../skins/visuals'
import '../assets/styles/theme.css'
import '../assets/styles/main.css'
import './window.css'

/** 与 stores/skins.ts 保持一致：强调色持久化键 */
const ACCENT_KEY = 'tplayer.skins.accent'

/** 跟随应用主题：小组件是独立 WebView，主题切换只广播到 localStorage，需要自己监听 */
function applyTheme(value: string | null): void {
  const theme = value === 'light' ? 'light' : 'dark'
  document.documentElement.setAttribute('data-theme', theme)
  document.documentElement.style.setProperty(
    '--boot-bg',
    theme === 'light' ? '#f0f1f4' : '#0f1115',
  )
}

function applyStoredAccent(): void {
  try {
    applyAccent(localStorage.getItem(ACCENT_KEY))
  } catch {
    /* 存储不可用：保持默认强调色 */
  }
}
applyStoredAccent()

window.addEventListener('storage', (event) => {
  if (event.key === THEME_STORAGE_KEY) applyTheme(event.newValue)
  else if (event.key === ACCENT_KEY) applyAccent(event.newValue)
})

async function bootstrap(): Promise<void> {
  const app = createApp(App)
  app.use(createPinia())
  try {
    await initI18n()
  } catch {
    /* 资源缺失：i18n 内部兜底，启动照常 */
  }
  const type = new URLSearchParams(window.location.search).get('type') ?? ''
  const def = getModuleDef(type as Parameters<typeof getModuleDef>[0])
  document.title = def ? t(def.nameKey) : t('lab.workspace.windowTitle')
  app.mount('#app')
}

void bootstrap()
