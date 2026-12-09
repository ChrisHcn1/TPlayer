/**
 * 音频质量分级（行业对齐）
 *
 * 依据曲目的 格式 / 比特率 / 采样率 / SACD-DSD 信息，将音频归入质量等级，
 * 供播放列表等场景在曲目后展示统一的音质标识。
 *
 * 分级边界对齐用户规范：
 *   1. 标准音质  128–192kbps 有损
 *   2. HQ       320kbps 有损（MP3/AAC）
 *   3. SQ       无损 CD 级 44.1kHz/16bit
 *   4. HR       高清无损 48kHz/24bit
 *   5. Hi-Res   高解析 96kHz/24bit+
 *   6. DSD      母带 / DSD64+（独立格式等级）
 *   7. APE      Monkey's Audio 无损压缩（独立格式等级）
 *   8. DTS      DTS / DTS-HD 系列（独立格式等级）
 *
 * DSD / APE / DTS 是「格式等级」：与 DSD 一样按真实编码格式短路判定，一眼可辨，
 * 不再按采样率 / 码率并入 SQ / HR / Hi-Res / HQ 等通用档。
 *
 * 列表型 Track 不含 bitDepth 字段，故其余无损档用 采样率 推断 HR/Hi-Res（≥48k 视为高清，
 * ≥88.2k 视为高解析），缺失采样率时回落 SQ；有损档用比特率判定 HQ/标准。
 */

export type AudioQualityLevel =
  | 'standard'
  | 'hq'
  | 'sq'
  | 'hr'
  | 'hires'
  | 'dsd'
  | 'ape'
  | 'dts'

export interface QualityMeta {
  /** i18n 短标识键（如 quality.label.standard） */
  labelKey: string
  /** i18n 说明键（悬停提示） */
  descKey: string
  /** 背景色（实心）或渐变起止色（Hi-Res） */
  bg: string
  /** Hi-Res 金橙渐变：[起, 止]；其余档为 undefined */
  grad?: [string, string]
  /** 文字色 */
  fg: string
  /** 宽（dp，前端按 1dp≈1px） */
  w: number
  /** 高（dp） */
  h: number
  /** 字号（px / sp） */
  font: number
  /** 字重（默认 600，Hi-Res 700） */
  weight?: number
}

export const QUALITY_LEVELS: Record<AudioQualityLevel, QualityMeta> = {
  standard: {
    labelKey: 'quality.label.standard',
    descKey: 'quality.desc.standard',
    bg: '#8C8C8C',
    fg: '#FFFFFF',
    w: 24,
    h: 12,
    font: 10,
  },
  hq: {
    labelKey: 'quality.label.hq',
    descKey: 'quality.desc.hq',
    bg: '#1677FF',
    fg: '#FFFFFF',
    w: 20,
    h: 12,
    font: 10,
  },
  sq: {
    labelKey: 'quality.label.sq',
    descKey: 'quality.desc.sq',
    bg: '#52C41A',
    fg: '#FFFFFF',
    w: 20,
    h: 12,
    font: 10,
  },
  hr: {
    labelKey: 'quality.label.hr',
    descKey: 'quality.desc.hr',
    bg: '#1890FF',
    fg: '#FFFFFF',
    w: 22,
    h: 14,
    font: 11,
  },
  hires: {
    labelKey: 'quality.label.hires',
    descKey: 'quality.desc.hires',
    bg: '#FFD700',
    grad: ['#FFD700', '#FFA500'],
    fg: '#000000',
    w: 28,
    h: 16,
    font: 9,
    weight: 700,
  },
  dsd: {
    labelKey: 'quality.label.dsd',
    descKey: 'quality.desc.dsd',
    // 颜色走 CSS 变量：琥珀金新界面（lab: amber-ui）开启时经 --q-dsd-* 覆写为金色，
    // 默认保持紫色主题原样，关闭开关零影响
    bg: 'var(--q-dsd-bg, #722ED1)',
    fg: 'var(--q-dsd-fg, #FFFFFF)',
    w: 30,
    h: 16,
    font: 10,
  },
  ape: {
    labelKey: 'quality.label.ape',
    descKey: 'quality.desc.ape',
    bg: '#08979C',
    fg: '#FFFFFF',
    w: 30,
    h: 16,
    font: 10,
  },
  dts: {
    labelKey: 'quality.label.dts',
    descKey: 'quality.desc.dts',
    bg: '#D4380D',
    fg: '#FFFFFF',
    w: 30,
    h: 16,
    font: 10,
  },
}

/** 常见无损容器（m4a 可能是 AAC 或 ALAC，单独按采样率判定；ape/dts 已由格式等级短路） */
const LOSSLESS_FORMATS = new Set([
  'flac',
  'wav',
  'aiff',
  'aif',
  'wv',
  'tta',
  'tak',
  'w64',
  'caf',
  'dsf',
  'dff',
])

interface QualityTrack {
  format: string
  bitrate: number | null
  sampleRate: number | null
  metadataPending?: boolean
  isoPlaceholder?: boolean
  isSacd?: boolean
  sacdDsdRate?: number | null
  /** ffprobe 编码名（如 dts / flac），用于识别封装在其他容器里的 DTS 音轨 */
  codec?: string | null
  /** ffprobe profile（如 "DTS-HD MA"）；保留给未来细分，当前分级不使用 */
  codecProfile?: string | null
}

