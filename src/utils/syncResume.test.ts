/**
 * 实验室·无网同步续播：播放统计状态机单测。
 *
 * 覆盖三类行为：
 *  1. 基础语义：自然播完 → completed=true；中途切走 → completed=false；
 *     bypass 事件记录但不参与冷却。
 *  2. **竞态**：后端 `track` 事件与前端 `await` 返回无顺序保证 ——
 *     两种顺序下，用户显式点播的那首都必须带 bypass，
 *     而**上一首**（自动选中）绝不能被误标为 bypass。
 *  3. 边界：无待统计播放时收口返回 null；起播失败撤销显式意图。
 */
import { describe, expect, it } from 'vitest'

import { createSyncResumeTracker } from './syncResume'

describe('createSyncResumeTracker', () => {
  it('自然播完 → completed=true，收听时长取曲目时长', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.start('t1', false, 1000)
    const report = tracker.flush(true, 200_000, 201_000)
    expect(report).toEqual({
      trackId: 't1',
      playedMs: 200_000,
      completed: true,
      bypass: false,
      eventId: expect.stringMatching(/^1000-[0-9a-f]+-t1$/),
    })
  })

  it('中途切走 → completed=false，收听时长取实际已播时长', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.start('t1', false, 1000)
    const report = tracker.flush(false, undefined, 45_000)
    expect(report).toEqual({
      trackId: 't1',
      playedMs: 44_000,
      completed: false,
      bypass: false,
      eventId: expect.stringMatching(/^1000-[0-9a-f]+-t1$/),
    })
  })

  it('无待统计播放时收口返回 null（不产生空事件）', () => {
    const tracker = createSyncResumeTracker(1000)
    expect(tracker.flush(true, 200_000, 2000)).toBeNull()
  })

  it('收口后 pending 清空，不会重复上报', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.start('t1', false, 1000)
    expect(tracker.flush(true, 1000, 2000)).not.toBeNull()
    expect(tracker.flush(true, 1000, 3000)).toBeNull()
    expect(tracker.peek()).toBeNull()
  })

  it('显式点播 → bypass=true', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.start('t1', true, 1000)
    expect(tracker.flush(true, 200_000, 201_000)?.bypass).toBe(true)
  })

  // ——— 竞态：事件与 await 的两种到达顺序 ———

  it('竞态 A：track 事件先到、await 后返回 → 显式那首带 bypass', () => {
    const tracker = createSyncResumeTracker(1000)
    // 用户点播 t2：先登记显式意图
    tracker.expectExplicit('t2')
    // 后端事件先到
    const { explicit } = tracker.handleTrackEvent('t2', 2000)
    expect(explicit).toBe(true)
    // await 随后返回，补标记（pending 已指向 t2）
    expect(tracker.markExplicit('t2')).toBe(true)
    expect(tracker.flush(true, 200_000, 202_000)?.bypass).toBe(true)
  })

  it('竞态 B：await 先返回、track 事件后到 → 显式那首带 bypass', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.expectExplicit('t2')
    // await 先返回：此时 pending 还是上一首 t1，标记必须失败（否则误标 t1）
    expect(tracker.markExplicit('t2')).toBe(false)
    // 后端事件后到：按 id 认领
    const { explicit } = tracker.handleTrackEvent('t2', 2000)
    expect(explicit).toBe(true)
    expect(tracker.flush(true, 200_000, 202_000)?.bypass).toBe(true)
  })

  it('竞态 B：上一首（自动选中）绝不能被误标为 bypass', () => {
    const tracker = createSyncResumeTracker(1000)
    // t1 是自动连播选中的
    tracker.handleTrackEvent('t1', 1000)
    // 用户点播 t2
    tracker.expectExplicit('t2')
    // await 先返回 → 标记必须被拒绝（pending 是 t1，不是 t2）
    expect(tracker.markExplicit('t2')).toBe(false)
    expect(tracker.peek()?.bypass).toBe(false)
    // t2 的事件到达 → 认领
    tracker.handleTrackEvent('t2', 2000)
    expect(tracker.peek()?.bypass).toBe(true)
  })

  it('自动连播的 track 事件不带 bypass', () => {
    const tracker = createSyncResumeTracker(1000)
    expect(tracker.handleTrackEvent('t1', 1000).explicit).toBe(false)
    expect(tracker.flush(true, 200_000, 201_000)?.bypass).toBe(false)
  })

  it('track 事件收口上一首并返回该事件（切歌时不会丢失播放记录）', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.start('t1', false, 1000)
    // 新曲目开始 → 上一首被收口（中途切走 → 未播完）
    const { closed } = tracker.handleTrackEvent('t2', 30_000)
    expect(closed).toEqual({
      trackId: 't1',
      playedMs: 29_000,
      completed: false,
      bypass: false,
      eventId: expect.stringMatching(/^1000-[0-9a-f]+-t1$/),
    })
    // pending 已切换到 t2
    expect(tracker.peek()?.trackId).toBe('t2')
  })

  it('W-06：snapshot 不收口，定时落盘与最终收口复用同一 event_id', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.start('t1', false, 1000)
    const first = tracker.snapshot(2000)
    const second = tracker.snapshot(3000)
    expect(first).not.toBeNull()
    // 同一次播放的周期落盘必须命中同一行（幂等更新，不产生多余事件）
    expect(second?.eventId).toBe(first!.eventId)
    // 未收口：pending 仍在、时长随时间增长
    expect(tracker.peek()).not.toBeNull()
    expect(second!.playedMs).toBeGreaterThan(first!.playedMs)
    // 最终收口复用同一 id；收口后 snapshot 返回 null
    const final = tracker.flush(false, undefined, 4000)
    expect(final?.eventId).toBe(first!.eventId)
    expect(final?.playedMs).toBe(3_000)
    expect(tracker.snapshot()).toBeNull()
  })

  it('首曲开始时没有上一首可收口（closed 为 null）', () => {
    const tracker = createSyncResumeTracker(1000)
    const { closed } = tracker.handleTrackEvent('t1', 1000)
    expect(closed).toBeNull()
  })

  it('起播失败撤销显式意图 → 下一首不被误标 bypass', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.expectExplicit('t2')
    tracker.clearExplicit()
    expect(tracker.handleTrackEvent('t3', 2000).explicit).toBe(false)
    expect(tracker.peek()?.bypass).toBe(false)
  })

  it('显式意图只被认领一次（不会泄漏到下一首）', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.expectExplicit('t2')
    expect(tracker.handleTrackEvent('t2', 2000).explicit).toBe(true)
    // 后续曲目不再继承显式意图
    expect(tracker.handleTrackEvent('t3', 3000).explicit).toBe(false)
    expect(tracker.peek()?.bypass).toBe(false)
  })

  it('peek 返回副本，外部修改不影响内部状态', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.start('t1', false, 1000)
    const snapshot = tracker.peek()!
    snapshot.bypass = true
    expect(tracker.peek()?.bypass).toBe(false)
  })

  it('中途切走按真实进度计时长（暂停不计入墙钟）', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.start('t1', false, 1000)
    tracker.notePosition(12_000, true)
    tracker.notePosition(12_000, false) // 暂停期间进度不变
    const report = tracker.flush(false, undefined, 600_000)
    expect(report?.playedMs).toBe(12_000)
  })

  it('同一曲目的重复 track 事件不生成 0ms 记录', () => {
    const tracker = createSyncResumeTracker(1000)
    tracker.start('t1', false, 1000)
    const { closed } = tracker.handleTrackEvent('t1', 1001)
    expect(closed).toBeNull()
    expect(tracker.peek()?.trackId).toBe('t1')
  })
})
