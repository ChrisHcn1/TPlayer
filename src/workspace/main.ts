/**
 * 模块化工作台独立窗口入口（独立 WebView）
 *
 * 与悬浮歌词窗口同构：自带 Pinia + i18n，不注册路由（工作台不依赖路由跳转），
 * 业务数据由 App.vue 在 setup 上下文中初始化。主窗口与本窗口通过同一个后端
 * AppState 同步，互不依附。
 */
import { createApp } from 'vue'
import { createPinia } from 'pinia'

import App from './App.vue'
import { initI18n, t } from '../i18n'
import '../assets/styles/theme.css'
import '../assets/styles/main.css'
import './window.css'

async function bootstrap(): Promise<void> {
  const app = createApp(App)
  app.use(createPinia())
  try {
    await initI18n()
  } catch {
    /* 资源缺失：i18n 内部兜底，启动照常 */
  }
  // HTML 只放品牌名，避免硬编码自然语言；本地化标题在 i18n 就绪后设置
  document.title = t('lab.workspace.windowTitle')
  app.mount('#app')
}

void bootstrap()
