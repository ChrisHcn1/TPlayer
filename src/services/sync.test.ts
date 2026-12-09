/**
 * 无网同步 Phase 2 命令参数契约回归测试
 *
 * Tauri v2 按生成的参数结构取键；本项目标量形参统一用 camelCase 传入。
 * 曾因悬浮窗命令把字段平铺错位置导致「界面显示中、桌面没有窗口」的静默失败，
 * 这里锁死 sync_* 命令的 payload 形状，避免配对功能重蹈覆辙。
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import {
  syncConnect,
  syncDiscoveryStart,
  syncDiscoveryStop,
  syncDisconnect,
  syncForgetPairing,
  syncPairConfirm,
  syncOverview,
  syncProbePeer,
  syncPublishPlaybackSnapshot,
  syncResumeAccept,
  syncResumeDismiss,
  syncHandoffExport,
  syncHandoffImport,
} from './lab'

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(
    (_command: string, _args?: Record<string, unknown>): Promise<unknown> => Promise.resolve({}),
  ),
}))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: Record<string, unknown>) => invokeMock(command, args),
}))

describe('无网同步命令参数契约', () => {
  beforeEach(() => {
    invokeMock.mockClear()
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
  })

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  })

  it('连接与配对命令使用 camelCase 参数键', async () => {
    invokeMock.mockResolvedValueOnce({ status: 'pairing_required', pairingId: 'p1', sas: '123456' })
    const result = await syncConnect('peer-1')
    expect(result.sas).toBe('123456')
    expect(invokeMock).toHaveBeenCalledWith('sync_connect', { peerId: 'peer-1' })

    invokeMock.mockResolvedValueOnce({
      deviceId: 'peer-1',
      name: 'desk',
      publicKey: 'key',
      pairedAt: 1,
    })
    await syncPairConfirm('p1', '123456')
    expect(invokeMock).toHaveBeenCalledWith('sync_pair_confirm', {
      pairingId: 'p1',
      sas: '123456',
    })

    invokeMock.mockResolvedValueOnce(undefined)
    await syncDisconnect('peer-1')
    expect(invokeMock).toHaveBeenCalledWith('sync_disconnect', { peerId: 'peer-1' })

    invokeMock.mockResolvedValueOnce(undefined)
    await syncForgetPairing('peer-1')
    expect(invokeMock).toHaveBeenCalledWith('sync_forget_pairing', { peerId: 'peer-1' })
  })

  it('发现命令不携带多余参数', async () => {
    invokeMock.mockResolvedValueOnce({ discoveryRunning: true })
    await syncDiscoveryStart()
    expect(invokeMock).toHaveBeenCalledWith('sync_discovery_start', undefined)

    invokeMock.mockResolvedValueOnce({ discoveryRunning: false })
    await syncDiscoveryStop()
    expect(invokeMock).toHaveBeenCalledWith('sync_discovery_stop', undefined)

    invokeMock.mockResolvedValueOnce({ identity: { deviceId: 'local' } })
    await syncOverview()
    expect(invokeMock).toHaveBeenCalledWith('sync_overview', undefined)
  })

  it('直连探测按 camelCase 传 host', async () => {
    invokeMock.mockResolvedValueOnce({
      deviceId: 'peer-2',
      name: 'car',
      publicKey: 'key',
      tcpPort: 47893,
      address: '192.168.1.20:47892',
      lastSeen: 1,
    })
    const peer = await syncProbePeer('192.168.1.20')
    expect(peer.deviceId).toBe('peer-2')
    expect(invokeMock).toHaveBeenCalledWith('sync_probe_peer', { host: '192.168.1.20' })
  })

  it('续播命令使用 camelCase 参数键且不携带多余字段', async () => {
    invokeMock.mockResolvedValueOnce(2)
    await expect(syncPublishPlaybackSnapshot()).resolves.toBe(2)
    expect(invokeMock).toHaveBeenCalledWith('sync_publish_playback_snapshot', undefined)

    invokeMock.mockResolvedValueOnce({ resumedCurrent: true, title: 'Track' })
    await expect(syncResumeAccept('peer:1')).resolves.toEqual({
      resumedCurrent: true,
      title: 'Track',
    })
    expect(invokeMock).toHaveBeenCalledWith('sync_resume_accept', { offerId: 'peer:1' })

    invokeMock.mockResolvedValueOnce(undefined)
    await syncResumeDismiss('peer:1')
    expect(invokeMock).toHaveBeenCalledWith('sync_resume_dismiss', { offerId: 'peer:1' })
  })

  it('离线交接命令使用 camelCase 参数键', async () => {
    invokeMock.mockResolvedValueOnce({ v: 1, code: 'ABCDEF' })
    await expect(syncHandoffExport()).resolves.toEqual({ v: 1, code: 'ABCDEF' })
    expect(invokeMock).toHaveBeenCalledWith('sync_handoff_export', undefined)

    invokeMock.mockResolvedValueOnce(null)
    await expect(syncHandoffImport('{"v":1}')).resolves.toBeNull()
    expect(invokeMock).toHaveBeenCalledWith('sync_handoff_import', { payload: '{"v":1}' })
  })
})
