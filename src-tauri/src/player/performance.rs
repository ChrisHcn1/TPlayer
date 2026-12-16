//! 全平台性能监视器：用「音频源饥饿」近似设备欠载，驱动功能自适应降级。
//!
//! 设计约束（全平台优先）：
//! - rodio 0.19 的 Sink/OutputStream 不暴露设备级 DMA underrun 回调；
//!   自建 cpal 流能拿到，但会失去 Sink 混音/音量/变速，代价过大，故不采用。
//! - 本模块用两个**纯 cpal/rodio 之上、零平台 API**的信号判断实时性：
//!   1. `RingBridgeSource::next()` 的回调间隔：连续多次超过阈值说明音频线程供数不足；
//!   2. 解码环形缓冲的水位：持续贴近 0 说明生产者跟不上消费者。
//!   两者都在解码/播放链路上，Windows / macOS / Linux / Android 全部生效。
//!
//! 锁自由：音频回调线程只做原子 load/store，无 Mutex、无分配、无 emit。
//! 引擎线程每 ~1s 提交窗口并重算档位。当前阶段只做**观测与档位计算**，
//! 不自动改功能（后续 FIR / 可视化按档位接入）。

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// 性能档位：数值越大越好
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PerformanceTier {
    /// 持续饥饿：建议关闭所有非必要 DSP
    Critical = 0,
    /// 偶发饥饿：建议降低 FIR taps / 暂停可视化
    Low = 1,
    /// 基本平稳：标准功能可用
    Medium = 2,
    /// 充裕：全部功能可用
    High = 3,
}

impl PerformanceTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Critical => "严重卡顿",
            Self::Low => "轻度卡顿",
            Self::Medium => "标准",
            Self::High => "充裕",
        }
    }
}

// ---- 全局原子状态（音频线程写、引擎/诊断线程读）----
/// 累计饥饿次数
static STARVATION_COUNT: AtomicU64 = AtomicU64::new(0);
/// 观测窗口内饥饿次数（音频线程累加，引擎线程读取后清零）
static WINDOW_STARVATIONS: AtomicU32 = AtomicU32::new(0);
/// 连续平稳样本数（用于升档滞回；饥饿时清零）
static STABLE_STREAK: AtomicU32 = AtomicU32::new(0);
/// 上次观测时间戳（进程启动以来的毫秒，用 Instant 基准换算）
static LAST_CALL_NS: AtomicU64 = AtomicU64::new(0);
/// 观测窗口内最大回调间隔（微秒）
static MAX_CALL_GAP_US: AtomicU64 = AtomicU64::new(0);
/// 观测窗口内最小环形水位（样本数，u64::MAX=未记录）
static MIN_RING_LEVEL: AtomicU64 = AtomicU64::new(u64::MAX);
/// 当前档位（0..3）
static CURRENT_TIER: AtomicU32 = AtomicU32::new(PerformanceTier::High as u32);
/// 距上次饥饿的毫秒数（u64::MAX = 从未饥饿，由引擎线程刷新）
static LAST_STARVATION_AGO_MS: AtomicU64 = AtomicU64::new(u64::MAX);

/// 饥饿判定阈值：回调间隔超过此值视为一次供数不足。
/// 48kHz 立体声下音频回调通常每 ~2.7ms 拉一批；超过 12ms 说明线程被抢占/解码跟不上。
const STARVATION_GAP: Duration = Duration::from_millis(12);

/// 音频回调线程调用：观测一次样本拉取。
/// 无锁、无分配、无系统调用级别的 emit，仅原子操作 + Instant::now()。
#[inline]
pub fn observe_call() {
    let now_ns = now_ns();
    let prev = LAST_CALL_NS.swap(now_ns, Ordering::Relaxed);
    if prev == 0 {
        return;
    }
    let gap_us = now_ns.saturating_sub(prev) / 1_000;
    // 更新窗口最大间隔
    MAX_CALL_GAP_US.fetch_max(gap_us, Ordering::Relaxed);

    if gap_us > STARVATION_GAP.as_micros() as u64 {
        STARVATION_COUNT.fetch_add(1, Ordering::Relaxed);
        WINDOW_STARVATIONS.fetch_add(1, Ordering::Relaxed);
        STABLE_STREAK.store(0, Ordering::Relaxed);
    } else {
        STABLE_STREAK.fetch_add(1, Ordering::Relaxed);
    }
}

/// 音频回调线程调用：记录解码环形缓冲水位（样本数）。
#[inline]
pub fn observe_ring_level(level: usize) {
    MIN_RING_LEVEL.fetch_min(level as u64, Ordering::Relaxed);
}

