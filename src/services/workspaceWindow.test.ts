/**
 * 工作台独立窗口服务回归测试
 *
 * 重点验证非桌面环境的安全降级：浏览器预览不应因为缺少 Tauri 窗口能力而抛错，
 * 也不应产生无法恢复的「界面消失」状态。
 *
 * 另外锁定 Tauri v2 的命令参数契约：带结构体形参 `payload` 的命令，
 * 前端必须写成 `{ payload: { ...字段 } }`。字段平铺在最外层会被后端拒绝
 * （invalid args `payload` ... missing required key payload），
 * 而且是静默失败——界面显示「显示中」，桌面上却没有窗口。
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import zh from '../../public/locales/zh-CN.json'
import {
  arrangeDesktopWidgets,
  canOpenWorkspaceWindow,
  closeDesktopCard,
  closeDropOverlay,
  hideDesktopWidget,
  isWorkspaceWindowOpen,
  openDropOverlay,
  restoreClassicUI,
  returnCardToWorkspace,
  showDesktopWidget,
  useWorkspaceWindow,
  widgetLabel,
} from './workspaceWindow'

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn((_command: string, _args?: Record<string, unknown>) => Promise.resolve()),
}))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: Record<string, unknown>) => invokeMock(command, args),
}))

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
}))

describe('工作台独立窗口服务', () => {
  it('浏览器预览环境无独立窗口能力，全部安全降级', async () => {
    expect(canOpenWorkspaceWindow()).toBe(false)
    expect(await isWorkspaceWindowOpen()).toBe(false)
    await expect(restoreClassicUI()).resolves.toBeUndefined()
    await expect(
      returnCardToWorkspace({ id: 'now-playing-abc', width: 360, height: 260 }),
    ).resolves.toBeUndefined()
    await expect(useWorkspaceWindow().toggleVisible()).resolves.toBeUndefined()
    await expect(
      openDropOverlay({
        moduleType: 'now-playing',
        offsetX: 24,
        offsetY: 12,
        screenX: 300,
        screenY: 200,
      }),
    ).resolves.toBeUndefined()
    await expect(closeDropOverlay()).resolves.toBeUndefined()
  })

  it('桌面卡片窗口标签与后端校验规则一致', () => {
    expect(widgetLabel('now-playing-abc123')).toBe('workspace-widget-now-playing-abc123')
    // 非法字符被替换，避免窗口 label 校验失败
    expect(widgetLabel('lyrics.a/b')).toBe('workspace-widget-lyrics_a_b')
  })

  it('独立窗口相关文案已在默认语言资源登记', () => {
    const ws = zh.lab.workspace as Record<string, unknown>
    for (const key of [
      'windowTitle',
      'show',
      'hide',
      'floatHint',
      'openInWindow',
      'openWindowHint',
      'openFailed',
      'managerHint',
      'showAll',
      'hideAll',
      'autoArrange',
      'tileWidgets',
      'dockHint',
      'browserManagerHint',
      'availableModules',
      'activeModules',
      'hiddenStatus',
      'visibleStatus',
      'desktopDropHint',
      'showWidget',
      'hideWidget',
      'bringToFront',
      'widgetFailed',
      'dismissError',
      'returnToClassic',
      'returnToClassicHint',
      'switchHint',
      'browserPreviewHint',
      'detachToDesktop',
      'detachHint',
      'detachFailed',
      'desktopEmptyHint',
      'desktopWidget',
      'returnToWorkspace',
      'returnToWorkspaceHint',
    ]) {
      expect(ws[key], key).toBeTruthy()
    }
  })
})

describe('悬浮窗命令的参数契约', () => {
  beforeEach(() => {
    invokeMock.mockClear()
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
  })

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  })

  it('带结构体形参的命令必须把字段嵌套在 payload 键下', async () => {
    await showDesktopWidget({
      id: 'lyrics-1',
      moduleType: 'lyrics',
      x: 10,
      y: 20,
      width: 360,
      height: 260,
    })
    expect(invokeMock).toHaveBeenCalledWith('workspace_widget_show', {
      payload: {
        id: 'lyrics-1',
        moduleType: 'lyrics',
        x: 10,
        y: 20,
        width: 360,
        height: 260,
      },
    })

    await hideDesktopWidget('lyrics-1')
    expect(invokeMock).toHaveBeenCalledWith('workspace_widget_hide', {
      payload: { id: 'lyrics-1' },
    })

    await arrangeDesktopWidgets([{ id: 'lyrics-1', x: 30, y: 40 }])
    expect(invokeMock).toHaveBeenCalledWith('workspace_widget_arrange', {
      payload: { items: [{ id: 'lyrics-1', x: 30, y: 40 }] },
    })

    await openDropOverlay({
      moduleType: 'lyrics',
      offsetX: 1,
      offsetY: 2,
      screenX: 3,
      screenY: 4,
    })
    expect(invokeMock).toHaveBeenCalledWith('workspace_drop_overlay_open', {
      payload: { moduleType: 'lyrics', offsetX: 1, offsetY: 2, screenX: 3, screenY: 4 },
    })

    await returnCardToWorkspace({ id: 'lyrics-1', width: 360, height: 260 })
    expect(invokeMock).toHaveBeenCalledWith('workspace_widget_return', {
      payload: { id: 'lyrics-1', width: 360, height: 260 },
    })
  })

  it('没有结构体形参的命令仍按形参名平铺传入', async () => {
    await closeDesktopCard('lyrics-1')
    expect(invokeMock).toHaveBeenCalledWith('workspace_widget_close', {
      label: 'workspace-widget-lyrics-1',
    })
  })
})
