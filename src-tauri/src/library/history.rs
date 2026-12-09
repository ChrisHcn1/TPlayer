//! 实验室·无网同步续播：播放事件日志与冷却判定
//!
//! ## 与既有表的关系
//!
//! - `recent`（`library/store.rs`）：最近播放**列表**，每曲仅存最后一次、上限 200 条，
//!   用途是"最近听过什么"的展示，**不参与任何播放决策**。
//! - 本模块的 `play_events`：**append-only 事件流**，记录每一次播放的完整信息
//!   （上下文、收听时长、是否自然播完、是否用户显式点播），是冷却判定的唯一数据源。
//!
//! ## 冷却的语义：延后，而非排除
//!
//! 随机播放的核心语义（已由用户确认）：**一轮 = 每首曲目恰好播一次 → 重新洗牌 →
//! 下一轮 → 无限循环**。因此冷却**绝不能**把曲目从一轮中剔除（那会破坏"一轮播满"），
//! 而是把刚听过的曲目**延后**到本轮靠后。详见 `player::shuffle`。
//!
//! ## 作用域：上下文隔离
//!
//! 冷却事件按 `context_key` 隔离 —— 切歌单即失效。这是用户的明确决策。
//!
//! ## 纯函数优先
//!
//! 冷却判定与自适应天数均为**纯函数**（不碰 IO），便于单测；
//! IO 部分（读写 `play_events`）集中在 `LibraryStore` 的对应方法中。

use std::collections::HashMap;

/// 冷却作用域
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CooldownScope {
    /// 上下文隔离（默认）：只在同一播放上下文内冷却，切歌单即失效
    Context,
    /// 全局冷却：任何上下文都算
    Global,
}

impl CooldownScope {
    /// 从持久化值解析（未知值回落为 `Context`）
    pub fn parse(value: &str) -> Self {
        match value {
            "global" => CooldownScope::Global,
            _ => CooldownScope::Context,
        }
    }

    /// 序列化为持久化值
    pub fn as_str(self) -> &'static str {
        match self {
            CooldownScope::Context => "context",
            CooldownScope::Global => "global",
        }
    }
}

/// 冷却策略
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CooldownPolicy {
    /// 是否启用自适应冷却（按曲库规模计算天数）
    pub adaptive: bool,
    /// 自适应关闭时使用的固定冷却天数
    pub fixed_days: u32,
    /// 冷却作用域
    pub scope: CooldownScope,
    /// 判定"有效播完"的最小收听时长（毫秒）：低于此值视为误触即走
    pub min_played_ms: u64,
}

impl Default for CooldownPolicy {
    fn default() -> Self {
        Self {
            adaptive: true,
            fixed_days: 30,
            scope: CooldownScope::Context,
            min_played_ms: 30_000,
        }
    }
}

/// 冷却天数下界（1 天）
pub const MIN_COOLDOWN_DAYS: u32 = 1;
/// 冷却天数上界（365 天）
pub const MAX_COOLDOWN_DAYS: u32 = 365;
/// 自适应关闭时使用的固定冷却天数
pub const DEFAULT_FIXED_DAYS: u32 = 30;

/// 一条播放事件（已从库中读出的最小必要字段）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayEvent {
    /// 曲目 ID（本地曲库主键）
    pub track_id: String,
    /// 播放上下文标识
    pub context_key: String,
    /// 结束时刻（Unix 毫秒）；`None` 表示事件未收口（播放中或进程崩溃残留）
    pub ended_at: Option<i64>,
    /// 实际收听时长（毫秒）
    pub played_ms: u64,
    /// 是否自然播完
    pub completed: bool,
    /// 是否用户显式点播（显式意图优先，不抑制自动选曲）
    pub bypass: bool,
}

impl PlayEvent {
    /// 该事件是否构成"有效播完"（参与冷却）
    ///
    /// 三个条件缺一不可：
    /// - 自然播完（`completed`）—— 切歌/停止不算；
    /// - 收听时长达标 —— 误触即走不算；
    /// - 非用户显式点播 —— 显式点播虽记录，但不抑制自动选曲。
    pub fn is_effective(&self, min_played_ms: u64) -> bool {
        self.completed && !self.bypass && self.played_ms >= min_played_ms
    }
}