/// 读取当前性能档位
pub fn current_tier() -> PerformanceTier {
    match CURRENT_TIER.load(Ordering::Relaxed) {
        0 => PerformanceTier::Critical,
        1 => PerformanceTier::Low,
        2 => PerformanceTier::Medium,
        _ => PerformanceTier::High,
    }
}

/// 预判档位下限：切歌时由自适应规则设置，表示「该曲目历史上需要的最低档位」。
/// 实际档位 = min(实时观测档位, 预判下限)，即宁可按经验提前降级，也不重复试错。
static PREDICTED_FLOOR: AtomicU32 = AtomicU32::new(PerformanceTier::High as u32);

/// 设置预判档位下限（数字越小越保守）。
pub fn set_predicted_floor(tier: PerformanceTier) {
    PREDICTED_FLOOR.store(tier as u32, Ordering::Relaxed);
}

/// 清除预判下限（播放结束 / 无规则时）。
pub fn clear_predicted_floor() {
    PREDICTED_FLOOR.store(PerformanceTier::High as u32, Ordering::Relaxed);
}

/// 本曲播放期间观测到的最低实时档位（引擎 tick 写，切歌结算读）
static TRACK_MIN_TIER: AtomicU32 = AtomicU32::new(PerformanceTier::High as u32);

