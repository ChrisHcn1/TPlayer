//! 随机播放的洗牌排列（纯函数模块）
//!
//! 从 `player/handle.rs` 抽出，便于独立单测（原先洗牌逻辑内嵌在
//! `PlayerHandle` 里，因依赖引擎无法直接测试）。
//!
//! ## 语义（已由用户确认，且被单元测试锁定）
//!
//! 随机播放 = **一轮**内当前队列的每首曲目**恰好播一次**；一轮播完后
//! **重新洗牌**进入下一轮，顺序与上一轮不同，**无限循环**。
//!
//! ## 两种排列构建策略
//!
//! - [`build_round_order`]：普通随机（Fisher-Yates + 当前曲目旋到首位）。
//!   这是**默认行为**，实验室「无网同步续播」关闭时走这里，行为与历史版本完全一致。
//! - [`build_round_order_deferred`]：实验室「无网同步续播」开启时使用。
//!   把处于冷却期的曲目（近期刚听过）**延后**到本轮靠后，而不是从一轮中剔除 ——
//!   剔除会破坏"一轮 = 每首恰好一次"的核心语义。
//!
//! 两者都保证：`order` 是 `0..n` 的一个**排列**（每个下标恰出现一次）。

use std::cmp::Ordering;

use rand::seq::SliceRandom;
use rand::Rng;

use crate::library::playback_stats::{
    all_played, compare_candidate, fallback_oldest, PlaybackStats,
};

/// Fisher-Yates 洗牌 `0..n`（原地打乱）。
///
/// `n == 0` 返回空 vec。
pub fn shuffle_indices(n: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..n).collect();
    let mut rng = rand::thread_rng();
    for i in (1..n).rev() {
        let j = rng.gen_range(0..=i);
        order.swap(i, j);
    }
    order
}

/// 异常跳曲专用：从 `current` 在随机排列中的位置继续找下一首未尝试过的曲目。
///
/// 普通顺序模式按物理下标 `current+1, current+2, ...` 循环；
/// 随机模式必须沿**当前 shuffle 排列**走，不能按物理队列顺序，否则加载失败后
/// 会从物理相邻曲目（甚至回绕到队首）起播，破坏随机语义。
///
/// `tried(i)=true` 表示物理下标 i 已经尝试过（含当前失败曲目），会被跳过。
/// 返回物理下标；队列为空 / 全部尝试过时返回 None。
pub fn next_skippable_index<F>(
    shuffle: bool,
    current: usize,
    n: usize,
    order: &[usize],
    tried: F,
) -> Option<usize>
where
    F: Fn(usize) -> bool,
{
    if n == 0 {
        return None;
    }
    if shuffle && order.len() == n {
        let pos = order.iter().position(|&idx| idx == current).unwrap_or(0);
        for step in 1..=n {
            let idx = order[(pos + step) % n];
            if idx != current && !tried(idx) {
                return Some(idx);
            }
        }
    } else {
        for step in 1..=n {
            let idx = (current + step) % n;
            if idx != current && !tried(idx) {
                return Some(idx);
            }
        }
    }
    None
}

/// 把 `start` 对应的元素旋到排列首位（其余相对顺序不变）。
///
/// `start` 不在排列中时原样返回。
fn rotate_to_front(order: &mut [usize], start: usize) {
    if let Some(pos) = order.iter().position(|&x| x == start) {
        order[..=pos].rotate_right(1);
    }
}

/// 构建一轮的随机排列：Fisher-Yates 洗牌后把 `start` 旋到首位。
///
/// 保证「当前曲目是起点、其余按随机顺序播放」。
///
/// `n == 0` → 空 vec；`n == 1` → `[0]`。
pub fn build_round_order(n: usize, start: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    let mut order = shuffle_indices(n);
    rotate_to_front(&mut order, start);
    order
}

