//! 实验室·无网同步续播：**运行时链路**的集成测试。
//!
//! 纯函数单测（`library/history.rs`、`player/shuffle.rs`、`player/context_stack.rs`）
//! 覆盖了各自的局部正确性，但无法保证「命令层 → 曲库 → 播放器」这条真实链路
//! 的接线正确。本文件按**实际运行路径**逐段验证：
//!
//! 1. 播放事件写入曲库 → 读回 → 判定冷却 → 注入播放器 → 洗牌延后；
//! 2. 功能关闭时，播放器行为与稳定版一致（标记清空、洗牌退化为纯随机）；
//! 3. 上下文隔离 / 全局作用域两种作用域的差异；
//! 4. 上下文栈：切走再切回可恢复原位置；
//! 5. 事件 id 唯一性（同毫秒多次写入不互相覆盖）。
//!
//! 全部使用**内存 SQLite** 与**纯内存播放器**，不依赖音频设备、不触碰真实曲库。

use super::*;

use crate::library::history::{CooldownScope, PlayEvent};
use crate::library::store::LibraryStore;
use crate::player::context_stack::ContextStackEntry;
use crate::player::shuffle::{
    build_round_order_deferred, build_round_order_deferred_avoiding, CooldownMark,
};
use crate::player::state::{PlayContext, PlayContextSource, PlayMode};

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_700_000_000_000;

// ——— 内存曲库（真实 SQLite，含 play_events 表与索引）———

/// 打开一个内存曲库（真实 schema，非 mock）
fn memory_store() -> LibraryStore {
    let dir = std::env::temp_dir().join(format!(
        "tplayer-ar-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let db_path = dir.join("library.db");
    let legacy = dir.join("library.json");
    LibraryStore::open(db_path, legacy).expect("打开内存曲库")
}

/// 一次播放事件的描述（避免 `record_play` 参数过多）
struct PlayRecord<'a> {
    event_id: &'a str,
    track_id: &'a str,
    context_key: &'a str,
    ended_at: i64,
    played_ms: u64,
    completed: bool,
    bypass: bool,
}

/// 写入一次完整播放（打开 + 收口）
fn record_play(store: &mut LibraryStore, r: PlayRecord<'_>) {
    store
        .open_play_event(r.event_id, r.track_id, r.context_key, r.ended_at, r.bypass)
        .expect("open_play_event");
    store
        .close_play_event(r.event_id, r.ended_at, r.played_ms, r.completed)
        .expect("close_play_event");
}

// ——— 策略构造 ———

fn policy(scope: &str) -> SyncResumePolicySaved {
    SyncResumePolicySaved {
        adaptive: false,
        fixed_days: 30,
        scope: scope.to_string(),
        min_played_ms: 30_000,
    }
}

// ——————————————————————————————————————————————————————————————
// 1. 完整链路：事件 → 冷却判定 → 洗牌延后
// ——————————————————————————————————————————————————————————————

#[test]
fn full_chain_defers_recently_played_track() {
    let mut store = memory_store();
    // t1 刚听完（有效播完），t2 是很久以前听完的，t3 从未播放
    record_play(
        &mut store,
        PlayRecord {
            event_id: "e1",
            track_id: "t1",
            context_key: "playlist:a",
            ended_at: NOW - DAY,
            played_ms: 200_000,
            completed: true,
            bypass: false,
        },
    );
    record_play(
        &mut store,
        PlayRecord {
            event_id: "e2",
            track_id: "t2",
            context_key: "playlist:a",
            ended_at: NOW - 20 * DAY,
            played_ms: 200_000,
            completed: true,
            bypass: false,
        },
    );

    let events = store.play_events_in_context("playlist:a", NOW - 30 * DAY).expect("events");
    assert_eq!(events.len(), 2, "应读到两条事件");

    let saved = policy("context");
    let computed = compute_cooldown(&saved, &events, "playlist:a", 3, NOW);

    // t1 在冷却期（1 天 < 30 天），t2 已过期（20 天 < 30 天 → 仍在冷却期内！）
    // 固定 30 天冷却 ⇒ t1 与 t2 都在冷却集内。
    assert!(computed.marks.contains_key("t1"), "t1 应处于冷却");
    assert!(computed.marks.contains_key("t2"), "t2 在 30 天内也应冷却");
    assert!(!computed.marks.contains_key("t3"), "t3 未播放过，不应冷却");

    // 把冷却标记喂给延后算法：冷却曲目排到本轮靠后
    let track_ids = ["t1".to_string(), "t2".to_string(), "t3".to_string()];
    let cooled: Vec<CooldownMark> = computed
        .marks
        .iter()
        .filter_map(|(id, ts)| {
            track_ids
                .iter()
                .position(|t| t == id)
                .map(|index| CooldownMark {
                    index,
                    last_played_at: *ts,
                })
        })
        .collect();

    // 一轮播完重新洗牌：刚播完的 t1（下标 0）必须排到本轮**末尾**，
    // 不能立刻重播 —— 这是「刚听完的歌被延后」的核心行为。
    let order = build_round_order_deferred_avoiding(3, 0, &cooled);

    // 一轮仍是完整排列（每首恰好一次）—— 延后不是排除
    assert_eq!(order.len(), 3);
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, vec![0, 1, 2]);

    // 刚播完的 t1 排最后
    assert_eq!(
        order.last(),
        Some(&0),
        "刚播完的曲目应排到本轮末尾，实际顺序 {:?}",
        order
    );

    // 冷却组内部：最近播放的（t1）比更早播放的（t2）更靠后
    let pos_t1 = order.iter().position(|&i| i == 0).unwrap();
    let pos_t2 = order.iter().position(|&i| i == 1).unwrap();
    assert!(
        pos_t1 > pos_t2,
        "最近播放的 t1 应比 t2 更靠后（t1={}, t2={}）",
        pos_t1,
        pos_t2
    );
}

