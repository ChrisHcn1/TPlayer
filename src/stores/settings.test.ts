/**
 * 设置持久化回归测试
 *
 * Android 首次建库后反复出现引导页，根因之一是整体替换式 settings_save 被
 * 未恢复完成的空配置覆盖；恢复出厂设置也必须显式清空白名单，而不能依赖
 * 空载荷（后端会防御性保留）。这里锁死 store 的保存顺序与载荷。
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

import { useSettingsStore } from './settings'

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(
    (_command: string, _args?: Record<string, unknown>): Promise<unknown> => Promise.resolve({}),
  ),
}))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: Record<string, unknown>) => invokeMock(command, args),
}))

describe('settings store 持久化', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    invokeMock.mockReset()
    invokeMock.mockResolvedValue({})
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
  })

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  })

  it('恢复后保存设置不会丢掉曲库目录', async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === 'settings_load') {
        return Promise.resolve({
          locale: 'zh-CN',
          libraryDirs: ['/storage/emulated/0/Music'],
          online: { enabled: false, allowLibraryUpload: false, provider: 'none' },
          scanOnStartup: true,
          crossfade: { enabled: true, duration_ms: 1000 },
          replaygain: { enabled: true, targetLufs: -14 },
          watch: { enabled: false },
        })
      }
      return Promise.resolve({})
    })

    const store = useSettingsStore()
    await store.restore()
    expect(store.libraryDirs).toEqual(['/storage/emulated/0/Music'])

    await store.persist()
    expect(invokeMock).toHaveBeenCalledWith(
      'settings_save',
      {
        config: expect.objectContaining({
          libraryDirs: ['/storage/emulated/0/Music'],
        }),
      },
    )
  })

  it('恢复出厂设置先显式清空后端白名单，再保存空设置', async () => {
    const store = useSettingsStore()
    store.libraryDirs = ['/storage/emulated/0/Music']
    await store.reset()

    const commands = invokeMock.mock.calls.map(([command]) => command)
    expect(commands.indexOf('settings_clear_library_dirs')).toBeGreaterThanOrEqual(0)
    expect(commands.indexOf('settings_clear_library_dirs')).toBeLessThan(
      commands.indexOf('settings_save'),
    )
    const saveCall = invokeMock.mock.calls.find(([command]) => command === 'settings_save')
    expect(saveCall?.[1]).toEqual({
      config: expect.objectContaining({ libraryDirs: [] }),
    })
  })

  it('设置模式默认常规，切换后持久化并随设置一起保存', async () => {
    const store = useSettingsStore()
    expect(store.settingsMode).toBe('simple')

    store.setSettingsMode('advanced')
    expect(store.settingsMode).toBe('advanced')

    await store.persist()
    expect(invokeMock).toHaveBeenCalledWith(
      'settings_save',
      { config: expect.objectContaining({ settingsMode: 'advanced' }) },
    )

    store.setSettingsMode('simple')
    expect(store.settingsMode).toBe('simple')
  })

  it('持久化的设置模式为脏值时回落常规模式', async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === 'settings_load') {
        return Promise.resolve({ settingsMode: 'expert' })
      }
      return Promise.resolve({})
    })

    const store = useSettingsStore()
    await store.restore()
    expect(store.settingsMode).toBe('simple')
  })
})