/// 重新洗牌一轮（用于一轮播完），并避免把 `avoid` 放在第一位
/// （避免一轮结束时立刻重播刚播完的那首）。
///
/// `n <= 1` 时 `avoid` 无意义（队列只有一首，或为空）。
pub fn build_round_order_avoiding(n: usize, avoid: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    let mut order = shuffle_indices(n);
    if n > 1 && order[0] == avoid {
        order.swap(0, 1);
    }
    order
}

/// 一首曲目的冷却状态（实验室「无网同步续播」用）。
///
/// `last_played_at` = 最近一次「有效播完」的时刻（Unix 毫秒）；
/// `None` 表示该曲目在本上下文中从未有效播完过（即不在冷却集内）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CooldownMark {
    /// 曲目在队列中的下标
    pub index: usize,
    /// 最近一次有效播完的时刻（Unix 毫秒）
    pub last_played_at: i64,
}

/// 一首候选曲目的播放统计标记（N-03 阶段 2）。
///
/// 与 [`CooldownMark`] 一样只持有下标，由调用方从 PlayerHandle 的曲目表注入，
/// 保持本模块是纯函数、不查库。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackMark {
    pub index: usize,
    pub stats: PlaybackStats,
}

/// 构建一轮的随机排列，**冷却中的曲目延后**（实验室「无网同步续播」开启时）。
///
/// 分两段拼接：
/// 1. **未冷却**的曲目 → Fisher-Yates 随机洗牌（保留随机性）；
/// 2. **冷却中**的曲目 → 按「最近播放时间升序」排列，即**最后听过的排最后**，
///    使它与下一轮开头的间隔最长。
///
/// 两段拼接后再把 `start` 旋到首位。
///
/// **与 [`build_round_order`] 的关键差异**：输出的仍是 `0..n` 的完整排列
/// （每首恰好一次、一轮播满），只是顺序做了偏好调整 —— 这是"延后"而非"排除"。
///
/// `cooled` 中出现不在 `0..n` 范围内的下标会被忽略；`start` 若不在候选中则不旋转。
pub fn build_round_order_deferred(n: usize, start: usize, cooled: &[CooldownMark]) -> Vec<usize> {
    let mut order = build_deferred_base(n, cooled);
    rotate_to_front(&mut order, start);
    order
}

/// 一轮播完后重新洗牌：冷却中的曲目延后，且**刚播完的曲目必定排到本轮末尾**。
///
/// 与 [`build_round_order_deferred`] 的关键差异：
/// - `deferred` 把 `start` **旋到首位** —— 它的语义是"当前正在播放的曲目"；
/// - 本函数用于**一轮播完、重新洗牌**的场合，`avoid` 是**刚播完**的曲目，
///   绝不能立刻重播，因此既不旋到首位，还要强制排到延后组末尾。
///
/// 刚播完的曲目按定义就是"最近播放"，所以**无论它是否已出现在 `cooled` 中**
/// （前端上报是异步的，轮次切换瞬间数据库里往往还没有这条记录），
/// 都强制把它放进延后组并排在最后。
///
/// 输出的仍是 `0..n` 的完整排列（一轮播满，每首恰好一次）。
pub fn build_round_order_deferred_avoiding(
    n: usize,
    avoid: usize,
    cooled: &[CooldownMark],
) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    // 刚播完的曲目强制进入延后组，且时间戳取最大值 ⇒ 排在延后组末尾
    let mut marks: Vec<CooldownMark> = cooled.to_vec();
    if avoid < n {
        marks.retain(|m| m.index != avoid);
        marks.push(CooldownMark {
            index: avoid,
            last_played_at: i64::MAX,
        });
    }
    let mut order = build_deferred_base(n, &marks);
    // 兜底：avoid 绝不在首位（n == 1 时无法避免）
    if n > 1 && order.first() == Some(&avoid) {
        order.swap(0, 1);
    }
    order
}

