import { describe, expect, it } from 'vitest'

import { shouldPlayGapless } from './gapless'
import type { Track } from '../types'

function track(patch: Partial<Track>): Track {
  return {
    id: patch.id ?? 't',
    filePath: patch.filePath ?? '/t.flac',
    title: patch.title ?? 't',
    artists: [],
    album: patch.album ?? '',
    albumId: patch.albumId ?? null,
    trackNumber: patch.trackNumber ?? null,
    duration: patch.duration ?? 100,
    ...patch,
  } as Track
}

describe('gapless 自动判定', () => {
  it('同专辑连续轨号走无间隙', () => {
    const a = track({ albumId: 'alb-1', trackNumber: 3 })
    const b = track({ albumId: 'alb-1', trackNumber: 4, id: 'b' })
    expect(shouldPlayGapless(a, b)).toBe(true)
  })

  it('不同专辑或轨号不连续不走无间隙', () => {
    expect(shouldPlayGapless(track({ albumId: 'a', trackNumber: 1 }), track({ albumId: 'b', trackNumber: 2 }))).toBe(false)
    expect(shouldPlayGapless(track({ albumId: 'a', trackNumber: 1 }), track({ albumId: 'a', trackNumber: 3 }))).toBe(false)
  })

  it('同一 CUE 源连续分轨走无间隙', () => {
    const a = track({ isCue: true, cueSource: '/a.cue', trackNumber: 1 })
    const b = track({ isCue: true, cueSource: '/a.cue', trackNumber: 2, id: 'b' })
    expect(shouldPlayGapless(a, b)).toBe(true)
  })

  it('同一 SACD ISO 连续索引走无间隙', () => {
    const a = track({ isSacd: true, filePath: '/a.iso', sacdTrackIndex: 1 })
    const b = track({ isSacd: true, filePath: '/a.iso', sacdTrackIndex: 2, id: 'b' })
    expect(shouldPlayGapless(a, b)).toBe(true)
  })
})