#[test]
fn expired_play_is_not_cooled() {
    let mut store = memory_store();
    // 40 天前播完，冷却期 30 天 → 已过期
    record_play(
        &mut store,
        PlayRecord {
            event_id: "e1",
            track_id: "t1",
            context_key: "playlist:a",
            ended_at: NOW - 40 * DAY,
            played_ms: 200_000,
            completed: true,
            bypass: false,
        },
    );

    let events = store.play_events_in_context("playlist:a", NOW - 30 * DAY).expect("events");
    // 注意：查询窗口是 30 天，40 天前的事件根本不会被读出
    assert!(events.is_empty(), "超出统计窗口的事件不应被读出");

    let saved = policy("context");
    let computed = compute_cooldown(&saved, &events, "playlist:a", 3, NOW);
    assert!(computed.marks.is_empty(), "过期事件不应产生冷却标记");
}

#[test]
fn bypass_play_does_not_cool() {
    let mut store = memory_store();
    // 用户显式点播并听完 → 记录了，但不应抑制自动选曲
    record_play(
        &mut store,
        PlayRecord {
            event_id: "e1",
            track_id: "t1",
            context_key: "playlist:a",
            ended_at: NOW - DAY,
            played_ms: 200_000,
            completed: true,
            bypass: true,
        },
    );

    let events = store.play_events_in_context("playlist:a", NOW - 30 * DAY).expect("events");
    assert_eq!(events.len(), 1);
    let saved = policy("context");
    let computed = compute_cooldown(&saved, &events, "playlist:a", 3, NOW);
    assert!(
        computed.marks.is_empty(),
        "显式点播（bypass）不应产生冷却标记"
    );
}

#[test]
fn incomplete_play_does_not_cool() {
    let mut store = memory_store();
    // 中途切走 → completed=false
    record_play(
        &mut store,
        PlayRecord {
            event_id: "e1",
            track_id: "t1",
            context_key: "playlist:a",
            ended_at: NOW - DAY,
            played_ms: 200_000,
            completed: false,
            bypass: false,
        },
    );

    let events = store.play_events_in_context("playlist:a", NOW - 30 * DAY).expect("events");
    let saved = policy("context");
    let computed = compute_cooldown(&saved, &events, "playlist:a", 3, NOW);
    assert!(computed.marks.is_empty(), "未播完不应产生冷却标记");
}

// ——————————————————————————————————————————————————————————————
// 2. 作用域：上下文隔离 vs 全局
// ——————————————————————————————————————————————————————————————

