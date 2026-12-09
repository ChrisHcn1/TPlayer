import { createPinia, setActivePinia } from 'pinia'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import {
  ANDROID_COLLECTION_ALL,
  androidCollectionTracks,
  bufferAndroidMediaEvents,
  drainAndroidMediaEvents,
  makeAndroidTrackMediaId,
  parseAndroidTrackMediaId,
} from './androidMedia'

vi.mock('../utils/platform', async () => {
  const actual = await vi.importActual<typeof import('../utils/platform')>('../utils/platform')
  return { ...actual, isAndroid: () => true }
})

beforeEach(() => setActivePinia(createPinia()))

describe('android mediaId', () => {
  it('round-trips collection and track id', () => {
    const mediaId = makeAndroidTrackMediaId(ANDROID_COLLECTION_ALL, 'track/with spaces')
    expect(parseAndroidTrackMediaId(mediaId)).toEqual({
      collection: ANDROID_COLLECTION_ALL,
      trackId: 'track/with spaces',
    })
  })

  it('rejects unrelated media ids', () => {
    expect(parseAndroidTrackMediaId('com.tplayer.all')).toBeNull()
    expect(parseAndroidTrackMediaId(null)).toBeNull()
  })
})

describe('android media startup events', () => {
  afterEach(() => {
    drainAndroidMediaEvents({})
  })

  it('replays events dispatched before App mounted and stops capturing afterwards', () => {
    const onCollection = vi.fn()
    const onPlayId = vi.fn()
    const onSearch = vi.fn()

    bufferAndroidMediaEvents()
    window.dispatchEvent(
      new CustomEvent('android-media-collection', {
        detail: { collection: ANDROID_COLLECTION_ALL },
      }),
    )
    window.dispatchEvent(
      new CustomEvent('android-media-search', { detail: { query: '周杰伦' } }),
    )

    drainAndroidMediaEvents({
      'android-media-collection': onCollection,
      'android-media-play-id': onPlayId,
      'android-media-search': onSearch,
    })

    expect(onCollection).toHaveBeenCalledTimes(1)
    expect(
      (onCollection.mock.calls[0]?.[0] as CustomEvent<{ collection: string }> | undefined)
        ?.detail.collection,
    ).toBe(ANDROID_COLLECTION_ALL)
    expect(
      (onSearch.mock.calls[0]?.[0] as CustomEvent<{ query: string }> | undefined)?.detail.query,
    ).toBe('周杰伦')
    expect(onPlayId).not.toHaveBeenCalled()

    window.dispatchEvent(
      new CustomEvent('android-media-search', { detail: { query: 'later' } }),
    )
    expect(onSearch).toHaveBeenCalledTimes(1)
  })
})

describe('android collection aliases', () => {
  it('accepts short collection ids sent by MediaSessionController', () => {
    expect(androidCollectionTracks('all').path).toBe('/songs')
    expect(androidCollectionTracks('recent').path).toBe('/recent')
    expect(androidCollectionTracks('favorites').path).toBe('/favorites')
    expect(androidCollectionTracks('unknown').path).toBe('')
  })
})
