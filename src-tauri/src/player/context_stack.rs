//! 实验室·无网同步续播：内存态播放上下文栈
//!
//! ## 为什么需要
//!
//! 冷却按 `context_key` 隔离（切歌单即失效）是用户明确的决策。但它引出一个
//! 新问题：切走再切回原歌单时，**原来的播放位置也丢了** —— 当前实现里
//! `PlayerHandle::play_once` 一旦收到新的 `PlayContext` 就整体替换
//! `self.context` + `self.index`，旧上下文无处安放。
//!
//! 用户需求原文：「如果后回退机制更好，就是固化一个播放列表，这个列表可以别持久化，
//! 切换了，还能切回来继续原来得位置播放就更好了。」
//!
//! ## 设计
//!
//! - **仅内存，不持久化** —— 用户明确"可以不持久化"。避免重启后恢复一个陈旧队列，
//!   也避免与既有 `apply_pending_restore`（启动恢复）的职责冲突。
//! - **容量上限 + LRU 淘汰** —— 防止长时间使用后内存无界增长。
//! - **按 `context_key` 复用** —— 再次进入同一歌单时命中已有层，恢复其位置；
//!   进入新歌单则压入新层。
//!
//! ## 与冷却的关系
//!
//! 上下文栈**只管位置恢复**，不管冷却判定。两者解耦：
//! 冷却按 `context_key` 隔离（切走即失效），位置由栈负责（切回可续播）。

use std::collections::VecDeque;

use super::state::{PlayContext, PlayMode};

/// 上下文栈容量上限（超出后淘汰最久未更新的一层）
pub const CONTEXT_STACK_CAPACITY: usize = 10;

/// 栈中的一层：某个播放上下文的快照
#[derive(Debug, Clone)]
pub struct ContextStackEntry {
    /// 上下文稳定标识（如 `playlist:{id}`）
    pub context_key: String,
    /// 完整上下文（曲目列表等）
    pub context: PlayContext,
    /// 离开时的曲目下标
    pub index: usize,
    /// 离开时的播放位置（毫秒）
    pub position_ms: u64,
    /// 离开时的播放模式
    pub mode: PlayMode,
    /// 最后更新时间（Unix 毫秒）
    pub updated_at: i64,
}

/// 内存态上下文栈（LRU）
#[derive(Debug, Default)]
pub struct ContextStack {
    entries: VecDeque<ContextStackEntry>,
}

impl ContextStack {
    /// 新建空栈
    pub fn new() -> Self {
        Self {
            entries: VecDeque::new(),
        }
    }