/// 带播放统计的延后排列：统计键取代“未冷却组”的随机洗牌。
///
/// 与 [`build_round_order_deferred`] 一样输出 `0..n` 的完整排列；差别在于
/// 未冷却组按 `sort_key`（played → skip×0.5 → 确定性 hash）排序，而不是随机。
/// 全库都播过一轮时改用 `updated_at` 最旧优先，避免退化成固定顺序。
pub fn build_round_order_deferred_with_stats(
    n: usize,
    start: usize,
    cooled: &[CooldownMark],
    stats: &[PlaybackMark],
) -> Vec<usize> {
    let mut order = build_deferred_base_with_stats(n, cooled, stats);
    rotate_to_front(&mut order, start);
    order
}

/// 带播放统计的轮末重洗：`avoid` 仍强制排到末尾，立即重播。
pub fn build_round_order_deferred_avoiding_with_stats(
    n: usize,
    avoid: usize,
    cooled: &[CooldownMark],
    stats: &[PlaybackMark],
) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    let mut marks = cooled.to_vec();
    if avoid < n {
        marks.retain(|m| m.index != avoid);
        marks.push(CooldownMark {
            index: avoid,
            last_played_at: i64::MAX,
        });
    }
    let mut order = build_deferred_base_with_stats(n, &marks, stats);
    // 全库回落分支不经过冷却组，这里再兜一次底：avoid 必须在本轮末尾。
    if avoid < n {
        if let Some(pos) = order.iter().position(|&x| x == avoid) {
            let idx = order.remove(pos);
            order.push(idx);
        }
    }
    if n > 1 && order.first() == Some(&avoid) {
        order.swap(0, 1);
    }
    order
}

/// `build_deferred_base` 的统计版：未冷却组按统计键排序，冷却组仍按最近播放时间延后。
fn build_deferred_base_with_stats(
    n: usize,
    cooled: &[CooldownMark],
    marks: &[PlaybackMark],
) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }

    let mut cooled_map: std::collections::HashMap<usize, i64> = std::collections::HashMap::new();
    for mark in cooled {
        if mark.index >= n {
            continue;
        }
        let entry = cooled_map.entry(mark.index).or_insert(mark.last_played_at);
        if mark.last_played_at > *entry {
            *entry = mark.last_played_at;
        }
    }

    let mut stats_map: std::collections::HashMap<usize, PlaybackStats> =
        std::collections::HashMap::new();
    for mark in marks {
        if mark.index >= n {
            continue;
        }
        let replace = stats_map
            .get(&mark.index)
            .map_or(true, |old| mark.stats.updated_at >= old.updated_at);
        if replace {
            stats_map.insert(mark.index, mark.stats.clone());
        }
    }

    // 全库播完一轮：按最旧优先回落，避免数值长期膨胀或退化成固定顺序。
    let covered: Vec<PlaybackStats> = (0..n).filter_map(|i| stats_map.get(&i).cloned()).collect();
    if covered.len() == n && all_played(&covered) {
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| {
            let sa = stats_map.get(&a).expect("covered by stats_map");
            let sb = stats_map.get(&b).expect("covered by stats_map");
            fallback_oldest(sa, sb).then_with(|| a.cmp(&b))
        });
        return order;
    }

    // 没有统计记录的候选视为全新曲目；用下标派生的确定性 id 做 tie-break，
    // 保证两端得到同一顺序，同时 played=0 天然排在所有已播曲目之前。
    let default_stats = |i: usize| PlaybackStats::new(format!("queue-index:{i}"));
    let compare_index = |a: &usize, b: &usize| -> Ordering {
        let sa = stats_map
            .get(a)
            .cloned()
            .unwrap_or_else(|| default_stats(*a));
        let sb = stats_map
            .get(b)
            .cloned()
            .unwrap_or_else(|| default_stats(*b));
        compare_candidate(&sa, &sb).then_with(|| a.cmp(b))
    };

    let fresh: Vec<usize> = (0..n).filter(|i| !cooled_map.contains_key(i)).collect();
    let mut deferred: Vec<usize> = cooled_map.keys().copied().collect();
    deferred.sort_by(|&a, &b| {
        let ta = cooled_map.get(&a).copied().unwrap_or(0);
        let tb = cooled_map.get(&b).copied().unwrap_or(0);
        ta.cmp(&tb).then_with(|| compare_index(&a, &b))
    });

    let mut fresh = fresh;
    fresh.sort_by(|a, b| compare_index(a, b));
    let mut order = fresh;
    order.extend(deferred);
    order
}

