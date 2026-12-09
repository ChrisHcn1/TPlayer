/**
 * 屏幕常亮仲裁：用户设置值 + 强制持有者（车机驾驶态）两条来源。
 * 持有期间必须压过设置项；全部释放后必须无损回落到用户设置值。
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('../utils/platform', async () => {
  const actual = await vi.importActual<typeof import('../utils/platform')>('../utils/platform')
  return { ...actual, isAndroid: () => true }
})

import {
  acquireAndroidKeepScreenOn,
  releaseAndroidKeepScreenOn,
  setAndroidKeepScreenOn,
} from './androidMedia'

const push = vi.fn()

beforeEach(() => {
  push.mockClear()
  ;(window as unknown as { AndroidMediaBridge?: unknown }).AndroidMediaBridge = {
    setKeepScreenOn: push,
  }
  // 每个用例从「设置项关闭、无持有者」的干净状态出发
  setAndroidKeepScreenOn(false)
  push.mockClear()
})

afterEach(() => {
  delete (window as unknown as { AndroidMediaBridge?: unknown }).AndroidMediaBridge
})

describe('android keep screen on arbitration', () => {
  it('follows the user setting when no one holds it', () => {
    setAndroidKeepScreenOn(true)
    expect(push).toHaveBeenLastCalledWith(true)
    setAndroidKeepScreenOn(false)
    expect(push).toHaveBeenLastCalledWith(false)
  })

  it('forces on while a holder exists, even if the setting is off', () => {
    acquireAndroidKeepScreenOn('car-ui-driving')
    expect(push).toHaveBeenLastCalledWith(true)
    // 驾驶途中用户改了设置项，也不能把屏幕熄掉
    setAndroidKeepScreenOn(false)
    expect(push).toHaveBeenLastCalledWith(true)
    releaseAndroidKeepScreenOn('car-ui-driving')
    expect(push).toHaveBeenLastCalledWith(false)
  })

  it('falls back to the user setting after release', () => {
    setAndroidKeepScreenOn(true)
    acquireAndroidKeepScreenOn('car-ui-driving')
    releaseAndroidKeepScreenOn('car-ui-driving')
    expect(push).toHaveBeenLastCalledWith(true)
  })

  it('refcounts multiple holders and survives releasing an unknown owner', () => {
    acquireAndroidKeepScreenOn('a')
    acquireAndroidKeepScreenOn('b')
    setAndroidKeepScreenOn(false)
    releaseAndroidKeepScreenOn('a')
    expect(push).toHaveBeenLastCalledWith(true)
    releaseAndroidKeepScreenOn('missing')
    expect(push).toHaveBeenLastCalledWith(true)
    releaseAndroidKeepScreenOn('b')
    expect(push).toHaveBeenLastCalledWith(false)
  })
})
