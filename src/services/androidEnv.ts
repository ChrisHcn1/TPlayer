/**
 * Android 设备形态识别（车机 / 手机 / 平板）+ 触屏密度落位。
 *
 * UA 只能区分「Android」，无法区分车机：AAOS / 桌面基座在 Configuration.uiMode
 * 里给出 UI_MODE_TYPE_CAR / DESK，必须经原生插件查询（android_ui_env）。
 * 识别结果写入 <html data-env>，供 CSS 与组件（TouchShell 驾驶布局等）消费；
 * 命令不可用（旧包 / 浏览器预览）时按普通触屏设备处理，不影响任何现有布局。
 *
 * 「手机 / 平板形态」的 auto-drive 开关持久化在 localStorage：车机默认在
 * 首次播放时自动进入驾驶模式，用户可在「更多」抽屉里关闭。
 */
import { ref, type Ref } from 'vue'

import { callCommand } from './ipc'
import { isAndroid, isMobile, STORAGE_KEY_PREFIX } from '../utils/platform'

interface UiEnvResult {
  car: boolean
  nightMode: boolean
  densityDpi: number
}

/** 是否运行在车机 / 桌面基座（UI_MODE_TYPE_CAR / DESK）上 */
export const isCarDevice: Ref<boolean> = ref(false)

const CAR_AUTO_DRIVE_KEY = `${STORAGE_KEY_PREFIX}.touch.carAutoDrive`

/** 车机驾驶模式自动进入开关（默认开；用户显式关闭后保持关闭） */
export function carAutoDriveEnabled(): boolean {
  try {
    return localStorage.getItem(CAR_AUTO_DRIVE_KEY) !== '0'
  } catch {
    return true
  }
}

export function setCarAutoDrive(enabled: boolean): void {
  try {
    localStorage.setItem(CAR_AUTO_DRIVE_KEY, enabled ? '1' : '0')
  } catch {
    /* 存储不可用时仅本次会话生效 */
  }
}

/**
 * 启动时调用一次：查询原生 ui mode 并写入 data-env。
 * 失败静默（视为普通 Android），返回是否车机。
 */
export async function detectAndroidEnv(): Promise<boolean> {
  if (!isAndroid()) return false
  try {
    const env = await callCommand<UiEnvResult>('android_ui_env')
    isCarDevice.value = env.car === true
  } catch {
    isCarDevice.value = false
  }
  try {
    document.documentElement.dataset.env = isCarDevice.value ? 'car' : 'touch'
  } catch {
    /* 非 DOM 环境（单测 jsdom 之外）忽略 */
  }
  return isCarDevice.value
}

/**
 * 触屏密度落位：theme.css 的 [data-density] 档位一直无人写入。
 * 移动端行高按「舒适」档渲染（≥56px 行、52px 工具栏），保证列表项
 * 在手指 / 车机触屏上有足够热区；桌面与已显式设置过密度的场景不动。
 */
export function applyTouchDensity(): void {
  if (!isMobile()) return
  const root = document.documentElement
  if (root.dataset.density) return
  root.dataset.density = 'comfortable'
}