/// 计算实际生效的冷却天数（纯函数）。
///
/// **自适应模式**（`policy.adaptive == true`）：冷却期 = "按当前收听速度，
/// 一轮听完这个上下文需要多少天"。这样冷却期的量纲与曲库规模匹配 ——
/// 3 首迷你歌单冷却 1 天，5000 首大库可能冷却上百天。
///
/// 固定天数与自适应结果都会被 clamp 到 `[MIN_COOLDOWN_DAYS, MAX_COOLDOWN_DAYS]`。
///
/// 参数：
/// - `context_track_count`：当前上下文的曲目数 `n`
/// - `daily_completed_rate`：近 30 天平均每天"有效播完"的曲目数 `r`
pub fn effective_cooldown_days(
    policy: &CooldownPolicy,
    context_track_count: usize,
    daily_completed_rate: f64,
) -> u32 {
    let days = if policy.adaptive {
        if daily_completed_rate <= 0.0 {
            // 无历史数据：退回固定值（此时也没有任何事件，不会有实际影响）
            policy.fixed_days
        } else if context_track_count == 0 {
            MIN_COOLDOWN_DAYS
        } else {
            // 一轮听完整个上下文需要的天数
            let cycle = (context_track_count as f64 / daily_completed_rate).ceil();
            if cycle < MIN_COOLDOWN_DAYS as f64 {
                MIN_COOLDOWN_DAYS
            } else if cycle > MAX_COOLDOWN_DAYS as f64 {
                MAX_COOLDOWN_DAYS
            } else {
                cycle as u32
            }
        }
    } else {
        policy.fixed_days
    };
    days.clamp(MIN_COOLDOWN_DAYS, MAX_COOLDOWN_DAYS)
}

/// 判断某曲目当前是否处于冷却中（纯函数）。
///
/// 存在一条事件 `e` 满足以下全部条件即判定为冷却中：
/// - `e.track_id == track_id`
/// - `e.is_effective(min_played_ms)`（自然播完 + 时长达标 + 非显式点播）
/// - 作用域允许：`Context` 模式要求 `e.context_key == context_key`；`Global` 模式不限
/// - `now - e.ended_at <= cooldown_days * 86_400_000`（毫秒）
pub fn is_in_cooldown(
    events: &[PlayEvent],
    track_id: &str,
    context_key: &str,
    now_ms: i64,
    cooldown_days: u32,
    scope: CooldownScope,
    min_played_ms: u64,
) -> bool {
    let window_ms = cooldown_days as i64 * 86_400_000;
    events.iter().any(|e| {
        if e.track_id != track_id || !e.is_effective(min_played_ms) {
            return false;
        }
        if scope == CooldownScope::Context && e.context_key != context_key {
            return false;
        }
        match e.ended_at {
            // 未收口的事件不参与冷却判定
            None => false,
            Some(ended_at) => {
                let age = now_ms - ended_at;
                // 未来时间戳（时钟回拨）也视为冷却中，避免异常数据导致漏判：
                // age 为负时同样落在"最近播放"窗口内。
                age <= window_ms
            }
        }
    })
}

/// 统计近 N 天内"有效播完"的曲目数，返回每日均值。
///
/// `events` 只需包含本上下文的有效事件（调用方负责过滤）。
pub fn daily_completed_rate(events: &[PlayEvent], min_played_ms: u64, window_days: i64) -> f64 {
    if window_days <= 0 {
        return 0.0;
    }
    let count = events
        .iter()
        .filter(|e| e.is_effective(min_played_ms))
        .count();
    count as f64 / window_days as f64
}