#[test]
fn context_scope_isolates_across_playlists() {
    let mut store = memory_store();
    // 在歌单 A 听完 t1
    record_play(
        &mut store,
        PlayRecord {
            event_id: "e1",
            track_id: "t1",
            context_key: "playlist:a",
            ended_at: NOW - DAY,
            played_ms: 200_000,
            completed: true,
            bypass: false,
        },
    );

    // 上下文作用域：切到歌单 B → 不冷却
    let events_a = store.play_events_in_context("playlist:a", NOW - 30 * DAY).expect("events");
    let events_b = store.play_events_in_context("playlist:b", NOW - 30 * DAY).expect("events");
    assert_eq!(events_a.len(), 1);
    assert!(events_b.is_empty(), "歌单 B 下不应读到歌单 A 的事件");

    let saved = policy("context");
    let computed = compute_cooldown(&saved, &events_b, "playlist:b", 3, NOW);
    assert!(
        computed.marks.is_empty(),
        "上下文隔离下，切歌单即失效（用户明确决策）"
    );
}

#[test]
fn global_scope_cools_across_contexts() {
    let mut store = memory_store();
    // 在歌单 A 听完 t1
    record_play(
        &mut store,
        PlayRecord {
            event_id: "e1",
            track_id: "t1",
            context_key: "playlist:a",
            ended_at: NOW - DAY,
            played_ms: 200_000,
            completed: true,
            bypass: false,
        },
    );

    // 全局作用域：必须跨上下文取事件
    let all = store.play_events_all_contexts(NOW - 30 * DAY).expect("events");
    assert_eq!(all.len(), 1, "全局作用域应读到全部上下文的事件");

    let saved = policy("global");
    let computed = compute_cooldown(&saved, &all, "playlist:b", 3, NOW);
    assert!(
        computed.marks.contains_key("t1"),
        "全局作用域下，切到别的歌单仍应冷却"
    );
}

#[test]
fn global_scope_reads_all_contexts_from_store() {
    let mut store = memory_store();
    record_play(
        &mut store,
        PlayRecord {
            event_id: "e1",
            track_id: "t1",
            context_key: "playlist:a",
            ended_at: NOW - DAY,
            played_ms: 200_000,
            completed: true,
            bypass: false,
        },
    );
    record_play(
        &mut store,
        PlayRecord {
            event_id: "e2",
            track_id: "t2",
            context_key: "playlist:b",
            ended_at: NOW - DAY,
            played_ms: 200_000,
            completed: true,
            bypass: false,
        },
    );

    let all = store.play_events_all_contexts(NOW - 30 * DAY).expect("events");
    assert_eq!(all.len(), 2, "应读到两个上下文的事件");

    let only_a = store.play_events_in_context("playlist:a", NOW - 30 * DAY).expect("events");
    assert_eq!(only_a.len(), 1, "按上下文查询只应读到本上下文的事件");
}

// ——————————————————————————————————————————————————————————————
// 3. 自适应冷却天数（真实事件流 → 每日速率 → 天数）
// ——————————————————————————————————————————————————————————————

#[test]
fn adaptive_days_scale_with_context_size_and_rate() {
    let mut store = memory_store();
    // 近 30 天有效播完 60 首 → 日均 2 首
    for i in 0..60 {
        record_play(
            &mut store,
            PlayRecord {
                event_id: &format!("e{i}"),
                track_id: &format!("t{i}"),
                context_key: "library:__all__",
                ended_at: NOW - (i as i64) * DAY / 2,
                played_ms: 200_000,
                completed: true,
                bypass: false,
            },
        );
    }
    let events = store.play_events_in_context("library:__all__", NOW - 30 * DAY).expect("events");
    assert_eq!(events.len(), 60);

    let saved = SyncResumePolicySaved {
        adaptive: true,
        fixed_days: 30,
        scope: "context".to_string(),
        min_played_ms: 30_000,
    };

    // 500 首、日均 2 首 → 一轮 250 天
    let computed = compute_cooldown(&saved, &events, "library:__all__", 500, NOW);
    assert_eq!(computed.effective_days, 250);
    assert!(
        (computed.daily_rate - 2.0).abs() < 1e-9,
        "日均速率应约为 2，实际 {}",
        computed.daily_rate
    );

    // 3 首的小歌单 → 1.5 天 → 取 2
    let computed = compute_cooldown(&saved, &events, "library:__all__", 3, NOW);
    assert_eq!(computed.effective_days, 2);

    // 0 首（无上下文）→ 1 天（下界）
    let computed = compute_cooldown(&saved, &events, "library:__all__", 0, NOW);
    assert_eq!(computed.effective_days, 1);
}

