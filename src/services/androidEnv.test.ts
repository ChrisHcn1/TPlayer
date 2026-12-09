import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { callCommand } from './ipc'
import {
  applyTouchDensity,
  carAutoDriveEnabled,
  detectAndroidEnv,
  isCarDevice,
  setCarAutoDrive,
} from './androidEnv'

vi.mock('./ipc', () => ({ callCommand: vi.fn() }))
vi.mock('../utils/platform', async () => {
  const actual = await vi.importActual<typeof import('../utils/platform')>('../utils/platform')
  return { ...actual, isAndroid: () => mocks.android, isMobile: () => mocks.mobile }
})

const mocks = vi.hoisted(() => ({
  android: true,
  mobile: true,
}))

beforeEach(() => {
  mocks.android = true
  mocks.mobile = true
  isCarDevice.value = false
  document.documentElement.removeAttribute('data-env')
  document.documentElement.removeAttribute('data-density')
  localStorage.clear()
})

afterEach(() => {
  vi.clearAllMocks()
})

describe('detectAndroidEnv', () => {
  it('非 Android 环境不发起 IPC，按普通设备处理', async () => {
    mocks.android = false
    await expect(detectAndroidEnv()).resolves.toBe(false)
    expect(callCommand).not.toHaveBeenCalled()
    expect(isCarDevice.value).toBe(false)
  })

  it('车机：写入 isCarDevice 与 data-env=car', async () => {
    vi.mocked(callCommand).mockResolvedValue({ car: true, nightMode: false, densityDpi: 160 })
    await expect(detectAndroidEnv()).resolves.toBe(true)
    expect(isCarDevice.value).toBe(true)
    expect(document.documentElement.dataset.env).toBe('car')
  })

  it('命令失败（旧包 / 预览）静默回落为普通触屏设备', async () => {
    vi.mocked(callCommand).mockRejectedValue(new Error('no such command'))
    await expect(detectAndroidEnv()).resolves.toBe(false)
    expect(isCarDevice.value).toBe(false)
    expect(document.documentElement.dataset.env).toBe('touch')
  })
})

describe('carAutoDrive 开关', () => {
  it('默认开启；显式关闭后保持关闭', () => {
    expect(carAutoDriveEnabled()).toBe(true)
    setCarAutoDrive(false)
    expect(carAutoDriveEnabled()).toBe(false)
    setCarAutoDrive(true)
    expect(carAutoDriveEnabled()).toBe(true)
  })
})

describe('applyTouchDensity', () => {
  it('移动端落位 comfortable 密度', () => {
    applyTouchDensity()
    expect(document.documentElement.dataset.density).toBe('comfortable')
  })

  it('已有显式密度设置时不覆盖', () => {
    document.documentElement.dataset.density = 'compact'
    applyTouchDensity()
    expect(document.documentElement.dataset.density).toBe('compact')
  })

  it('桌面端不写入 density', () => {
    mocks.mobile = false
    applyTouchDensity()
    expect(document.documentElement.dataset.density).toBeUndefined()
  })
})