/// 记录本曲观测档位（取更差者）
pub fn note_track_tier(tier: PerformanceTier) {
    let v = tier as u32;
    let mut cur = TRACK_MIN_TIER.load(Ordering::Relaxed);
    while v < cur {
        match TRACK_MIN_TIER.compare_exchange_weak(cur, v, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

/// 读取并重置本曲最低档位
pub fn take_track_min_tier() -> PerformanceTier {
    let v = TRACK_MIN_TIER.swap(PerformanceTier::High as u32, Ordering::Relaxed);
    tier_from_u32(v)
}

/// 有效档位：实时档位与预判下限取更保守者。
pub fn effective_tier() -> PerformanceTier {
    let live = current_tier() as u32;
    let floor = PREDICTED_FLOOR.load(Ordering::Relaxed);
    tier_from_u32(live.min(floor))
}

fn tier_from_u32(v: u32) -> PerformanceTier {
    match v {
        0 => PerformanceTier::Critical,
        1 => PerformanceTier::Low,
        2 => PerformanceTier::Medium,
        _ => PerformanceTier::High,
    }
}

/// 可视化分析器是否允许运行：Low/Critical 档自动暂停 FFT，
/// 避免弱 CPU（车机）上每样本 FFT / 跨语言事件洪泛加剧欠载。
/// 与用户开关、前后台挂起是 AND 关系，互不覆盖。
#[inline]
pub fn visualizer_allowed() -> bool {
    !matches!(effective_tier(), PerformanceTier::Low | PerformanceTier::Critical)
}

/// 交叉馈送是否允许运行：Critical 档旁通（FFT/交叉馈送都停），
/// Low 档保留（交叉馈送仅 ~10 ops/sample，比 FFT 轻得多）。
#[inline]
pub fn crossfeed_allowed() -> bool {
    effective_tier() != PerformanceTier::Critical
}

/// 当前档位下被自动旁通的功能列表（供前端提示用户，避免"功能突然失效却不知原因"）。
pub fn bypassed_features() -> Vec<&'static str> {
    let mut out = Vec::new();
    match effective_tier() {
        PerformanceTier::Critical => {
            out.push("visualizer");
            out.push("crossfeed");
        }
        PerformanceTier::Low => {
            out.push("visualizer");
        }
        _ => {}
    }
    out
}

/// 读取累计饥饿次数
pub fn starvation_count() -> u64 {
    STARVATION_COUNT.load(Ordering::Relaxed)
}

/// 读取距上次饥饿的毫秒数（u64::MAX = 从未饥饿）
pub fn last_starvation_ago_ms() -> u64 {
    LAST_STARVATION_AGO_MS.load(Ordering::Relaxed)
}

/// 音频回调最近一次拉取样本距今的毫秒数；进程内从未观测到回调时返回 `None`。
///
/// 只用于「输出流是否还活着」的健康判定：Android 上所有播放链都经
/// `RingBridgeSource`，其 `next()` 在音频回调线程按样本被调用并刷新
/// `LAST_CALL_NS`。该值持续增长说明音频回调已停摆（Oboe/AAudio 流断开后
/// cpal 不会重建，表现为进度照走但彻底无声）。
pub fn audio_call_age_ms() -> Option<u64> {
    let last = LAST_CALL_NS.load(Ordering::Relaxed);
    if last == 0 {
        return None;
    }
    Some(now_ns().saturating_sub(last) / 1_000_000)
}

/// 读取窗口内最大回调间隔（微秒）
pub fn max_call_gap_us() -> u64 {
    MAX_CALL_GAP_US.load(Ordering::Relaxed)
}

/// 读取窗口内最低水位（样本数；u64::MAX = 未记录）
pub fn min_ring_level() -> u64 {
    MIN_RING_LEVEL.load(Ordering::Relaxed)
}

/// 引擎线程每 ~1s 调用：重算档位、刷新"距上次饥饿"、清零窗口计数。
/// 返回新档位（供事件推送 / 功能自适应使用）。
pub fn commit_window(elapsed: Duration) -> PerformanceTier {
    let window_starvations = WINDOW_STARVATIONS.swap(0, Ordering::Relaxed);
    let stable = STABLE_STREAK.load(Ordering::Relaxed);

    // 本窗口有饥饿 → 距上次饥饿 = 0；否则累加窗口时长
    if window_starvations > 0 {
        LAST_STARVATION_AGO_MS.store(0, Ordering::Relaxed);
    } else {
        let prev = LAST_STARVATION_AGO_MS.load(Ordering::Relaxed);
        if prev != u64::MAX {
            LAST_STARVATION_AGO_MS.store(
                prev.saturating_add(elapsed.as_millis() as u64),
                Ordering::Relaxed,
            );
        }
    }

    let min_level = MIN_RING_LEVEL.load(Ordering::Relaxed);
    let new = if window_starvations >= 10 {
        PerformanceTier::Critical
    } else if window_starvations >= 3 || min_level < 512 {
        PerformanceTier::Low
    } else if window_starvations == 0 && stable > 1000 {
        PerformanceTier::High
    } else {
        PerformanceTier::Medium
    };
    CURRENT_TIER.store(new as u32, Ordering::Relaxed);

    // 重置窗口观测值（累计 STARVATION_COUNT 不清零）
    MAX_CALL_GAP_US.store(0, Ordering::Relaxed);
    MIN_RING_LEVEL.store(u64::MAX, Ordering::Relaxed);
    new
}

/// 重置统计（诊断对照 / 测试用）
pub fn reset() {
    STARVATION_COUNT.store(0, Ordering::Relaxed);
    WINDOW_STARVATIONS.store(0, Ordering::Relaxed);
    STABLE_STREAK.store(0, Ordering::Relaxed);
    LAST_CALL_NS.store(0, Ordering::Relaxed);
    MAX_CALL_GAP_US.store(0, Ordering::Relaxed);
    MIN_RING_LEVEL.store(u64::MAX, Ordering::Relaxed);
    LAST_STARVATION_AGO_MS.store(u64::MAX, Ordering::Relaxed);
    CURRENT_TIER.store(PerformanceTier::High as u32, Ordering::Relaxed);
}

#[inline]
fn now_ns() -> u64 {
    // 用 Instant 相对进程启动的单调时钟；不同平台均单调（全平台一致）
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(Instant::now);
    start.elapsed().as_nanos() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_strings_are_stable() {
        assert_eq!(PerformanceTier::Critical.as_str(), "critical");
        assert_eq!(PerformanceTier::High.as_str(), "high");
        assert_eq!(PerformanceTier::Medium.label(), "标准");
    }

    #[test]
    fn visualizer_disabled_only_at_low_tiers() {
        reset();
        assert!(visualizer_allowed(), "High tier should allow FFT");
        CURRENT_TIER.store(PerformanceTier::Medium as u32, Ordering::Relaxed);
        assert!(visualizer_allowed(), "Medium tier should allow FFT");
        CURRENT_TIER.store(PerformanceTier::Low as u32, Ordering::Relaxed);
        assert!(!visualizer_allowed(), "Low tier must suspend FFT");
        CURRENT_TIER.store(PerformanceTier::Critical as u32, Ordering::Relaxed);
        assert!(!visualizer_allowed(), "Critical tier must suspend FFT");
        reset();
    }

    #[test]
    fn commit_window_computes_tier_from_starvations() {
        reset();
        // 无饥饿 + 足够平稳样本 → High
        STABLE_STREAK.store(2000, Ordering::Relaxed);
        let tier = commit_window(Duration::from_secs(1));
        assert_eq!(tier, PerformanceTier::High);

        // 大量饥饿 → Critical
        WINDOW_STARVATIONS.store(12, Ordering::Relaxed);
        let tier = commit_window(Duration::from_secs(1));
        assert_eq!(tier, PerformanceTier::Critical);
        assert_eq!(starvation_count(), 0);

        reset();
        assert_eq!(current_tier(), PerformanceTier::High);
    }
}
