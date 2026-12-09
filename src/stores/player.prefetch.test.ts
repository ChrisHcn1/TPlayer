/**
 * 网络媒体预缓存触发条件单测。
 *
 * 覆盖设计要求：
 *  1. 只预缓存"需要本地解码的网络媒体文件"，本地曲目跳过且不占名额；
 *  2. 从当前曲目之后顺序扫描，数量准确为 3 首；
 *  3. 已缓存 / 已失败 / 在途的曲目跳过；
 *  4. 当前曲目不在队列时返回空，不影响当前播放。
 */
import { describe, expect, it } from 'vitest'

import { NETWORK_PREFETCH_COUNT, selectNetworkPrefetchIds } from './player'

describe('selectNetworkPrefetchIds', () => {
  const allNetwork = (id: string) => id.startsWith('webdav-') || id.startsWith('smb-')
  const noneHandled = () => false

  it('window is exactly 3 and starts after the current track', () => {
    const ids = ['n1', 'n2', 'n3', 'n4', 'n5'].map((n) => `webdav-${n}`)
    expect(selectNetworkPrefetchIds(ids, ids[0], allNetwork, noneHandled)).toEqual([
      'webdav-n2',
      'webdav-n3',
      'webdav-n4',
    ])
    expect(NETWORK_PREFETCH_COUNT).toBe(3)
  })

  it('skips local tracks without consuming the 3-slot window', () => {
    const ids = [
      'webdav-cur',
      'local-1',
      'webdav-a',
      'local-2',
      'smb-b',
      'local-3',
      'webdav-c',
      'webdav-d',
    ]
    expect(selectNetworkPrefetchIds(ids, 'webdav-cur', allNetwork, noneHandled)).toEqual([
      'webdav-a',
      'smb-b',
      'webdav-c',
    ])
  })

  it('skips already handled tracks and still fills up to 3', () => {
    const ids = ['webdav-cur', 'webdav-a', 'webdav-b', 'webdav-c', 'webdav-d']
    const handled = (id: string) => id === 'webdav-a'
    expect(selectNetworkPrefetchIds(ids, 'webdav-cur', allNetwork, handled)).toEqual([
      'webdav-b',
      'webdav-c',
      'webdav-d',
    ])
  })

  it('returns empty when current track is not in the queue', () => {
    const ids = ['webdav-a', 'webdav-b']
    expect(selectNetworkPrefetchIds(ids, 'webdav-missing', allNetwork, noneHandled)).toEqual([])
  })

  it('returns empty when no upcoming track needs local decoding', () => {
    const ids = ['webdav-cur', 'local-1', 'local-2']
    expect(selectNetworkPrefetchIds(ids, 'webdav-cur', allNetwork, noneHandled)).toEqual([])
  })
})