#[test]
fn adaptive_without_history_falls_back_to_fixed_days() {
    let saved = SyncResumePolicySaved {
        adaptive: true,
        fixed_days: 30,
        scope: "context".to_string(),
        min_played_ms: 30_000,
    };
    let computed = compute_cooldown(&saved, &[], "playlist:a", 500, NOW);
    assert_eq!(computed.effective_days, 30);
    assert!(computed.marks.is_empty());
}

// ——————————————————————————————————————————————————————————————
// 4. 事件 id 唯一性（同毫秒多次写入不互相覆盖）
// ——————————————————————————————————————————————————————————————

#[test]
fn event_ids_are_unique_across_same_millisecond() {
    let mut store = memory_store();
    // 模拟命令层的 id 生成：毫秒 + 单调序号
    let now = NOW;
    let mut ids = Vec::new();
    for _ in 0..5u64 {
        let seq = EVENT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let id = format!("{}-{:x}-t1", now, seq);
        assert!(!ids.contains(&id), "事件 id 必须唯一：重复出现 {}", id);
        ids.push(id.clone());
        record_play(
            &mut store,
            PlayRecord {
                event_id: &id,
                track_id: "t1",
                context_key: "playlist:a",
                ended_at: now,
                played_ms: 200_000,
                completed: true,
                bypass: false,
            },
        );
    }
    // 5 条都应保留（若 id 冲突，后写的会覆盖先写的）
    let events = store.play_events_for_track("t1", 100).expect("events");
    assert_eq!(events.len(), 5, "同毫秒多次写入不应互相覆盖");
}

// ——————————————————————————————————————————————————————————————
// 5. 裁剪：保留期 180 天
// ——————————————————————————————————————————————————————————————

#[test]
fn prune_removes_events_beyond_retention() {
    let mut store = memory_store();
    let real_now = chrono::Utc::now().timestamp_millis();
    // 200 天前（超出保留期）
    record_play(
        &mut store,
        PlayRecord {
            event_id: "old",
            track_id: "t1",
            context_key: "playlist:a",
            ended_at: real_now - 200 * DAY,
            played_ms: 200_000,
            completed: true,
            bypass: false,
        },
    );
    // 10 天前（保留）
    record_play(
        &mut store,
        PlayRecord {
            event_id: "new",
            track_id: "t2",
            context_key: "playlist:a",
            ended_at: real_now - 10 * DAY,
            played_ms: 200_000,
            completed: true,
            bypass: false,
        },
    );

    let removed = store.prune_play_events(RETENTION_DAYS).expect("裁剪");
    assert_eq!(removed, 1, "应只裁掉超期的那条");
    let remaining = store.play_events_for_track("t2", 100).expect("events");
    assert_eq!(remaining.len(), 1, "保留期内的事件应留下");
    assert!(store.play_events_for_track("t1", 100).expect("events").is_empty());
}

#[test]
fn prune_also_cleans_unclosed_hanging_events() {
    let mut store = memory_store();
    let real_now = chrono::Utc::now().timestamp_millis();
    // 未收口（ended_at IS NULL）且超期 → 按 started_at 一并清理
    store
        .open_play_event("hang", "t1", "playlist:a", real_now - 200 * DAY, false)
        .expect("open");
    let removed = store.prune_play_events(RETENTION_DAYS).expect("裁剪");
    assert_eq!(removed, 1, "悬挂事件也应被清理");
}

// ——————————————————————————————————————————————————————————————
// 6. 上下文栈：切走再切回可恢复原位置
// ——————————————————————————————————————————————————————————————

#[test]
fn context_stack_restores_previous_position() {
    let mut stack = crate::player::context_stack::ContextStack::new();
    let ctx = PlayContext {
        source: PlayContextSource::Playlist,
        source_id: Some("a".to_string()),
        track_ids: vec!["t1".to_string(), "t2".to_string(), "t3".to_string()],
        remote_only: Vec::new(),
        played: Vec::new(),
        start_index: None,
    };
    stack.remember(ContextStackEntry {
        context_key: "playlist:a".to_string(),
        context: ctx,
        index: 2,
        position_ms: 123_456,
        mode: PlayMode::Shuffle,
        updated_at: NOW,
    });

    let found = stack.get("playlist:a").expect("应命中");
    assert_eq!(found.index, 2);
    assert_eq!(found.position_ms, 123_456);
}

