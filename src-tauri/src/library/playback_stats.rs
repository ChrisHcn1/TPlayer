//! 播放次数统计（多端续播阶段 1）：DTO + 纯函数规则。
//!
//! 设计文档第四部分：played_count / skip_count 四元组，跨设备一律用
//! `canonical_id` 对齐，绝不读对端文件路径。本模块只放纯函数与数据结构，
//! 不碰 shuffle / handle / 同步协议（阶段 2/3 再接），便于先写单测锁住语义。
//!
//! 关键不变量：
//!   - 同曲目合并取 `updated_at` 较新者**整组覆盖**（取 max 会丢掉较新的 skip 记录）；
//!   - 跳过 ≠ 听完：skip 以 0.5 权重作为次序，不与 played 等价 +1；
//!   - tie-break 必须确定性（FNV-1a hash），禁用 rand —— 否则两端算出的顺序不一致。

use std::cmp::Ordering;

/// 跳过权重：skip 作为次序且打折，避免"主动跳过"被当成"听完"同等压制。
pub const SKIP_WEIGHT: f32 = 0.5;

/// 播放次数四元组（跨设备可识别的 canonical_id 为键）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackStats {
    pub canonical_id: String,
    pub played_count: i64,
    pub skip_count: i64,
    pub updated_at: i64,
}

impl PlaybackStats {
    pub fn new(canonical_id: impl Into<String>) -> Self {
        Self {
            canonical_id: canonical_id.into(),
            played_count: 0,
            skip_count: 0,
            updated_at: 0,
        }
    }
}

/// 累加一次收口记录：自然播完加 `played_count`，主动跳过加 `skip_count`。
///
/// 两处入口必须分开调用，不能把 skip 当作 played +1；否则跳过过的歌会被
/// 不成比例压制。整条记录共用同一个 `updated_at`，供跨端整组覆盖使用。
pub fn bump(
    stats: Option<&PlaybackStats>,
    canonical_id: &str,
    completed: bool,
    now_ms: i64,
) -> PlaybackStats {
    let mut next = stats
        .cloned()
        .unwrap_or_else(|| PlaybackStats::new(canonical_id));
    // 以调用方给出的 canonical_id 为准，避免注入的旧记录键与新曲目不一致
    next.canonical_id = canonical_id.to_string();
    if completed {
        next.played_count += 1;
    } else {
        next.skip_count += 1;
    }
    next.updated_at = now_ms;
    next
}

/// 合并同 `canonical_id` 的两条记录：取 `updated_at` 较新者整组覆盖。
///
/// 总次数单调累加，故不能对字段逐个取 max —— 那样会把旧记录的 played
/// 与新记录的 skip 拼在一起，既非任一端真实状态，也可能把刚跳过的歌压回队列。
/// 时间相同视为本地优先（本地状态更可信），避免跨端 flush 时反复翻转。
pub fn merge_stats(local: Option<&PlaybackStats>, remote: Option<&PlaybackStats>) -> Option<PlaybackStats> {
    match (local, remote) {
        (None, None) => None,
        (Some(a), None) => Some(a.clone()),
        (None, Some(b)) => Some(b.clone()),
        (Some(a), Some(b)) => {
            let newer = if b.updated_at > a.updated_at { b } else { a };
            Some(newer.clone())
        }
    }
}

/// 确定性 hash（FNV-1a 64 位）：跨设备、跨 Rust 版本一致。
///
/// 不用 `std::collections::hash_map::DefaultHasher` —— 其实现细节不保证跨版本稳定。
/// tie-break 一旦两端不一致，同一首歌在手机和桌面算出不同顺序，续播就乱了。
pub fn stable_hash(s: &str) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for byte in s.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// 排序键（数值越小越优先）：played 主序 / skip 次序（权重 0.5）/ 确定性抖动。
///
/// 全为有限非负值，`partial_cmp` 不会得到 None；返回 f32 是为保留 skip 的权重系数。
pub fn sort_key(stats: &PlaybackStats) -> (i64, f32, u64) {
    (
        stats.played_count,
        stats.skip_count as f32 * SKIP_WEIGHT,
        stable_hash(&stats.canonical_id),
    )
}

/// 比较两个候选的优先级：数值越小越优先。
pub fn compare_candidate(a: &PlaybackStats, b: &PlaybackStats) -> Ordering {
    sort_key(a).partial_cmp(&sort_key(b)).unwrap_or(Ordering::Equal)
}

/// 全库播完一轮的回落排序：按 `updated_at` 最旧优先（最久没动过的先播）。
///
/// 相比"整体 ÷2 衰减"，按最旧优先不引入新随机性、数值不会长期膨胀。
/// 末级仍用确定性 hash 兜底，保证两端对同一批曲目结论一致。
pub fn fallback_oldest(a: &PlaybackStats, b: &PlaybackStats) -> Ordering {
    a.updated_at
        .cmp(&b.updated_at)
        .then_with(|| stable_hash(&a.canonical_id).cmp(&stable_hash(&b.canonical_id)))
}

