import { describe, expect, it } from 'vitest'

import type { Track } from '../types'
import { classifyQuality } from './audio-quality'

function make(partial: Partial<Track>): Track {
  return {
    id: 't',
    title: 't',
    artists: [],
    album: 'a',
    albumId: null,
    duration: 0,
    trackNumber: null,
    year: null,
    filePath: '',
    fileSize: 0,
    format: '',
    bitrate: null,
    sampleRate: null,
    hasCover: false,
    addedAt: 0,
    modifiedAt: 0,
    ...partial,
  } as Track
}

describe('classifyQuality', () => {
  it('解析占位 / 元数据未就绪时返回 null', () => {
    expect(classifyQuality(make({ metadataPending: true }))).toBeNull()
    expect(classifyQuality(make({ isoPlaceholder: true }))).toBeNull()
  })

  it('DSD：原生 DSD 容器', () => {
    expect(classifyQuality(make({ format: 'dsf' }))).toBe('dsd')
    expect(classifyQuality(make({ format: 'dff' }))).toBe('dsd')
  })

  it('DSD：SACD 虚拟分轨带原始 DSD 采样率', () => {
    expect(classifyQuality(make({ isSacd: true, sacdDsdRate: 2822400 }))).toBe('dsd')
  })

  it('APE：独立格式等级，不并入 SQ / HR / Hi-Res', () => {
    expect(classifyQuality(make({ format: 'ape' }))).toBe('ape')
    expect(classifyQuality(make({ format: 'ape', sampleRate: 44100 }))).toBe('ape')
    expect(classifyQuality(make({ format: 'ape', sampleRate: 96000 }))).toBe('ape')
    expect(classifyQuality(make({ format: 'APE', bitrate: 960000 }))).toBe('ape')
  })

  it('DTS：独立格式等级，全系列统一，不再按 profile / 采样率 / 码率细分', () => {
    expect(classifyQuality(make({ format: 'dts', codec: 'dts', codecProfile: 'DTS', bitrate: 320000 }))).toBe('dts')
    expect(classifyQuality(make({ format: 'dtshd', codec: 'dts', codecProfile: 'DTS-HD MA', sampleRate: 96000 }))).toBe('dts')
    expect(classifyQuality(make({ format: 'dts', codec: 'dts', codecProfile: 'DTS-HD HRA', sampleRate: 48000 }))).toBe('dts')
    // 封在 .wav 容器里的 DTS 音轨也归入 DTS
    expect(classifyQuality(make({ format: 'wav', codec: 'dts', codecProfile: 'DTS-HD MA' }))).toBe('dts')
    // 缺 profile / 码率仍能按格式判定
    expect(classifyQuality(make({ format: 'dts', codec: 'dts' }))).toBe('dts')
  })

  it('DSD 优先于其它判定（SACD 虚拟分轨）', () => {
    expect(classifyQuality(make({ isSacd: true, sacdDsdRate: 2822400, format: 'dsf' }))).toBe('dsd')
  })

  it('无损按采样率分 SQ / HR / Hi-Res', () => {
    expect(classifyQuality(make({ format: 'flac', sampleRate: 44100 }))).toBe('sq')
    expect(classifyQuality(make({ format: 'flac', sampleRate: 48000 }))).toBe('hr')
    expect(classifyQuality(make({ format: 'flac', sampleRate: 96000 }))).toBe('hires')
  })

  it('有损按比特率分 HQ / 标准', () => {
    expect(classifyQuality(make({ format: 'mp3', bitrate: 320000 }))).toBe('hq')
    expect(classifyQuality(make({ format: 'mp3', bitrate: 192000 }))).toBe('standard')
    expect(classifyQuality(make({ format: 'aac', bitrate: 128000 }))).toBe('standard')
  })

  it('高采样率 m4a 视为 ALAC 无损', () => {
    expect(classifyQuality(make({ format: 'm4a', sampleRate: 96000 }))).toBe('hires')
  })

  it('无损但缺采样率回落 SQ', () => {
    expect(classifyQuality(make({ format: 'flac', sampleRate: null }))).toBe('sq')
  })

  it('有损但缺比特率无法判定', () => {
    expect(classifyQuality(make({ format: 'mp3', bitrate: null }))).toBeNull()
  })

  it('解析占位曲目不展示任何徽章', () => {
    expect(classifyQuality(make({ format: 'ape', metadataPending: true }))).toBeNull()
    expect(classifyQuality(make({ format: 'dts', isoPlaceholder: true }))).toBeNull()
  })
})
