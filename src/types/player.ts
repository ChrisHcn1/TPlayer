/**
 * 播放器领域模型（前端）
 *
 * 设计要点：前端只依赖下面这组稳定接口，不感知底层是 rodio 还是外部进程；
 * 引擎差异全部由 Rust 侧 `PlayerEngine` trait 吸收（见 ARCHITECTURE.md）。
 */

/** 均衡器单频段（与后端 `EqBand` 对齐） */
export interface EqBand {
  /** 中心频率（Hz） */
  freq: number
  /** 增益（dB，-15 ~ +15） */
  gainDb: number
  /** Q 值（0.1 ~ 10） */
  q: number
}

/** 真峰值限制器配置（与后端 LimiterConfig 对齐） */
export interface LimiterConfig {
  enabled: boolean
  thresholdDb: number
  releaseMs: number
}

/** 交叉淡化曲线（与后端 CrossfadeCurve 的 serde camelCase 对齐） */
export type CrossfadeCurve = 'equalPower' | 'equalGain' | 'fast'

/** 播放状态机状态 */
export type PlaybackStatus = 'idle' | 'loading' | 'playing' | 'paused' | 'stopped' | 'error'

/** 播放模式 */
export type PlayMode = 'order' | 'repeat-all' | 'repeat-one' | 'shuffle'

/** 播放器能力声明：UI 据此决定控件启用态，避免对引擎能力做硬编码假设 */
export interface PlayerCapabilities {
  /** 是否支持精确 seek */
  seek: boolean
  /** 是否支持软件音量（否则只能调用系统音量） */
  volumeControl: boolean
  /** 是否支持变速播放 */
  rateControl: boolean
  /** 支持的无缝解码格式（小写扩展名） */
  supportedFormats: string[]
}

/** 播放快照（后端为唯一真相源，前端只读） */
export interface PlaybackSnapshot {
  status: PlaybackStatus
  /** 当前曲目 ID */
  trackId: string | null
  /** 当前播放位置（毫秒，整数，避免浮点抖动） */
  positionMs: number
  /** 总时长（毫秒，未知为 0） */
  durationMs: number
  /** 音量 0.0 ~ 1.0 */
  volume: number
  muted: boolean
  /** 播放倍速（1.0 = 原速；有效区间 0.25 ~ 4.0） */
  rate: number
  mode: PlayMode
  /** 播放错误信息 */
  error: string | null
  /** 播放错误码（如 DEPENDENCY_MISSING）；前端据此按码分支处理 */
  errorCode?: string | null
}

/** 播放上下文：决定"下一首"的语义 */
export interface PlayContext {
  /** 上下文类型：曲库 / 专辑 / 歌单 / 搜索结果 */
  source: 'library' | 'album' | 'artist' | 'playlist' | 'search'
  /** 上下文标识（专辑 ID / 歌单 ID 等，library 与 search 为 null） */
  sourceId: string | null
  /** 上下文曲目 ID 有序列表 */
  trackIds: string[]
  /** 起播下标（列表双击时传入）：重复曲目时后端据此定位队列位置 */
  startIndex?: number
  /** 续播/连播强制接管意图（Rust 经 compat-play 事件传入）：core 未就绪时也预热并在就绪后自动切播 */
  force?: boolean
}

/**
 * 播放器接口（前端侧契约）
 * 所有实现（Tauri 命令桥接、未来的 WebAudio 降级实现）都必须满足该接口。
 */
