/**
 * 桌面小组件布局持久化服务回归测试
 *
 * 覆盖三条契约：
 *  1. 非 Tauri 环境（浏览器预览 / Android）安全降级：不发命令、不抛错；
 *  2. Tauri v2 的命令参数契约：带结构体形参 `payload` 的命令必须写成
 *     `{ payload: { ...字段 } }`，字段平铺会被后端静默拒绝；
 *  3. 布局文件缺失 / 损坏 / 命令失败时返回 null（调用方据此回退本地缓存，
 *     绝不能当成「空布局」覆盖用户摆放）。
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { loadWidgetLayout, saveWidgetLayout, type LayoutWidget } from './workspaceLayout'

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(
    (_command: string, _args?: Record<string, unknown>): Promise<unknown> =>
      Promise.resolve(null),
  ),
}))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: Record<string, unknown>) => invokeMock(command, args),
}))

const WIDGETS: LayoutWidget[] = [
  {
    id: 'now-playing-1',
    type: 'now-playing',
    x: 120,
    y: 80,
    width: 320,
    height: 260,
    zIndex: 10,
    visible: true,
  },
]

describe('桌面小组件布局服务', () => {
  beforeEach(() => {
    invokeMock.mockClear()
    invokeMock.mockResolvedValue(null)
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  })

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  })

  it('浏览器预览环境安全降级：不发命令、读回 null', async () => {
    await expect(saveWidgetLayout(WIDGETS)).resolves.toBeUndefined()
    await expect(loadWidgetLayout()).resolves.toBeNull()
    expect(invokeMock).not.toHaveBeenCalled()
  })

  it('Tauri 运行时按 payload 契约写入布局', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
    await saveWidgetLayout(WIDGETS)
    expect(invokeMock).toHaveBeenCalledWith('save_layout', {
      payload: { version: 1, widgets: WIDGETS },
    })
  })

  it('读取布局：返回后端数据，命令失败时回退 null', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
    invokeMock.mockResolvedValueOnce({
      version: 1,
      widgets: WIDGETS,
      updatedAt: 1700000000000,
    })
    const file = await loadWidgetLayout()
    expect(file?.widgets).toHaveLength(1)
    expect(file?.widgets[0]?.id).toBe('now-playing-1')
    expect(invokeMock).toHaveBeenCalledWith('load_layout', undefined)

    invokeMock.mockRejectedValueOnce(new Error('boom'))
    await expect(loadWidgetLayout()).resolves.toBeNull()
  })

  it('后端返回空结构时视为无布局', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
    invokeMock.mockResolvedValueOnce({ version: 1, widgets: null })
    await expect(loadWidgetLayout()).resolves.toBeNull()
  })
})
