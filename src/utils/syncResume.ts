/**
 * 实验室·无网同步续播：播放统计状态机（纯逻辑，无副作用）。
 *
 * ## 为什么独立成模块
 *
 * 原逻辑内嵌在 `stores/player.ts` 的闭包里，只能靠真实播放流程间接验证，
 * 而「显式点播 vs 自动连播」的判定恰恰发生在**事件与 await 的竞态**中 ——
 * 最容易出错、最需要单测的地方。这里把状态机抽成纯对象，
 * 由 store 负责调用后端上报，判定逻辑本身可独立测试。
 *
 * ## 核心语义
 *
 * - **一次播放 = 一个事件**：曲目开始时登记（pending），结束时收口（flush）。
 * - **completed**：自然播完 → 参与冷却；中途切走 → 不参与。
 * - **bypass**：用户显式点播某首 → 记录但不抑制自动选曲（不进入冷却集）。
 *
 * ## 竞态：显式意图与 `track` 事件的到达顺序
 *
 * 后端起播时推送 `track` 事件，而前端 `play()` 里 `await` 的返回与该事件的
 * 到达**没有顺序保证**：
 *
 * - 事件先到 → pending 已建立，直接标记即可；
 * - 事件后到 → `play()` 返回时 pending 还是**上一首**的记录，
 *   此时若直接标记会把上一首（自动选中、应参与冷却）错误地标成 bypass，
 *   而用户点播的那首反而丢失了 bypass 标记。
 *
 * 故先记下曲目 id（`expectExplicit`），由 `track` 事件按 id 认领，
 * 两种顺序都正确。
 */

/** 一次待统计的播放 */
export interface PendingPlay {
  /** 曲目 id */
  trackId: string
  /** 起播时刻（Unix 毫秒） */
  startedAt: number
  /** 是否用户显式点播（显式意图优先，不抑制自动选曲） */
  bypass: boolean
  /**
   * 本次播放的稳定事件 id（W-06）。
   * 定时落盘与最终收口复用同一 id，后端按 id 幂等更新同一行 play_events，
   * 不会因周期性写入产生多条事件污染冷却统计。
   */
  eventId: string
}

/** 收口后上报给后端的事件 */
export interface PlayEventReport {
  /** 曲目 id */
  trackId: string
  /** 实际收听时长（毫秒） */
  playedMs: number
  /** 是否自然播完 */
  completed: boolean
  /** 是否用户显式点播 */
  bypass: boolean
  /** 稳定事件 id（见 PendingPlay.eventId） */
  eventId: string
}

/** 无网同步续播播放统计器 */
export interface SyncResumeTracker {
  /** 登记新曲目开始播放（`explicit` = 是否用户显式点播） */
  start: (trackId: string, explicit: boolean, startedAt?: number) => void
  /**
   * 曲目结束（自然播完 / 中途切走）时收口。
   *
   * @param completed 是否自然播完
   * @param durationMs 曲目时长（仅 completed=true 时用作收听时长）
   * @param now 当前时刻（用于计算未播完时的实际收听时长）
   * @returns 需上报的事件；无待统计播放时返回 null
   */
  flush: (completed: boolean, durationMs?: number, now?: number) => PlayEventReport | null
  /**
   * 处理后端 `track` 事件：认领显式意图、收口上一首、登记新曲目。
   *
   * @param trackId 后端推送的曲目 id
   * @returns 该曲目是否为用户显式点播，以及被收口的上一首事件
   */
  handleTrackEvent: (
    trackId: string,
    now?: number,
  ) => { explicit: boolean; closed: PlayEventReport | null }
  /** 登记「用户显式点播」的意图，等待对应的 `track` 事件认领 */
  expectExplicit: (trackId: string) => void
  /**
   * 标记当前待统计播放为「用户显式点播」。
   *
   * 必须校验 pending 指向的确实是目标曲目 —— 否则会把**上一首**
   * （自动选中、应参与冷却）错误地标成 bypass。
   *
   * @returns 是否成功标记
   */
  markExplicit: (trackId: string) => boolean
  /**
   * 登记播放进度（来自后端 progress 事件）。
   * 只有 playing 状态下的单调正增量才计入收听时长，暂停 / seek 跳变不计。
   */
  notePosition: (positionMs: number, playing: boolean) => void
  /** 撤销显式意图（起播失败时调用，避免误标下一首） */
  clearExplicit: () => void
  /** 当前待统计的播放（只读快照） */
  peek: () => PendingPlay | null
  /**
   * W-06：取当前进度的**不收口**快照，供定时落盘使用。
   * 与 `flush` 的区别：不清空 pending、不重置收听累计——同 event_id 反复
   * 上报同一行，最终仍由 `flush` 以 completed=true/false 收口。
   */
  snapshot: (now?: number) => PlayEventReport | null
}

