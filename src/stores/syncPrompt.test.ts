/**
 * syncPrompt store 回归测试
 *
 * 同步弹窗的可读性改造把「确认逻辑」从 App.vue 的 dialogStore.confirm 搬到这里，
 * 因此这里锁住三件事：
 *  1. 轻提示（notifyQuiet）既弹出模态接管框，也留下一条带「接管」动作的 toast；
 *  2. 接管结果的四种反馈（缺曲 / 命中当前曲 / 从下一首接续 / 失败）各自对应正确文案；
 *  3. 任何路径结束后弹窗都会关闭，busy 不会把后续操作卡死。
 */
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

const m = vi.hoisted(() => ({
  toast: { info: vi.fn(), warning: vi.fn(), success: vi.fn(), error: vi.fn() },
  accept: vi.fn(),
  dismiss: vi.fn(),
  pairConfirm: vi.fn(),
}))

vi.mock('../i18n', () => ({
  t: (key: string, params?: Record<string, string | number>) =>
    params ? `${key}:${JSON.stringify(params)}` : key,
}))
vi.mock('./toast', () => ({ useToastStore: () => m.toast }))
vi.mock('../services/lab', () => ({
  syncResumeAccept: (...args: unknown[]) => m.accept(...(args as [string])),
  syncResumeDismiss: (...args: unknown[]) => m.dismiss(...(args as [string])),
  syncPairConfirm: (...args: unknown[]) => m.pairConfirm(...(args as [string, string])),
}))

import { useSyncPromptStore } from './syncPrompt'
import type { SyncResumeOffer } from '../types'

function offer(overrides: Partial<SyncResumeOffer> = {}): SyncResumeOffer {
  return {
    offerId: 'pair-1',
    peerId: 'peer-1',
    peerName: '车机',
    canonicalId: 'cid-1',
    title: 'Dark Side of the Moon',
    artists: ['Pink Floyd'],
    album: 'The Dark Side of the Moon',
    positionMs: 150_000,
    durationMs: 600_000,
    status: 'playing',
    sentAt: 1,
    playMode: 'shuffle',
    upcoming: [],
    ...overrides,
  } as SyncResumeOffer
}

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
})

describe('syncPrompt store', () => {
  it('轻提示不阻断：toast 带接管动作，同时准备好弹窗状态', () => {
    const store = useSyncPromptStore()
    store.notifyQuiet(offer())

    expect(store.offer?.offerId).toBe('pair-1')
    expect(m.toast.info).toHaveBeenCalledTimes(1)
    const [title, options] = m.toast.info.mock.calls[0] as [string, Record<string, unknown>]
    expect(title).toBe('sync.resume.playingOn:{"peerName":"车机"}')
    expect(options.description).toBe('Pink Floyd · Dark Side of the Moon (2:30)')
    expect((options.action as { label: string }).label).toBe('sync.quiet.action')

    // 快照 2s 刷新会替换成更新的提议；此时点 toast 上的「接管」仍打开最初那条
    const first = store.offer
    store.showOffer(offer({ offerId: 'pair-newer', title: 'Time' }))
    ;(options.action as { onClick: () => void }).onClick()
    expect(store.offer).toBe(first)
  })

  it('接管结果分四路反馈，且弹窗一律收起', async () => {
    const store = useSyncPromptStore()

    m.accept.mockResolvedValueOnce(null)
    store.showOffer(offer())
    await store.acceptOffer()
    expect(m.accept).toHaveBeenCalledWith('pair-1')
    expect(store.offer).toBeNull()
    expect(m.toast.warning).toHaveBeenCalledWith('sync.resume.missingTrack')

    m.accept.mockResolvedValueOnce({ resumedCurrent: true, title: 'x' })
    store.showOffer(offer())
    await store.acceptOffer()
    expect(m.toast.success).toHaveBeenCalledWith('sync.resume.accepted')

    m.accept.mockResolvedValueOnce({ resumedCurrent: false, title: 'Comfortably Numb' })
    store.showOffer(offer())
    await store.acceptOffer()
    expect(m.toast.info).toHaveBeenCalledWith(
      'sync.resume.continuedFromNext:{"title":"Comfortably Numb"}',
    )

    m.accept.mockRejectedValueOnce(new Error('boom'))
    store.showOffer(offer())
    await store.acceptOffer()
    expect(m.toast.error).toHaveBeenCalledWith('sync.resume.failed')
    expect(store.offer).toBeNull()
    expect(store.busy).toBe(false)
  })

  it('重复点击接管只提交一次，留在当前会通知后端丢弃提议', async () => {
    const store = useSyncPromptStore()
    let release: ((value: { resumedCurrent: boolean; title: string }) => void) | undefined
    m.accept.mockReturnValueOnce(
      new Promise((resolve) => {
        release = resolve
      }),
    )
    m.dismiss.mockResolvedValueOnce(undefined)

    store.showOffer(offer())
    const first = store.acceptOffer()
    await store.acceptOffer() // busy 期间应被忽略
    expect(m.accept).toHaveBeenCalledTimes(1)
    release?.({ resumedCurrent: true, title: 'x' })
    await first

    store.showOffer(offer({ offerId: 'pair-2' }))
    await store.dismissOffer()
    expect(m.dismiss).toHaveBeenCalledWith('pair-2')
    expect(store.offer).toBeNull()
  })

  it('配对确认带回原配对码，取消不改后端状态', async () => {
    const store = useSyncPromptStore()
    m.pairConfirm.mockResolvedValueOnce(undefined)

    store.showPairing({
      pairingId: 'req-1',
      peerId: 'peer-2',
      peerName: '笔记本',
      sas: '492813',
    })
    await store.confirmPairing()
    expect(m.pairConfirm).toHaveBeenCalledWith('req-1', '492813')
    expect(store.pairing).toBeNull()
    expect(m.toast.success).toHaveBeenCalledWith('sync.pairing.success:{"name":"笔记本"}')

    store.showPairing({
      pairingId: 'req-2',
      peerId: 'peer-2',
      peerName: '笔记本',
      sas: '111222',
    })
    store.cancelPairing()
    expect(store.pairing).toBeNull()
    expect(m.pairConfirm).toHaveBeenCalledTimes(1)
  })
})
