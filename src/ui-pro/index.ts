/**
 * ui-pro · TPlayer 现代界面（正式界面主题，id: pro）
 *
 * 作为与琥珀金 / 多主题并列的独立界面主题，在设置页「界面主题」中切换：
 *  - 外壳：ModernShell.vue / ModernPlayerBar.vue，由 App.vue 按主题渲染；
 *  - 令牌：skins/pro.ts 的 applyProUi() 统一注入（html[data-ui='pro']），
 *    切换其它主题时成对撤销，零残留；
 *  - 全部文件位于 src/ui-pro/，不覆盖任何既有组件 / 路由 / store。
 */

import ModernShell from './ModernShell.vue'
import ModernPlayerBar from './ModernPlayerBar.vue'
import { applyProUi } from '../skins/pro'

export { ModernShell, ModernPlayerBar, applyProUi }
export type {} from './ModernShell.vue'

/** 兼容旧调用：正式令牌已由 applyProUi 统一管理，此处仅做转发。 */
export function installProCss(): void {
  applyProUi(true)
}

export default {
  install(app: any): void {
    app.component('ModernShell', ModernShell)
    app.component('ModernPlayerBar', ModernPlayerBar)
  },
}