/// 聚合每个曲目在冷却集内的"最近有效播完时刻"。
///
/// 返回 `track_id → 最近一次有效播完的 Unix 毫秒时间戳`。
/// 用于构建延后排列时判定哪些曲目处于冷却中。
pub fn collect_cooldown_marks(
    events: &[PlayEvent],
    context_key: &str,
    now_ms: i64,
    cooldown_days: u32,
    scope: CooldownScope,
    min_played_ms: u64,
) -> HashMap<String, i64> {
    let window_ms = cooldown_days as i64 * 86_400_000;
    let mut marks: HashMap<String, i64> = HashMap::new();
    for e in events {
        if !e.is_effective(min_played_ms) {
            continue;
        }
        if scope == CooldownScope::Context && e.context_key != context_key {
            continue;
        }
        let Some(ended_at) = e.ended_at else {
            continue;
        };
        let age = now_ms - ended_at;
        // 与 is_in_cooldown 保持一致：未来时间戳（时钟回拨）同样计入冷却集
        if age > window_ms {
            continue;
        }
        let entry = marks.entry(e.track_id.clone()).or_insert(ended_at);
        if ended_at > *entry {
            *entry = ended_at;
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(
        track: &str,
        ctx: &str,
        ended_at: Option<i64>,
        played_ms: u64,
        completed: bool,
        bypass: bool,
    ) -> PlayEvent {
        PlayEvent {
            track_id: track.into(),
            context_key: ctx.into(),
            ended_at,
            played_ms,
            completed,
            bypass,
        }
    }

    const DAY: i64 = 86_400_000;
    const NOW: i64 = 100 * DAY;

    // ——— 冷却判定 ———

    #[test]
    fn recent_completed_play_is_in_cooldown() {
        let events = vec![ev(
            "t1",
            "playlist:a",
            Some(NOW - DAY),
            200_000,
            true,
            false,
        )];
        assert!(is_in_cooldown(
            &events,
            "t1",
            "playlist:a",
            NOW,
            30,
            CooldownScope::Context,
            30_000
        ));
    }

    #[test]
    fn expired_cooldown_is_not_in_cooldown() {
        let events = vec![ev(
            "t1",
            "playlist:a",
            Some(NOW - 31 * DAY),
            200_000,
            true,
            false,
        )];
        assert!(!is_in_cooldown(
            &events,
            "t1",
            "playlist:a",
            NOW,
            30,
            CooldownScope::Context,
            30_000
        ));
    }

    #[test]
    fn different_context_is_not_cooled_in_context_scope() {
        let events = vec![ev(
            "t1",
            "playlist:a",
            Some(NOW - DAY),
            200_000,
            true,
            false,
        )];
        // 切到 playlist:b → 原上下文的冷却不生效
        assert!(!is_in_cooldown(
            &events,
            "t1",
            "playlist:b",
            NOW,
            30,
            CooldownScope::Context,
            30_000
        ));
        // 全局作用域下则生效
        assert!(is_in_cooldown(
            &events,
            "t1",
            "playlist:b",
            NOW,
            30,
            CooldownScope::Global,
            30_000
        ));
    }

    #[test]
    fn explicit_bypass_does_not_cool() {
        let events = vec![ev("t1", "playlist:a", Some(NOW - DAY), 200_000, true, true)];
        assert!(!is_in_cooldown(
            &events,
            "t1",
            "playlist:a",
            NOW,
            30,
            CooldownScope::Context,
            30_000
        ));
    }

    #[test]
    fn incomplete_play_does_not_cool() {
        // 切歌导致未播完
        let events = vec![ev(
            "t1",
            "playlist:a",
            Some(NOW - DAY),
            200_000,
            false,
            false,
        )];
        assert!(!is_in_cooldown(
            &events,
            "t1",
            "playlist:a",
            NOW,
            30,
            CooldownScope::Context,
            30_000
        ));
    }

    #[test]
    fn too_short_play_does_not_cool() {
        // 误触即走
        let events = vec![ev("t1", "playlist:a", Some(NOW - DAY), 5_000, true, false)];
        assert!(!is_in_cooldown(
            &events,
            "t1",
            "playlist:a",
            NOW,
            30,
            CooldownScope::Context,
            30_000
        ));
    }

    #[test]
    fn unclosed_event_does_not_cool() {
        let events = vec![ev("t1", "playlist:a", None, 200_000, true, false)];
        assert!(!is_in_cooldown(
            &events,
            "t1",
            "playlist:a",
            NOW,
            30,
            CooldownScope::Context,
            30_000
        ));
    }

    #[test]
    fn other_track_is_not_cooled() {
        let events = vec![ev(
            "t1",
            "playlist:a",
            Some(NOW - DAY),
            200_000,
            true,
            false,
        )];
        assert!(!is_in_cooldown(
            &events,
            "t2",
            "playlist:a",
            NOW,
            30,
            CooldownScope::Context,
            30_000
        ));
    }

    #[test]
    fn future_timestamp_counts_as_cooled() {
        // 时钟回拨产生的未来时间戳：宁可冷却也不漏判
        let events = vec![ev(
            "t1",
            "playlist:a",
            Some(NOW + DAY),
            200_000,
            true,
            false,
        )];
        assert!(is_in_cooldown(
            &events,
            "t1",
            "playlist:a",
            NOW,
            30,
            CooldownScope::Context,
            30_000
        ));
    }

    // ——— 自适应冷却天数 ———

    #[test]
    fn adaptive_uses_cycle_days() {
        let policy = CooldownPolicy {
            adaptive: true,
            ..Default::default()
        };
        // 500 首、日听 20 首 → 一轮 25 天
        assert_eq!(effective_cooldown_days(&policy, 500, 20.0), 25);
        // 5000 首、日听 50 首 → 一轮 100 天
        assert_eq!(effective_cooldown_days(&policy, 5000, 50.0), 100);
    }

    #[test]
    fn adaptive_tiny_context_is_one_day() {
        let policy = CooldownPolicy {
            adaptive: true,
            ..Default::default()
        };
        // 3 首、日听 2 首 → 1.5 天 → 取 2
        assert_eq!(effective_cooldown_days(&policy, 3, 2.0), 2);
        // 3 首、日听 10 首 → 1 天以内 → 1
        assert_eq!(effective_cooldown_days(&policy, 3, 10.0), 1);
    }

    #[test]
    fn adaptive_clamped_to_max() {
        let policy = CooldownPolicy {
            adaptive: true,
            ..Default::default()
        };
        // 5000 首、日听 1 首 → 5000 天 → 截到 365
        assert_eq!(
            effective_cooldown_days(&policy, 5000, 1.0),
            MAX_COOLDOWN_DAYS
        );
    }

    #[test]
    fn adaptive_without_history_falls_back_to_fixed() {
        let policy = CooldownPolicy {
            adaptive: true,
            fixed_days: 30,
            ..Default::default()
        };
        assert_eq!(effective_cooldown_days(&policy, 500, 0.0), 30);
    }

    #[test]
    fn disabled_adaptive_uses_fixed_days() {
        let policy = CooldownPolicy {
            adaptive: false,
            fixed_days: 7,
            ..Default::default()
        };
        assert_eq!(effective_cooldown_days(&policy, 5000, 50.0), 7);
    }

    #[test]
    fn fixed_days_clamped() {
        let policy = CooldownPolicy {
            adaptive: false,
            fixed_days: 0,
            ..Default::default()
        };
        assert_eq!(effective_cooldown_days(&policy, 10, 1.0), MIN_COOLDOWN_DAYS);
        let policy = CooldownPolicy {
            adaptive: false,
            fixed_days: 9999,
            ..Default::default()
        };
        assert_eq!(effective_cooldown_days(&policy, 10, 1.0), MAX_COOLDOWN_DAYS);
    }

    // ——— 每日播放速率 ———

    #[test]
    fn daily_rate_counts_only_effective_plays() {
        let events = vec![
            ev("t1", "c", Some(NOW), 200_000, true, false),
            ev("t2", "c", Some(NOW), 200_000, true, false),
            ev("t3", "c", Some(NOW), 1_000, true, false), // 太短
            ev("t4", "c", Some(NOW), 200_000, false, false), // 未播完
            ev("t5", "c", Some(NOW), 200_000, true, true), // 显式点播
        ];
        let rate = daily_completed_rate(&events, 30_000, 30);
        assert!((rate - 2.0 / 30.0).abs() < 1e-9);
    }

    // ——— 冷却集聚合 ———

    #[test]
    fn collect_marks_keeps_latest_played_at() {
        let events = vec![
            ev("t1", "c", Some(NOW - 2 * DAY), 200_000, true, false),
            ev("t1", "c", Some(NOW - DAY), 200_000, true, false),
        ];
        let marks = collect_cooldown_marks(&events, "c", NOW, 30, CooldownScope::Context, 30_000);
        assert_eq!(marks.get("t1"), Some(&(NOW - DAY)));
    }

    #[test]
    fn collect_marks_respects_scope_and_window() {
        let events = vec![
            // 其它上下文 → 上下文模式下不计入
            ev("t1", "other", Some(NOW - DAY), 200_000, true, false),
            // 过期 → 不计入
            ev("t2", "c", Some(NOW - 40 * DAY), 200_000, true, false),
        ];
        let marks = collect_cooldown_marks(&events, "c", NOW, 30, CooldownScope::Context, 30_000);
        assert!(marks.is_empty());

        let marks_global =
            collect_cooldown_marks(&events, "c", NOW, 30, CooldownScope::Global, 30_000);
        assert_eq!(marks_global.get("t1"), Some(&(NOW - DAY)));
        assert!(!marks_global.contains_key("t2"));
    }

    // ——— 作用域序列化 ———

    #[test]
    fn scope_roundtrip() {
        assert_eq!(CooldownScope::parse("global"), CooldownScope::Global);
        assert_eq!(CooldownScope::parse("context"), CooldownScope::Context);
        // 未知值回落为 Context（更安全的一侧）
        assert_eq!(CooldownScope::parse("bogus"), CooldownScope::Context);
        assert_eq!(CooldownScope::Global.as_str(), "global");
        assert_eq!(CooldownScope::Context.as_str(), "context");
    }
}