/// 候选池是否全部已播过（played_count > 0）—— 触发全库回落的判据。
/// 空池返回 false（空表回落走另一条：直接给默认顺序，不触发回落分支）。
pub fn all_played(candidates: &[PlaybackStats]) -> bool {
    !candidates.is_empty() && candidates.iter().all(|s| s.played_count > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(id: &str, played: i64, skip: i64, updated: i64) -> PlaybackStats {
        PlaybackStats {
            canonical_id: id.into(),
            played_count: played,
            skip_count: skip,
            updated_at: updated,
        }
    }

    #[test]
    fn bump_keeps_played_and_skipped_separate() {
        let fresh = bump(None, "song::abc", true, 1000);
        assert_eq!(fresh.played_count, 1);
        assert_eq!(fresh.skip_count, 0);
        assert_eq!(fresh.updated_at, 1000);

        let skipped = bump(Some(&fresh), "song::abc", false, 2000);
        assert_eq!(skipped.played_count, 1);
        assert_eq!(skipped.skip_count, 1);
        assert_eq!(skipped.updated_at, 2000);
        assert_eq!(skipped.canonical_id, "song::abc");
    }

    #[test]
    fn merge_takes_newer_whole_group() {
        let local = stats("t1", 3, 0, 100);
        let remote = stats("t1", 0, 2, 200);
        let merged = merge_stats(Some(&local), Some(&remote)).unwrap();
        // 整组覆盖：不能出现 played=3 + skip=2 这种拼接态
        assert_eq!(merged, remote);

        // 时间相同本地优先，避免跨端 flush 反复翻转
        let same_time = stats("t1", 9, 1, 200);
        assert_eq!(merge_stats(Some(&same_time), Some(&remote)).unwrap(), same_time);

        // 单侧为空
        assert_eq!(merge_stats(Some(&local), None).unwrap(), local);
        assert_eq!(merge_stats(None, Some(&remote)).unwrap(), remote);
        assert!(merge_stats(None, None).is_none());
    }

    #[test]
    fn zero_played_precedes_one() {
        let fresh = stats("a", 0, 0, 1);
        let once = stats("b", 1, 0, 1);
        assert_eq!(compare_candidate(&fresh, &once), Ordering::Less);
    }

    #[test]
    fn skip_weight_is_half_and_secondary() {
        // played 相同时，skip 越大越靠后；权重 0.5 使其影响弱于 played +1
        let no_skip = stats("a", 1, 0, 1);
        let one_skip = stats("b", 1, 1, 1);
        let two_skip = stats("c", 1, 2, 1);
        assert_eq!(compare_candidate(&no_skip, &one_skip), Ordering::Less);
        assert_eq!(compare_candidate(&one_skip, &two_skip), Ordering::Less);
        assert_eq!(SKIP_WEIGHT, 0.5);
        // skip 权重 0.5 < played 差值 1：一次跳过不应把歌压到"播过一次"之后
        let skipped_once = stats("d", 0, 1, 1);
        let played_once = stats("e", 1, 0, 1);
        assert_eq!(compare_candidate(&skipped_once, &played_once), Ordering::Less);
    }

    #[test]
    fn stable_hash_is_deterministic_across_devices() {
        // 同一 canonical_id 必须恒定；不同 id 不应轻易碰撞
        assert_eq!(stable_hash("song::abc"), stable_hash("song::abc"));
        assert_ne!(stable_hash("song::abc"), stable_hash("song::abd"));
        // tie-break 确定性：played/skip 全同的两条，顺序只由 hash 决定，且可逆一致
        let a = stats("song::abc", 1, 1, 1);
        let b = stats("song::abd", 1, 1, 1);
        let ab = compare_candidate(&a, &b);
        let ba = compare_candidate(&b, &a);
        assert_eq!(ab, ba.reverse());
        assert_ne!(ab, Ordering::Equal);
    }

    #[test]
    fn fallback_oldest_when_all_played() {
        let pool = [stats("a", 2, 0, 500), stats("b", 3, 0, 100), stats("c", 1, 0, 900)];
        assert!(all_played(&pool));
        let mut sorted = pool.clone();
        sorted.sort_by(fallback_oldest);
        // 最久未更新的 b(100) 排最前，最新的 c(900) 排最后
        assert_eq!(sorted[0].canonical_id, "b");
        assert_eq!(sorted[2].canonical_id, "c");
    }

    #[test]
    fn empty_and_partial_pool_fallback() {
        // 空表回落：不触发全库回落，不 panic
        assert!(!all_played(&[]));
        // 部分未播：正常排序键生效（0 优于 1）
        let pool = [stats("a", 1, 0, 1), stats("b", 0, 0, 1)];
        assert!(!all_played(&pool));
        let mut sorted = pool.clone();
        sorted.sort_by(compare_candidate);
        assert_eq!(sorted[0].canonical_id, "b");
    }
}
