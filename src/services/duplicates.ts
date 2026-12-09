/**
 * 重复曲目检测（元数据匹配 + 音频指纹）。
 * 检测在 Rust 侧阻塞线程池完成；前端只负责选择规则与展示，不自动删除任何文件。
 */
import { callCommand, isTauriRuntime } from './ipc'

export interface DuplicateTrack {
  id: string
  title: string
  artists: string[]
  album: string
  duration: number
  format: string
  bitrate: number | null
  fileSize: number
  filePath: string
}

export interface DuplicateGroup {
  reason: 'metadata' | 'fingerprint' | 'both'
  confidence: number
  tracks: DuplicateTrack[]
}

export interface DuplicateReport {
  groups: DuplicateGroup[]
  fingerprintLimited: boolean
}

export async function scanDuplicates(useFingerprint: boolean): Promise<DuplicateReport> {
  if (!isTauriRuntime()) return { groups: [], fingerprintLimited: false }
  return callCommand<DuplicateReport>('library_duplicate_groups', { useFingerprint })
}