/** 将曲目归类为质量等级；无法判定（占位 / 缺元数据）返回 null */
export function classifyQuality(track: QualityTrack): AudioQualityLevel | null {
  if (!track || track.metadataPending || track.isoPlaceholder) return null

  const fmt = (track.format || '').toLowerCase()
  const sr = track.sampleRate ?? 0
  const kbps = track.bitrate ? Math.round(track.bitrate / 1000) : null

  // 独立格式等级：与 DSD 并列，按真实编码格式短路判定，不再按采样率 / 码率
  // 并入 SQ / HR / Hi-Res / HQ 等通用档，便于在列表里一眼区分编码格式。
  //  - DSD：原生 DSD 容器，或 SACD 镜像经虚拟分轨且带原始 DSD 采样率
  const isDsd =
    fmt === 'dsf' ||
    fmt === 'dff' ||
    (Boolean(track.isSacd) && (track.sacdDsdRate ?? 0) > 0)
  if (isDsd) return 'dsd'

  //  - APE：Monkey's Audio 无损压缩
  if (fmt === 'ape') return 'ape'

  //  - DTS：DTS / DTS-HD 全系列（含封在 .wav 容器里的 DTS 音轨）
  const codec = (track.codec || '').toLowerCase()
  const isDts = codec === 'dts' || fmt === 'dts' || fmt === 'dtshd'
  if (isDts) return 'dts'

  const isLossless = LOSSLESS_FORMATS.has(fmt)
  // m4a 高采样率视为 ALAC 无损
  const maybeAlac = fmt === 'm4a' && sr > 48000

  if (isLossless || maybeAlac) {
    if (sr >= 88200) return 'hires'
    if (sr >= 48000) return 'hr'
    return 'sq'
  }

  // 有损：按比特率分 HQ / 标准
  if (kbps != null) {
    return kbps >= 256 ? 'hq' : 'standard'
  }

  // 无码率且非明确无损：无法可靠判定
  return null
}

/**
 * 曲目对应的「格式处理链」i18n key（chain.path.*），供音质徽章 title / 信号链复用。
 * 分类依据与播放引擎实际路径一致：SACD ISO 导出 DSF 后转 PCM；原生 DSD 容器转 PCM；
 * DTS 等有损/无损容器统一 ffmpeg 解码转 PCM。前端不做设备协商，输出均为共享混音。
 */
export function qualityChainDescKey(track: QualityTrack): 'sacd' | 'dsd' | 'pcm' {
  const fmt = (track.format || '').toLowerCase()
  if (Boolean(track.isSacd) && (track.sacdDsdRate ?? 0) > 0) return 'sacd'
  if (fmt === 'dsf' || fmt === 'dff') return 'dsd'
  return 'pcm'
}

/**
 * 各等级可直接复用的矢量 SVG（行业标注样式，单文件 <1KB，可导入 Android/iOS/前端）。
 * 内联于项目时建议改用 <AudioQualityBadge>，本导出仅供复制复用参考。
 */
export const QUALITY_SVG: Record<AudioQualityLevel, string> = {
  standard:
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 12" width="24" height="12"><rect width="24" height="12" rx="2" fill="#8C8C8C"/><text x="12" y="9" font-size="10" font-weight="600" fill="#FFFFFF" text-anchor="middle" font-family="sans-serif">标准</text></svg>',
  hq: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 12" width="20" height="12"><rect width="20" height="12" rx="2" fill="#1677FF"/><text x="10" y="9" font-size="10" font-weight="600" fill="#FFFFFF" text-anchor="middle" font-family="sans-serif">HQ</text></svg>',
  sq: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 12" width="20" height="12"><rect width="20" height="12" rx="2" fill="#52C41A"/><text x="10" y="9" font-size="10" font-weight="600" fill="#FFFFFF" text-anchor="middle" font-family="sans-serif">SQ</text></svg>',
  hr: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 22 14" width="22" height="14"><rect width="22" height="14" rx="2" fill="#1890FF"/><text x="11" y="10.5" font-size="11" font-weight="600" fill="#FFFFFF" text-anchor="middle" font-family="sans-serif">HR</text></svg>',
  hires:
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 28 16" width="28" height="16"><defs><linearGradient id="goldGrad" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#FFD700"/><stop offset="100%" stop-color="#FFA500"/></linearGradient></defs><rect width="28" height="16" rx="2" fill="url(#goldGrad)"/><text x="14" y="11.5" font-size="9" font-weight="700" fill="#000000" text-anchor="middle" font-family="sans-serif">Hi-Res</text></svg>',
  dsd: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 16" width="30" height="16"><rect width="30" height="16" rx="2" style="fill:var(--q-dsd-bg, #722ED1)"/><text x="15" y="11.5" font-size="10" font-weight="600" style="fill:var(--q-dsd-fg, #FFFFFF)" text-anchor="middle" font-family="sans-serif">DSD</text></svg>',
  ape: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 16" width="30" height="16"><rect width="30" height="16" rx="2" fill="#08979C"/><text x="15" y="11.5" font-size="10" font-weight="600" fill="#FFFFFF" text-anchor="middle" font-family="sans-serif">APE</text></svg>',
  dts: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 16" width="30" height="16"><rect width="30" height="16" rx="2" fill="#D4380D"/><text x="15" y="11.5" font-size="10" font-weight="600" fill="#FFFFFF" text-anchor="middle" font-family="sans-serif">DTS</text></svg>',
}