/** W-06：前端侧事件 id 单调序号（与毫秒时间戳组合保证全局唯一） */
let eventSeq = 0

/**
 * 创建播放统计器。
 *
 * @param now 默认时钟（便于测试注入固定时间）
 */
export function createSyncResumeTracker(now: number = Date.now()): SyncResumeTracker {
  let pending: PendingPlay | null = null
  /** 待认领的显式点播曲目 id（后端 track 事件按 id 匹配） */
  let explicitTrackId: string | null = null
  /** 当前曲目由 progress 事件累计的真实收听毫秒（暂停不计） */
  let listenedMs = 0
  let lastPositionMs = 0

  const resetProgress = (): void => {
    listenedMs = 0
    lastPositionMs = 0
  }

  /** W-06：稳定事件 id = 毫秒时间戳 + 单调序号 + 曲目 id（与后端格式一致） */
  const makeEventId = (trackId: string, at: number): string => {
    eventSeq += 1
    return `${at}-${eventSeq.toString(16)}-${trackId}`
  }

  /** 当前收听时长（不收口、不重置）：进度累计优先，墙钟兜底 */
  const computePlayedMs = (
    current: PendingPlay,
    completed: boolean,
    durationMs?: number,
    at: number = now,
  ): number => {
    const wallMs = Math.max(0, at - current.startedAt)
    if (completed) return durationMs ?? (listenedMs > 0 ? listenedMs : wallMs)
    return listenedMs > 0 ? listenedMs : wallMs
  }

  const flush = (
    completed: boolean,
    durationMs?: number,
    at: number = now,
  ): PlayEventReport | null => {
    const current = pending
    if (!current) return null
    pending = null
    // 优先使用播放进度累计值：墙钟差值会把暂停时间也算进去。
    // 无进度事件的场景（如测试 / 浏览器预览）继续用墙钟兜底。
    const playedMs = computePlayedMs(current, completed, durationMs, at)
    resetProgress()
    return {
      trackId: current.trackId,
      playedMs,
      completed,
      bypass: current.bypass,
      eventId: current.eventId,
    }
  }

  return {
    start(trackId: string, explicit: boolean, startedAt: number = now) {
      resetProgress()
      pending = { trackId, startedAt, bypass: explicit, eventId: makeEventId(trackId, startedAt) }
    },

    flush,

    snapshot(at: number = now): PlayEventReport | null {
      if (!pending) return null
      return {
        trackId: pending.trackId,
        playedMs: computePlayedMs(pending, false, undefined, at),
        completed: false,
        bypass: pending.bypass,
        eventId: pending.eventId,
      }
    },

    notePosition(positionMs: number, playing: boolean) {
      const diff = positionMs - lastPositionMs
      lastPositionMs = positionMs
      if (!playing || !pending || diff <= 0 || diff >= 60_000) return
      listenedMs += diff
    },

    handleTrackEvent(trackId: string, at: number = now) {
      const explicit = explicitTrackId === trackId
      if (explicit) explicitTrackId = null
      // 同一曲目的重复 track 事件（恢复 / 重新起播）不能把当前播放收口成 0ms。
      if (pending?.trackId === trackId) {
        if (explicit) pending.bypass = true
        return { explicit, closed: null }
      }
      // 收口上一首（中途切走 → 未播完）—— 事件必须返回给调用方上报，
      // 否则切歌时上一首的播放记录会永久丢失。
      const closed = flush(false, undefined, at)
      pending = {
        trackId,
        startedAt: at,
        bypass: explicit,
        eventId: makeEventId(trackId, at),
      }
      resetProgress()
      return { explicit, closed }
    },

    expectExplicit(trackId: string) {
      explicitTrackId = trackId
    },

    markExplicit(trackId: string): boolean {
      if (!pending || pending.trackId !== trackId) return false
      pending.bypass = true
      return true
    },

    clearExplicit() {
      explicitTrackId = null
    },

    peek() {
      return pending ? { ...pending } : null
    },
  }
}
