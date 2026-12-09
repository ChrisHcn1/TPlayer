/**
 * 格式筛选芯片 / 格式徽标列的共享判定（琥珀金界面 amber-ui）
 *
 * 纯函数：SongsView 的筛选芯片行与 TrackRow 的格式列共用同一套判定与文案，
 * 保证「筛出什么」与「行内标注什么」永远一致。可单测。
 *
 * 格式判定约定：
 *  - DSD：dsf / dff 扩展名或 SACD 轨（classifyQuality === 'dsd'）；
 *  - FLAC / MP3：按小写扩展名精确匹配；
 *  - 收藏：由调用方注入谓词（isFavorite），本模块不依赖 store。
 */
import type { Track } from '../types'
import { classifyQuality } from '../services/audio-quality'

/** 芯片键（'all' 由调用方短路，不进谓词） */
export type FormatChipKey = 'dsd' | 'flac' | 'mp3' | 'fav'

/** 该曲目是否命中某个芯片（isFav 由调用方注入，保持本模块无 store 依赖） */
export function matchFormatChip(track: Track, chip: FormatChipKey, isFav: boolean): boolean {
  switch (chip) {
    case 'dsd':
      return classifyQuality(track) === 'dsd'
    case 'flac':
      return track.format === 'flac'
    case 'mp3':
      return track.format === 'mp3'
    case 'fav':
      return isFav
  }
}

/** 格式列文案：DSD 轨统一标 'DSD'，其余标大写扩展名（未知格式返回空串不渲染） */
export function formatLabel(track: Track): string {
  const format = (track.format ?? '').toLowerCase()
  if (format === 'dsf' || format === 'dff' || track.isSacd === true) return 'DSD'
  return format.toUpperCase()
}

/** 是否 DSD 轨（格式列金色 chip 判定） */
export function isDsdTrack(track: Track): boolean {
  const format = (track.format ?? '').toLowerCase()
  return format === 'dsf' || format === 'dff' || track.isSacd === true
}

/** DSD 采样率徽标文案（如 "DSD 2.8MHz"）；非 DSD 轨或速率未知返回 undefined */
export function dsdRateLabel(track: Track): string | undefined {
  if (!isDsdTrack(track)) return undefined
  const rate = track.sacdDsdRate ?? track.sampleRate ?? 0
  if (rate >= 1_000_000) return `DSD ${(rate / 1_000_000).toFixed(1)}MHz`
  if (rate >= 1000) return `DSD ${Math.round(rate / 1000)}kHz`
  return undefined
}