    /// 当前层数
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 全部条目（只读快照，供遍历裁剪）
    pub fn entries(&self) -> Vec<ContextStackEntry> {
        self.entries.iter().cloned().collect()
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 查找某上下文的快照（不改变 LRU 顺序）。
    ///
    /// 返回的引用仅在本次调用内有效；调用方若要长期持有应 `.clone()`。
    pub fn get(&self, context_key: &str) -> Option<&ContextStackEntry> {
        self.entries.iter().find(|e| e.context_key == context_key)
    }

    /// 记录（或更新）一个上下文的快照。
    ///
    /// - 若栈中已有同 `context_key` 的层 → 就地更新（保留原位置信息，除非调用方覆盖）；
    /// - 否则 → 压入新层；
    /// - 超出容量 → 淘汰最久未更新的一层（队首）。
    ///
    /// `updated_at` 用于 LRU 排序；传 0 表示"现在"由调用方决定（通常传当前毫秒）。
    pub fn remember(&mut self, entry: ContextStackEntry) {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.context_key == entry.context_key)
        {
            // 同 key：更新位置与时间（调用方可能已经推进了播放进度）
            existing.index = entry.index;
            existing.position_ms = entry.position_ms;
            existing.mode = entry.mode;
            existing.updated_at = entry.updated_at;
            existing.context = entry.context;
            self.touch(&entry.context_key);
            return;
        }

        self.entries.push_back(entry);
        while self.entries.len() > CONTEXT_STACK_CAPACITY {
            // 淘汰最久未更新的一层
            let oldest = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.updated_at)
                .map(|(i, _)| i);
            if let Some(i) = oldest {
                self.entries.remove(i);
            } else {
                break;
            }
        }
    }

    /// 把某层移到队尾（标记为最近使用）
    fn touch(&mut self, context_key: &str) {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.context_key == context_key)
        {
            if let Some(entry) = self.entries.remove(pos) {
                self.entries.push_back(entry);
            }
        }
    }

    /// 移除某上下文（曲库变更导致其失效时调用）
    pub fn forget(&mut self, context_key: &str) {
        self.entries.retain(|e| e.context_key != context_key);
    }

    /// 清空（曲库整体重建时调用）
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::state::PlayContextSource;

    fn ctx(source: PlayContextSource, id: Option<&str>) -> PlayContext {
        PlayContext {
            source,
            source_id: id.map(|s| s.to_string()),
            track_ids: vec!["t1".to_string(), "t2".to_string()],
            remote_only: Vec::new(),
            played: Vec::new(),
            start_index: None,
        }
    }

    fn entry(key: &str, index: usize, position_ms: u64, updated_at: i64) -> ContextStackEntry {
        ContextStackEntry {
            context_key: key.to_string(),
            context: ctx(PlayContextSource::Playlist, Some(key)),
            index,
            position_ms,
            mode: PlayMode::Shuffle,
            updated_at,
        }
    }

    #[test]
    fn new_stack_is_empty() {
        let stack = ContextStack::new();
        assert!(stack.is_empty());
        assert_eq!(stack.len(), 0);
    }

    #[test]
    fn remember_then_get_restores_position() {
        let mut stack = ContextStack::new();
        stack.remember(entry("playlist:a", 3, 120_000, 1000));

        let found = stack.get("playlist:a").expect("应命中");
        assert_eq!(found.index, 3);
        assert_eq!(found.position_ms, 120_000);
        assert_eq!(found.mode, PlayMode::Shuffle);
    }

    #[test]
    fn same_key_updates_in_place_without_growing() {
        let mut stack = ContextStack::new();
        stack.remember(entry("playlist:a", 1, 10_000, 1000));
        stack.remember(entry("playlist:a", 5, 50_000, 2000));

        assert_eq!(stack.len(), 1, "同 key 应就地更新");
        let found = stack.get("playlist:a").unwrap();
        assert_eq!(found.index, 5);
        assert_eq!(found.position_ms, 50_000);
        assert_eq!(found.updated_at, 2000);
    }

    #[test]
    fn different_keys_stack_up() {
        let mut stack = ContextStack::new();
        stack.remember(entry("playlist:a", 1, 10_000, 1000));
        stack.remember(entry("playlist:b", 2, 20_000, 2000));
        stack.remember(entry("album:c", 3, 30_000, 3000));

        assert_eq!(stack.len(), 3);
        assert!(stack.get("playlist:a").is_some());
        assert!(stack.get("playlist:b").is_some());
        assert!(stack.get("album:c").is_some());
    }

    #[test]
    fn capacity_limit_evicts_oldest() {
        let mut stack = ContextStack::new();
        for i in 0..CONTEXT_STACK_CAPACITY {
            stack.remember(entry(&format!("k{i}"), i, 0, i as i64));
        }
        assert_eq!(stack.len(), CONTEXT_STACK_CAPACITY);

        // 再加一层 → 淘汰最旧（k0）
        stack.remember(entry("k_new", 0, 0, 9999));
        assert_eq!(stack.len(), CONTEXT_STACK_CAPACITY);
        assert!(stack.get("k0").is_none(), "最旧的一层应被淘汰");
        assert!(stack.get("k_new").is_some());
    }

    #[test]
    fn touching_makes_entry_survive_eviction() {
        let mut stack = ContextStack::new();
        stack.remember(entry("k0", 0, 0, 0));
        stack.remember(entry("k1", 1, 0, 1));
        // 再次访问 k0 → 它成为最近使用
        stack.remember(entry("k0", 0, 0, 100));

        for i in 2..CONTEXT_STACK_CAPACITY {
            stack.remember(entry(&format!("k{i}"), i, 0, 200 + i as i64));
        }
        assert!(stack.get("k0").is_some(), "最近使用的层不应被淘汰");
    }

    #[test]
    fn forget_removes_entry() {
        let mut stack = ContextStack::new();
        stack.remember(entry("playlist:a", 1, 0, 1));
        stack.forget("playlist:a");
        assert!(stack.get("playlist:a").is_none());
        assert!(stack.is_empty());
    }

    #[test]
    fn clear_empties_stack() {
        let mut stack = ContextStack::new();
        stack.remember(entry("playlist:a", 1, 0, 1));
        stack.clear();
        assert!(stack.is_empty());
    }

    #[test]
    fn missing_key_returns_none() {
        let stack = ContextStack::new();
        assert!(stack.get("nope").is_none());
    }
}
