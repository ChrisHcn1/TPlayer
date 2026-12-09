/**
 * 「格式转换 / 分轨导出」入口的访问控制与总开关。
 *
 * 现状（CONVERTER_UI_ENABLED = false）：
 *   - 转换页 / 设置页「工具」页签不出现在侧栏、设置页页签、命令建议浮层、
 *     Ctrl+K 命令面板、触屏「全部功能」抽屉里的任何位置；
 *   - 路由守卫无条件拦截 /converter 与 /settings/tools，连会话内解锁态也不认，
 *     普通用户既看不到、也搜不到、更进不去；
 *   - 后端 converter 命令、ConverterView、service / store / types 全部保留，只是不可达。
 *   - 设置页「工具」页签内的「解码组件管理」卡片只是挂在该页上，并非转换功能的一部分，
 *     因此也随本开关一起隐藏。以后若需要单独开放，调整这张卡片的挂载位置即可，
 *     不要删除重建 deps 相关实现。设置页把「工具」归入「高级」分组不影响此处的隐藏语义。
 *
 * 为什么隐藏：当前 Linux DEB / Windows 内置解码版本把自编译 FFmpeg 静态链接进主程序，
 * 不附带也不允许执行外部 ffmpeg CLI，因此「格式转换 / CUE·SACD 分轨导出（切成文件）」
 * 暂时不可用。播放层的无损解码、SACD ISO 与 CUE 分轨播放不受影响（纯进程内）。
 * 以后若要重新开放，预期方案是让用户自行安装第三方 ffmpeg 等库，再由
 * src-tauri/src/converter.rs 走外部 CLI 完成编码。
 *
 * 恢复步骤（实现代码都在，不用重写）：
 *   1) 把下方 CONVERTER_UI_ENABLED 改为 true；
 *   2) 路由守卫恢复为「需 /tools 命令解锁」的会话级语义；SLASH_COMMANDS 会重新
 *      注册 /tools、设置页重新显示「工具」页签、触屏抽屉重新出现「工具」磁贴；
 *   3) 若采用「用户自装第三方库」方案，需同步放开 deps::external_tools_forbidden()
 *      在内置解码渠道下的短路，让用户能安装并定位外部 ffmpeg。
 *
 * 本模块刻意不 import router / i18n / store，供路由守卫与命令模块双向引用，
 * 避免循环依赖。
 */

const STORAGE_KEY = 'tplayer.hidden.tools.unlocked'

/**
 * 格式转换 / 分轨导出入口总开关。
 * false = 完全隐藏（默认）。改成 true 即可恢复全部入口，见文件头说明。
 */
export const CONVERTER_UI_ENABLED = false

/** 需要解锁才能访问的路径（含设置页内嵌页签与独立转换页） */
export const HIDDEN_TOOLS_PATHS: readonly string[] = ['/converter', '/settings/tools']

/** sessionStorage 不可用（受限 WebView 等）时，用内存标志保证同一页面会话内仍可用 */
let unlockedInMemory = false

export function unlockHiddenTools(): void {
  unlockedInMemory = true
  try {
    if (typeof sessionStorage !== 'undefined') {
      sessionStorage.setItem(STORAGE_KEY, '1')
    }
  } catch {
    // 存储被禁用：忽略，内存标志已置位
  }
}

export function isHiddenToolsUnlocked(): boolean {
  if (unlockedInMemory) return true
  try {
    return (
      typeof sessionStorage !== 'undefined' && sessionStorage.getItem(STORAGE_KEY) === '1'
    )
  } catch {
    return false
  }
}

/** 仅测试使用：清除解锁状态 */
export function resetHiddenToolsUnlockForTest(): void {
  unlockedInMemory = false
  try {
    if (typeof sessionStorage !== 'undefined') sessionStorage.removeItem(STORAGE_KEY)
  } catch {
    // 存储被禁用：忽略
  }
}
