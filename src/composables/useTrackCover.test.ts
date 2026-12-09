/**
 * useTrackCover · 无封面时的确定性占位图单测
 *
 * 覆盖桌面端优化点：后端确认无封面时，UI 拿到的不再是 null（灰色图标），
 * 而是与 web 预览同款的「渐变 + 首字母」封面；同时占位图不得写进缓存，
 * 否则封面文件稍后落盘也永远换不回来。
 */
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { libraryService } from '../services/library'
import { loadCover } from './useTrackCover'

vi.mock('../stores/library', () => ({
  useLibraryStore: () => ({
    getTrack: (id: string) => TRACKS[id],
    albumById: (id: string) => (id === 'album:灯塔:林墨' ? { id, name: '灯塔' } : undefined),
  }),
}))

const TRACKS: Record<string, { id: string; title: string; album: string; artists: string[] }> = {
  t1: { id: 't1', title: '港口的风', album: '灯塔', artists: ['林墨'] },
  't-late': { id: 't-late', title: '无名灯塔', album: '灯塔', artists: ['林墨'] },
}

vi.mock('../services/library', () => ({
  libraryService: {
    cover: vi.fn(),
    albumCover: vi.fn(),
    artistCover: vi.fn(),
  },
}))

function hueOf(dataUrl: string): string {
  const svg = decodeURIComponent(dataUrl)
  return svg.match(/hsl\((\d+),52%/)?.[1] ?? ''
}

describe('useTrackCover · 占位封面', () => {
  beforeEach(() => {
    vi.mocked(libraryService.cover).mockReset()
    vi.mocked(libraryService.albumCover).mockReset()
    vi.mocked(libraryService.artistCover).mockReset()
  })

  it('有真实封面时原样返回，不做占位替换', async () => {
    vi.mocked(libraryService.cover).mockResolvedValue('asset://real.png')
    await expect(loadCover('track:other')).resolves.toBe('asset://real.png')
  })

  it('无封面时返回渐变首字母占位图，同曲目重复取用同一配色', async () => {
    vi.mocked(libraryService.cover).mockResolvedValue(null)
    const first = await loadCover('track:t1')
    const second = await loadCover('track:t1')
    expect(first).toMatch(/^data:image\/svg\+xml/)
    expect(second).toBe(first)
    // 大字取标题首字（港口的风 → 港），配色由专辑名决定
    expect(decodeURIComponent(first ?? '')).toContain('>港<')
  })

  it('专辑卡片与同专辑曲目共用配色（seed 为专辑名）', async () => {
    vi.mocked(libraryService.cover).mockResolvedValue(null)
    vi.mocked(libraryService.albumCover).mockResolvedValue(null)
    const track = await loadCover('track:t1')
    const album = await loadCover('album:灯塔:林墨')
    expect(hueOf(album ?? '')).toBe(hueOf(track ?? ''))
  })

  it('占位图不进缓存：负缓存 TTL 过后重试，真封面仍能顶替占位', async () => {
    const base = Date.now()
    let now = base
    const nowSpy = vi.spyOn(Date, 'now').mockImplementation(() => now)
    try {
      vi.mocked(libraryService.cover).mockResolvedValueOnce(null)
      const placeholder = await loadCover('track:t-late')
      expect(placeholder).toMatch(/^data:image\/svg\+xml/)

      now = base + 5_000
      vi.mocked(libraryService.cover).mockResolvedValueOnce('asset://late.png')
      await expect(loadCover('track:t-late')).resolves.toBe('asset://late.png')
    } finally {
      nowSpy.mockRestore()
    }
  })

  it('艺术家无封面时按艺术家名生成占位图', async () => {
    vi.mocked(libraryService.artistCover).mockResolvedValue(null)
    await expect(loadCover('artist:林墨')).resolves.toMatch(/^data:image\/svg\+xml/)
  })

  it('曲库元数据尚未就绪（取不到曲目）时保持 null，交给调用方默认图', async () => {
    vi.mocked(libraryService.cover).mockResolvedValue(null)
    await expect(loadCover('track:unknown-id')).resolves.toBeNull()
  })
})
