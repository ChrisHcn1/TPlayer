/**
 * 全屏透明投放层入口。
 *
 * 从模块化工作台的模块库拖出模块时打开，覆盖主显示器接收 pointermove / pointerup，
 * 松手位置即桌面卡片的最终位置。窗口本体透明，只渲染一个跟随指针的模块幽灵。
 */
import { createApp } from 'vue'

import App from './App.vue'
import { initI18n, t } from '../i18n'
import { getModuleDef } from '../lab/workspace/registry'
import '../assets/styles/theme.css'
import './window.css'

async function bootstrap(): Promise<void> {
  const app = createApp(App)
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