/// 延后排列的公共实现：未冷却组（随机洗牌）+ 冷却组（按播放时间升序）拼接。
///
/// **不做**首位旋转 —— 首位语义由调用方按场景决定
/// （播放中的曲目要旋到首位；刚播完的曲目要留在末尾）。
fn build_deferred_base(n: usize, cooled: &[CooldownMark]) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }

    // 冷却下标去重（同一曲目可能有多条事件，取最近的一次）
    let mut cooled_map: std::collections::HashMap<usize, i64> = std::collections::HashMap::new();
    for mark in cooled {
        if mark.index >= n {
            continue;
        }
        let entry = cooled_map.entry(mark.index).or_insert(mark.last_played_at);
        if mark.last_played_at > *entry {
            *entry = mark.last_played_at;
        }
    }

    let fresh: Vec<usize> = (0..n).filter(|i| !cooled_map.contains_key(i)).collect();
    let mut deferred: Vec<usize> = cooled_map.keys().copied().collect();
    // 最近播放时间升序 → 最后听过的排最后
    deferred.sort_by_key(|i| (cooled_map.get(i).copied().unwrap_or(0), *i));

    let mut fresh = fresh;
    fresh.shuffle(&mut rand::thread_rng());

    let mut order = fresh;
    order.extend(deferred);
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// 断言 `order` 是 `0..n` 的一个排列（每个下标恰出现一次）。
    fn assert_is_permutation(order: &[usize], n: usize) {
        assert_eq!(order.len(), n, "排列长度应等于 n");
        let set: HashSet<usize> = order.iter().copied().collect();
        assert_eq!(set.len(), n, "排列不应有重复下标");
        for i in 0..n {
            assert!(set.contains(&i), "排列应包含下标 {}", i);
        }
    }

    // ——— 异常跳曲：随机模式必须沿 shuffle 排列，不再物理回绕 ———

    #[test]
    fn skippable_index_follows_shuffle_order_not_physical_index() {
        let order = vec![2, 4, 1, 3, 0];
        let tried: HashSet<usize> = [2].into_iter().collect();
        // 随机：current=2 在排列首位，下一个应是 4（而非物理相邻 3）
        assert_eq!(
            next_skippable_index(true, 2, 5, &order, |i| tried.contains(&i)),
            Some(4),
        );
        // 顺序：仍按物理下标向后取 3
        assert_eq!(
            next_skippable_index(false, 2, 5, &order, |i| tried.contains(&i)),
            Some(3),
        );
    }

    #[test]
    fn skippable_index_wraps_and_skips_tried() {
        // current=3 位于排列末尾：绕回开头，跳过已尝试的 0/1，落到 2
        let order = vec![0, 1, 2, 4, 3];
        let tried: HashSet<usize> = [3, 0, 1].into_iter().collect();
        assert_eq!(
            next_skippable_index(true, 3, 5, &order, |i| tried.contains(&i)),
            Some(2),
        );
        // 全部尝试过必须返回 None，避免死循环
        let all: HashSet<usize> = (0..5).collect();
        assert_eq!(
            next_skippable_index(true, 3, 5, &order, |i| all.contains(&i)),
            None,
        );
    }

    // ——— 默认随机：锁定历史行为 ———

    #[test]
    fn build_round_order_is_permutation() {
        for n in [0usize, 1, 2, 5, 17, 100] {
            let order = build_round_order(n, 0);
            assert_is_permutation(&order, n);
        }
    }

    #[test]
    fn build_round_order_puts_start_first() {
        for n in 1..=20usize {
            let order = build_round_order(n, n - 1);
            assert_eq!(order[0], n - 1, "start 应在首位");
            assert_is_permutation(&order, n);
        }
    }

    #[test]
    fn build_round_order_avoiding_moves_avoid_off_front() {
        // avoid 恰好落在首位时必须被换走
        for n in 2..=30usize {
            for _ in 0..50 {
                let order = build_round_order_avoiding(n, 0);
                assert_ne!(order[0], 0, "avoid 不应留在首位");
                assert_is_permutation(&order, n);
            }
        }
    }

    #[test]
    fn build_round_order_avoiding_single_item_keeps_it() {
        // 只有一首时无法避开（也只能是它）
        let order = build_round_order_avoiding(1, 0);
        assert_eq!(order, vec![0]);
    }

    #[test]
    fn build_round_order_avoiding_empty() {
        assert!(build_round_order_avoiding(0, 0).is_empty());
    }

    // ——— 延后策略：实验室「无网同步续播」 ———

    #[test]
    fn deferred_is_permutation_and_covers_all() {
        let cooled = vec![
            CooldownMark {
                index: 1,
                last_played_at: 1000,
            },
            CooldownMark {
                index: 4,
                last_played_at: 2000,
            },
        ];
        let order = build_round_order_deferred(6, 0, &cooled);
        assert_is_permutation(&order, 6);
    }

    #[test]
    fn deferred_keeps_every_track_once() {
        // 全部曲目都在冷却中时，依然是一轮播满（不存在"没歌可播"）
        let cooled: Vec<CooldownMark> = (0..5)
            .map(|i| CooldownMark {
                index: i,
                last_played_at: 1000 + i as i64,
            })
            .collect();
        let order = build_round_order_deferred(5, 0, &cooled);
        assert_is_permutation(&order, 5);
    }

    #[test]
    fn deferred_most_recently_played_goes_last() {
        // 冷却组按最近播放时间升序 → 最后听过的应排在冷却组末尾
        let cooled = vec![
            CooldownMark {
                index: 2,
                last_played_at: 100,
            },
            CooldownMark {
                index: 3,
                last_played_at: 300,
            },
            CooldownMark {
                index: 1,
                last_played_at: 200,
            },
        ];
        let order = build_round_order_deferred(4, 0, &cooled);
        // fresh 组只有下标 0，被旋到首位
        assert_eq!(order[0], 0);
        // 冷却组依次为 2(100) → 1(200) → 3(300)
        assert_eq!(&order[1..], &[2, 1, 3]);
    }

    #[test]
    fn deferred_ignores_out_of_range_index() {
        let cooled = vec![CooldownMark {
            index: 99,
            last_played_at: 1,
        }];
        let order = build_round_order_deferred(3, 0, &cooled);
        assert_is_permutation(&order, 3);
    }

    #[test]
    fn deferred_takes_latest_played_at_for_duplicate_index() {
        let cooled = vec![
            CooldownMark {
                index: 1,
                last_played_at: 500,
            },
            CooldownMark {
                index: 1,
                last_played_at: 900,
            },
        ];
        let order = build_round_order_deferred(3, 0, &cooled);
        assert_is_permutation(&order, 3);
        // 下标 1 仍只出现一次
        assert_eq!(order.iter().filter(|&&i| i == 1).count(), 1);
    }

    #[test]
    fn deferred_empty_context() {
        assert!(build_round_order_deferred(0, 0, &[]).is_empty());
    }

    #[test]
    fn deferred_puts_start_first() {
        let cooled = vec![CooldownMark {
            index: 0,
            last_played_at: 1,
        }];
        let order = build_round_order_deferred(4, 2, &cooled);
        assert_eq!(order[0], 2);
        assert_is_permutation(&order, 4);
    }

    // ——— 轮次切换：刚播完的曲目必须排到本轮末尾 ———

    #[test]
    fn deferred_avoiding_puts_just_played_track_last() {
        // 一轮播完重新洗牌：刚播完的曲目（avoid = 2）必须排到末尾，
        // 不能立刻重播。这是「刚听完的歌被延后」的核心行为。
        let order = build_round_order_deferred_avoiding(5, 2, &[]);
        assert_is_permutation(&order, 5);
        assert_eq!(
            order.last(),
            Some(&2),
            "刚播完的曲目应排到末尾，实际 {:?}",
            order
        );
        assert_ne!(order[0], 2, "刚播完的曲目不应在首位");
    }

    #[test]
    fn deferred_avoiding_works_without_cooling_marks() {
        // 前端上报是异步的：轮次切换瞬间冷却集里往往还没有刚播完的那首。
        // 此时也必须把它排到末尾。
        let order = build_round_order_deferred_avoiding(8, 3, &[]);
        assert_is_permutation(&order, 8);
        assert_eq!(order.last(), Some(&3));
    }

    #[test]
    fn deferred_avoiding_keeps_cooldown_ordering() {
        // 冷却组内部仍按"最近播放时间升序"排列（最后听过的排最后）。
        // avoid 是刚播完的 ⇒ 时间戳取最大 ⇒ 排在整个排列末尾。
        let cooled = vec![
            CooldownMark {
                index: 1,
                last_played_at: 100,
            },
            CooldownMark {
                index: 4,
                last_played_at: 300,
            },
        ];
        let order = build_round_order_deferred_avoiding(5, 2, &cooled);
        assert_is_permutation(&order, 5);
        // 冷却组（按时间升序）：1(100) → 4(300) → 2(avoid，最大时间戳)
        let pos1 = order.iter().position(|&i| i == 1).unwrap();
        let pos4 = order.iter().position(|&i| i == 4).unwrap();
        let pos2 = order.iter().position(|&i| i == 2).unwrap();
        assert!(
            pos1 < pos4 && pos4 < pos2,
            "冷却组应按时间升序，实际 {:?}",
            order
        );
        assert_eq!(order.last(), Some(&2), "刚播完的曲目应排在整个排列末尾");
    }

    #[test]
    fn deferred_avoiding_duplicate_avoid_uses_latest() {
        // avoid 同时出现在冷却集里 → 不应重复出现
        let cooled = vec![CooldownMark {
            index: 1,
            last_played_at: 500,
        }];
        let order = build_round_order_deferred_avoiding(4, 1, &cooled);
        assert_is_permutation(&order, 4);
        assert_eq!(order.iter().filter(|&&i| i == 1).count(), 1);
        assert_eq!(order.last(), Some(&1));
    }

    #[test]
    fn deferred_avoiding_single_item_keeps_it() {
        let order = build_round_order_deferred_avoiding(1, 0, &[]);
        assert_eq!(order, vec![0]);
    }

    #[test]
    fn deferred_avoiding_empty() {
        assert!(build_round_order_deferred_avoiding(0, 0, &[]).is_empty());
    }

    #[test]
    fn deferred_avoiding_out_of_range_avoid_is_ignored() {
        let order = build_round_order_deferred_avoiding(3, 99, &[]);
        assert_is_permutation(&order, 3);
    }

    // ——— 轮次衔接：一轮结束后重新洗牌，顺序与上一轮不同 ———

    #[test]
    fn consecutive_rounds_produce_different_orders() {
        // 连续多轮，绝大多数情况下顺序应不同（洗牌是随机的）
        let mut differing = 0;
        let rounds = 20;
        for _ in 0..rounds {
            let a = build_round_order(50, 0);
            let b = build_round_order_avoiding(50, 0);
            if a != b {
                differing += 1;
            }
        }
        assert!(
            differing >= rounds - 1,
            "重新洗牌应几乎总是产生不同顺序，实际仅 {}/{} 轮不同",
            differing,
            rounds
        );
    }

    #[test]
    fn full_round_visits_every_track_exactly_once() {
        // 模拟一轮完整播放：沿排列走一遍，收集访问过的下标
        let n = 30usize;
        let order = build_round_order(n, 0);
        let mut visited = HashSet::new();
        for &idx in &order {
            assert!(visited.insert(idx), "一轮内不应重复访问下标 {}", idx);
        }
        assert_eq!(visited.len(), n, "一轮应覆盖全部曲目");
    }

    // ——— 「关闭 = 与历史版本一致」契约 ———

    /// 空冷却集（功能关闭时的状态）⇒ 与普通随机完全同构：
    /// 都是 `0..n` 的排列、都把 start 旋到首位、都不排除任何曲目。
    #[test]
    fn empty_cooldown_yields_plain_random_order() {
        let n = 25usize;
        let plain = build_round_order(n, 0);
        let deferred = build_round_order_deferred(n, 0, &[]);
        assert_is_permutation(&plain, n);
        assert_is_permutation(&deferred, n);
        // 两者结构同构：都是完整排列（长度相同、元素集合相同）
        assert_eq!(plain.len(), deferred.len());
        let mut a = plain.clone();
        let mut b = deferred.clone();
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b);
        assert_eq!(deferred[0], 0, "start 仍应旋到首位");
    }

    /// 全部曲目都在冷却集中（功能开启、刚听完一轮）⇒ 仍是一轮播满，
    /// 不存在"没歌可播"的情况。
    #[test]
    fn all_cooled_still_plays_full_round() {
        let n = 12usize;
        let cooled: Vec<CooldownMark> = (0..n)
            .map(|i| CooldownMark {
                index: i,
                last_played_at: 1000 + i as i64,
            })
            .collect();
        let order = build_round_order_deferred(n, 0, &cooled);
        assert_is_permutation(&order, n);
    }

    // ——— N-03 阶段 2：播放统计排序 ———

    fn mark(index: usize, id: &str, played: i64, skip: i64, updated: i64) -> PlaybackMark {
        PlaybackMark {
            index,
            stats: PlaybackStats {
                canonical_id: id.into(),
                played_count: played,
                skip_count: skip,
                updated_at: updated,
            },
        }
    }

    #[test]
    fn stats_order_prefers_unplayed_then_less_skipped() {
        let marks = vec![
            mark(0, "a", 2, 0, 300),
            mark(1, "b", 0, 0, 100),
            mark(2, "c", 1, 0, 200),
            mark(3, "d", 1, 2, 200),
        ];
        // start 越界 → 不旋转，直接看统计键顺序
        let order = build_round_order_deferred_with_stats(4, usize::MAX, &[], &marks);
        assert_is_permutation(&order, 4);
        assert_eq!(order, vec![1, 2, 3, 0]);
    }

    #[test]
    fn stats_missing_candidates_default_to_fresh() {
        let marks = vec![mark(0, "a", 3, 0, 100)];
        let order = build_round_order_deferred_with_stats(3, usize::MAX, &[], &marks);
        assert_is_permutation(&order, 3);
        // 没有统计记录的两首按 played=0 排before已播过的曲目
        assert_eq!(order[2], 0);
    }

    #[test]
    fn all_played_falls_back_to_oldest() {
        let marks = vec![
            mark(0, "a", 2, 0, 500),
            mark(1, "b", 3, 0, 100),
            mark(2, "c", 1, 0, 900),
        ];
        let order = build_round_order_deferred_with_stats(3, usize::MAX, &[], &marks);
        assert_eq!(order, vec![1, 0, 2]);
    }

    #[test]
    fn avoiding_with_stats_keeps_avoid_last() {
        let marks = vec![
            mark(0, "a", 0, 0, 1),
            mark(1, "b", 1, 0, 2),
            mark(2, "c", 2, 0, 3),
        ];
        let order = build_round_order_deferred_avoiding_with_stats(3, 1, &[], &marks);
        assert_is_permutation(&order, 3);
        assert_eq!(*order.last().unwrap(), 1);
    }
}
