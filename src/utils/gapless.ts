/**
 * 自动无间隙判定：同一张专辑（或同一 CUE 源 / SACD 碟）且轨号连续时，
 * 曲目之间通常没有留白，应关闭淡变直接衔接；其余场景仍走交叉淡化。
 *
 * 只做保守判定：任一关键信息缺失就返回 false，宁可多淡变也不要错切。
 */
import type { Track } from '../types'

export function shouldPlayGapless(current: Track | null | undefined, next: Track | null | undefined): boolean {
  if (!current || !next) return false

  // CUE 分轨：同一源文件且分轨号连续
  if (current.isCue && next.isCue && current.cueSource && current.cueSource === next.cueSource) {
    const a = current.trackNumber
    const b = next.trackNumber
    return a !== null && b !== null && b === a + 1
  }

  // SACD ISO 分轨：同一碟、同一音区、索引连续
  if (
    current.isSacd &&
    next.isSacd &&
    current.filePath === next.filePath &&
    current.sacdTrackIndex !== undefined &&
    next.sacdTrackIndex !== undefined
  ) {
    return next.sacdTrackIndex === current.sacdTrackIndex + 1
  }

  // 普通专辑：albumId 优先，其次同名专辑（且专辑名不能是占位）
  const sameAlbum = current.albumId && next.albumId
    ? current.albumId === next.albumId
    : Boolean(current.album) &&
      current.album === next.album &&
      !/^(未知专辑|unknown album)$/i.test(current.album)

  if (!sameAlbum) return false
  const a = current.trackNumber
  const b = next.trackNumber
  return a !== null && b !== null && b === a + 1
}