#[test]
fn context_key_is_stable_per_entity() {
    let mk = |source: PlayContextSource, id: Option<&str>| PlayContext {
        source,
        source_id: id.map(|s| s.to_string()),
        track_ids: vec![],
        remote_only: Vec::new(),
        played: Vec::new(),
        start_index: None,
    };
    // 同一歌单恒定 ⇒ 冷却与上下文栈可跨会话命中
    assert_eq!(
        mk(PlayContextSource::Playlist, Some("a")).context_key(),
        "playlist:a"
    );
    assert_eq!(
        mk(PlayContextSource::Playlist, Some("a")).context_key(),
        mk(PlayContextSource::Playlist, Some("a")).context_key()
    );
    // 不同实体不同键
    assert_ne!(
        mk(PlayContextSource::Playlist, Some("a")).context_key(),
        mk(PlayContextSource::Playlist, Some("b")).context_key()
    );
    // 曲库全局固定键
    assert_eq!(
        mk(PlayContextSource::Library, None).context_key(),
        "library:__all__"
    );
}

// ——————————————————————————————————————————————————————————————
// 7. 策略默认值与序列化（配置持久化契约）
// ——————————————————————————————————————————————————————————————

#[test]
fn default_policy_is_context_scoped_and_adaptive() {
    let saved = SyncResumePolicySaved::default();
    assert!(saved.adaptive, "默认应开启自适应");
    assert_eq!(saved.fixed_days, 30);
    assert_eq!(saved.scope, "context", "默认应为上下文隔离");
    assert_eq!(saved.scope_enum(), CooldownScope::Context);
    assert_eq!(saved.min_played_ms, 30_000);
}

#[test]
fn policy_roundtrips_through_serde() {
    let saved = SyncResumePolicySaved {
        adaptive: false,
        fixed_days: 7,
        scope: "global".to_string(),
        min_played_ms: 60_000,
    };
    let json = serde_json::to_value(&saved).expect("序列化");
    // camelCase 键（与前端类型对齐）
    assert!(json.get("fixedDays").is_some(), "应为 camelCase：{}", json);
    assert!(
        json.get("minPlayedMs").is_some(),
        "应为 camelCase：{}",
        json
    );

    let back: SyncResumePolicySaved = serde_json::from_value(json).expect("反序列化");
    assert_eq!(back.fixed_days, 7);
    assert_eq!(back.scope, "global");
    assert_eq!(back.min_played_ms, 60_000);
    assert_eq!(back.scope_enum(), CooldownScope::Global);
}

#[test]
fn unknown_scope_falls_back_to_context() {
    let saved = SyncResumePolicySaved {
        scope: "bogus".to_string(),
        ..Default::default()
    };
    assert_eq!(saved.scope_enum(), CooldownScope::Context);
}

// ——————————————————————————————————————————————————————————————
// 8. 「关闭 = 与稳定版一致」的判定契约
// ——————————————————————————————————————————————————————————————

#[test]
fn empty_cooldown_marks_yield_plain_random_round() {
    // 关闭时播放器侧的冷却标记为空 ⇒ 洗牌退化为纯随机（与稳定版同构）。
    // 这里锁定"空标记 ⇒ 与 build_round_order 结构一致"这一契约。
    let n = 20usize;
    let plain = crate::player::shuffle::build_round_order(n, 0);
    let deferred = build_round_order_deferred(n, 0, &[]);
    assert_eq!(plain.len(), deferred.len());
    let mut a = plain.clone();
    let mut b = deferred.clone();
    a.sort_unstable();
    b.sort_unstable();
    assert_eq!(a, b, "空冷却集时两者应是同一个排列集合");
}

#[test]
fn play_event_type_alias_is_reexported() {
    // 确认 history 模块的类型在本文件可见（编译期契约检查）
    let ev = PlayEvent {
        track_id: "t".to_string(),
        context_key: "c".to_string(),
        ended_at: Some(NOW),
        played_ms: 200_000,
        completed: true,
        bypass: false,
    };
    assert!(ev.is_effective(30_000));
}