export interface IPlayer {
  /**
   * 初始化播放器。Tauri 实现返回上次会话恢复出的播放上下文（断点续播），
   * 无恢复内容时为 null；恢复后的完整快照由随后的 snapshot() 读取。
   */
  init(): Promise<PlayContext | null>
  capabilities(): Promise<PlayerCapabilities>
  snapshot(): Promise<PlaybackSnapshot>
  /**
   * 订阅后端推送的播放事件（进度 / 曲目切换 / 结束等）。
   * 返回取消订阅函数；Tauri 实现桥接 playback://event，Web 实现由本地引擎推送。
   */
  subscribe(listener: (event: PlaybackEvent) => void): () => void
  play(trackId: string, context?: PlayContext): Promise<void>
  /**
   * 兜底通道静默接管（compat-play 事件路径专用；由 CompatPlayer 实现，base 实现无需提供）。
   * 与 play 的区别：后端已完成队列/快照占位，本方法直接解码播放，不再触发后端占位事件。
   */
  playCompat?(trackId: string, context?: PlayContext): Promise<void>
  pause(): Promise<void>
  resume(): Promise<void>
  stop(): Promise<void>
  next(): Promise<void>
  previous(): Promise<void>
  seek(positionMs: number): Promise<void>
  setVolume(volume: number): Promise<void>
  setMuted(muted: boolean): Promise<void>
  setMode(mode: PlayMode): Promise<void>
  /** 设置播放倍速（有效区间 0.25 ~ 4.0） */
  setRate(rate: number): Promise<void>
  /** 设置 AB 循环区间（毫秒）；传 null 关闭。到 B 点自动跳回 A 点，切歌自动清除 */
  setAbLoop(range: { aMs: number; bMs: number } | null): Promise<void>
  /** 设置交叉淡化（启用开关 + 时长毫秒 0~3000 + 曲线）；浏览器 mock 忽略 */
  setCrossfade(enabled: boolean, durationMs: number, curve?: CrossfadeCurve): Promise<void>
  /** 本次自动连播是否走无间隙（同专辑连续曲目）；不持久化 */
  setGapless(enabled: boolean): Promise<void>
  /** 设置音量归一化开关与目标 LUFS；浏览器 mock 忽略 */
  setReplaygain(enabled: boolean, targetLufs?: number): Promise<void>
  /** 设置实验室均衡器配置（频段增益 + 总开关 + 旁通）；浏览器 mock 忽略 */
  setEq(enabled: boolean, bands: EqBand[], outputGainDb?: number, bypass?: boolean): Promise<void>
  /** 设置真峰值限制器；浏览器 mock 忽略 */
  setLimiter(enabled: boolean, thresholdDb: number, releaseMs: number): Promise<void>
  /** 读取真峰值限制器配置；浏览器 mock 返回默认值 */
  getLimiter(): Promise<LimiterConfig>
  /**
   * 设置睡眠定时器：delayMs 毫秒后到期；waitTrackEnd=true 时到期后播完当前曲目才停止
   * （delayMs=0 表示立即进入"播完当前曲目"等待）。
   */
  setSleepTimer(delayMs: number, waitTrackEnd: boolean): Promise<void>
  /** 取消睡眠定时器 */
  cancelSleepTimer(): Promise<void>
  /** 查询睡眠定时器状态 */
  sleepTimerStatus(): Promise<SleepTimerState>
  /** 从播放队列移除指定下标的曲目（移除当前播放曲目不打断播放） */
  removeFromQueue(index: number): Promise<void>
  /** 拖动排序：把 from 位置的曲目移到 to 位置 */
  moveInQueue(from: number, to: number): Promise<void>
  dispose(): Promise<void>
}

/** 睡眠定时器状态（后端为唯一真相源） */
export interface SleepTimerState {
  active: boolean
  waitTrackEnd: boolean
  /** 到期时刻（Unix epoch 毫秒）；未启用时为 null */
  endsAtMs: number | null
}

/** 播放状态事件（后端 -> 前端推送） */
export type PlaybackEvent =
  | { type: 'status'; payload: { status: PlaybackStatus } }
  | { type: 'track'; payload: { trackId: string; durationMs: number } }
  | { type: 'progress'; payload: { positionMs: number } }
  | { type: 'volume'; payload: { volume: number; muted: boolean } }
  | { type: 'mode'; payload: { mode: PlayMode } }
  | { type: 'rate'; payload: { rate: number } }
  | { type: 'ended'; payload: { trackId: string } }
  | { type: 'sleepTimer'; payload: SleepTimerState }
  | { type: 'queue'; payload: PlayContext }
  | { type: 'error'; payload: { message: string; trackId: string | null } }

/** 播放次数四元组（与后端 `PlaybackStatsDto` camelCase 对齐，旧版对端可能缺失） */
export interface SyncPlaybackStats {
  playedCount: number
  skipCount: number
  updatedAt: number
}

/** 交接窗口中的一首曲目（只含跨设备身份，不含路径） */
export interface SyncHandoffTrack {
  canonicalId: string
  title: string
  artists: string[]
  album: string
  durationMs: number
  /** 对端该曲目的播放次数四元组（旧版对端不携带，反序列化为 undefined） */
  stats?: SyncPlaybackStats
}

/** 配对请求（接收端全局弹窗展示 6 位配对码） */
export interface SyncPairingRequest {
  pairingId: string
  peerId: string
  peerName: string
  /** 6 位配对码（双方一致，接收端确认即完成配对） */
  sas: string
}

/** 已配对设备推送的续播提议（sync://resume-offer） */
export interface SyncResumeOffer {
  offerId: string
  peerId: string
  peerName: string
  canonicalId: string
  title: string
  artists: string[]
  album: string
  positionMs: number
  durationMs: number
  status: string
  sentAt: number
  /** 对端播放模式：order / repeat-all / repeat-one / shuffle */
  playMode: string
  /** 交接窗口：对端当前曲目之后最多 20 首 */
  upcoming: SyncHandoffTrack[]
  /** 当前曲目的播放次数四元组（旧版对端不携带，反序列化为 undefined） */
  stats?: SyncPlaybackStats
}

/** 续播接管结果：当前曲目缺失时可能接管窗口内后续曲目 */
export interface SyncResumeAccepted {
  /** 是否命中对端正在播放的当前曲目 */
  resumedCurrent: boolean
  /** 实际接管的曲目标题 */
  title: string
}

/** 离线交接包（6 位确认码 + 二维码 / 文本粘贴，无需联网） */
export interface SyncHandoffPackage {
  /** 载荷版本 */
  v: number
  createdAt: number
  deviceName: string
  canonicalId: string
  title: string
  artists: string[]
  album: string
  positionMs: number
  durationMs: number
  status: string
  playMode: string
  upcoming: SyncHandoffTrack[]
  /** 6 位十六进制确认码 */
  code: string
  /** 当前曲目的播放次数四元组（旧版交接包不携带，反序列化为 undefined） */
  stats?: SyncPlaybackStats
}
