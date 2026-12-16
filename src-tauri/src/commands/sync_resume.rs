//! 实验室·无网同步续播：命令层
//!
//! ## 门控
//!
//! 能力随正式包编入，是否生效由 `config.lab.features["sync-resume"]`
//! **运行时**门控：用户在实验室面板打开开关即可生效，无需重新构建。
//!
//! **关闭时行为与历史版本完全一致** —— 播放器侧的冷却标记为空，
//! 洗牌退化为纯 Fisher-Yates 随机（见 `player/shuffle.rs`）。
//!
//! ## 锁顺序
//!
//! 本模块严格遵守 **player → library → player** 的单向顺序：
//! 先取 `player` 锁读取上下文（立即释放），再取 `library` 锁读事件（立即释放），
//! 最后取 `player` 锁注入状态。绝不出现「持 player 锁时去取 library 锁」的情况，
//! 避免与播放线程（持 player 锁）形成死锁。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tauri::{AppHandle, State};

use crate::error::AppResult;
use crate::library::history::{
    collect_cooldown_marks, daily_completed_rate, effective_cooldown_days, CooldownPolicy,
    CooldownScope,
};
use crate::AppState;

/// 与 `src/lab/registry.ts` 的功能 id 必须一致
pub const LAB_ID: &str = "sync-resume";

/// 播放事件保留期（天）
pub const RETENTION_DAYS: i64 = 180;

/// 统计每日播放速率的回看窗口（天）
const RATE_WINDOW_DAYS: i64 = 30;

/// 读取单曲时最多拉取的事件条数（防止极端情况下拉取过多行）
const MAX_EVENTS_PER_TRACK: i64 = 200;

/// 播放事件的自增序号（保证 `event_id` 全局唯一）
static EVENT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 保存在 `config.lab.settings["sync-resume"]` 中的策略
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncResumePolicySaved {
    /// 是否启用自适应冷却（按曲库规模计算天数）
    pub adaptive: bool,
    /// 自适应关闭时的固定冷却天数
    pub fixed_days: u32,
    /// 冷却作用域：`context`（上下文隔离，默认）/ `global`（全局）
    pub scope: String,
    /// 判定"有效播完"的最小收听时长（毫秒）
    pub min_played_ms: u64,
}

impl Default for SyncResumePolicySaved {
    fn default() -> Self {
        Self {
            adaptive: true,
            fixed_days: 30,
            scope: "context".to_string(),
            min_played_ms: 30_000,
        }
    }
}

impl SyncResumePolicySaved {
    fn scope_enum(&self) -> CooldownScope {
        CooldownScope::parse(&self.scope)
    }
}

/// 无网同步续播策略的对外 DTO（camelCase，与前端类型对齐）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResumePolicyDto {
    /// 是否启用自适应冷却
    pub adaptive: bool,
    /// 自适应关闭时的固定冷却天数
    pub fixed_days: u32,
    /// 冷却作用域
    pub scope: String,
    /// 判定"有效播完"的最小收听时长（毫秒）
    pub min_played_ms: u64,
    /// 实际生效的冷却天数（按当前上下文规模算出的结果）
    pub effective_days: u32,
    /// 当前上下文的曲目数
    pub context_track_count: usize,
    /// 近 30 天平均每天有效播完的曲目数
    pub daily_completed_rate: f64,
}

/// 单曲冷却状态
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResumeTrackStatus {
    /// 是否处于冷却中
    pub in_cooldown: bool,
    /// 最近一次有效播完的时刻（Unix 毫秒）
    pub last_played_at: Option<i64>,
    /// 当前生效的冷却天数
    pub effective_days: u32,
}

/// 读取当前无网同步续播策略与自适应计算结果，并刷新播放器的冷却标记。
#[tauri::command]
pub fn sync_resume_policy(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<SyncResumePolicyDto> {
    let _ = app;
    refresh_policy(&state)
}

/// 冷却计算结果（纯函数产物，便于单测与复用）
#[derive(Debug, Clone)]
pub struct CooldownComputation {
    /// 实际生效的冷却天数
    pub effective_days: u32,
    /// 处于冷却期的曲目 → 最近一次有效播完时刻
    pub marks: HashMap<String, i64>,
    /// 近 30 天平均每天有效播完的曲目数
    pub daily_rate: f64,
}

/// 计算冷却天数与冷却标记（**纯函数**，不碰 IO / 全局状态）。
///
/// 参数：
/// - `saved`：已保存的策略
/// - `events`：候选播放事件（调用方负责按作用域取数）
/// - `context_key`：当前播放上下文标识
/// - `context_track_count`：当前上下文的曲目数（自适应天数的分母）
/// - `now_ms`：当前时刻（Unix 毫秒）
pub fn compute_cooldown(
    saved: &SyncResumePolicySaved,
    events: &[crate::library::history::PlayEvent],
    context_key: &str,
    context_track_count: usize,
    now_ms: i64,
) -> CooldownComputation {
    let scope = saved.scope_enum();
    let rate = daily_completed_rate(events, saved.min_played_ms, RATE_WINDOW_DAYS);
    let effective = effective_cooldown_days(
        &CooldownPolicy {
            adaptive: saved.adaptive,
            fixed_days: saved.fixed_days,
            scope,
            min_played_ms: saved.min_played_ms,
        },
        context_track_count,
        rate,
    );
    let marks = collect_cooldown_marks(
        events,
        context_key,
        now_ms,
        effective,
        scope,
        saved.min_played_ms,
    );
    CooldownComputation {
        effective_days: effective,
        marks,
        daily_rate: rate,
    }
}

/// 重算策略并把冷却标记注入播放器（内部实现，不依赖 `State` 生命周期）。
///
/// 可跨线程调用（`lab_set_feature` 的后台任务里用）。
pub fn refresh_policy(state: &AppState) -> AppResult<SyncResumePolicyDto> {
    // ① player 锁：读当前上下文（立即释放）
    let (context_key, track_count) = {
        let player = state.player.lock().unwrap_or_else(|e| e.into_inner());
        match player.current_context() {
            Some(ctx) => (ctx.context_key(), ctx.track_ids.len()),
            None => ("library:__all__".to_string(), 0),
        }
    };

    // ② config 锁：读策略（立即释放）
    let saved: SyncResumePolicySaved = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.lab
            .settings
            .get(LAB_ID)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    };

    // ③ library 锁：读事件（立即释放）。
    // `global` 作用域下冷却跨上下文生效 ⇒ 必须取全部上下文的事件；
    // 否则切到别的歌单就"不冷却"，与全局作用域语义相悖。
    let since = chrono::Utc::now().timestamp_millis() - RATE_WINDOW_DAYS * 86_400_000;
    let scope = saved.scope_enum();
    let events = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        match scope {
            CooldownScope::Context => library.play_events_in_context(&context_key, since)?,
            CooldownScope::Global => library.play_events_all_contexts(since)?,
        }
    };

    let now = chrono::Utc::now().timestamp_millis();
    let computed = compute_cooldown(&saved, &events, &context_key, track_count, now);

    // N-03 阶段 2：全库统计快照与冷却标记同一时机刷新，供洗牌排序键使用。
    let stats = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.all_playback_stats()
    };

    // ④ player 锁：注入冷却标记与策略（立即释放）
    {
        let mut player = state.player.lock().unwrap_or_else(|e| e.into_inner());
        // 同步功能开关状态：关闭时清空标记与上下文栈（行为回归历史版本）
        let enabled = {
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            cfg.lab.is_enabled(LAB_ID)
        };
        // 先设开关（关闭时会清空 marks 与上下文栈），再注入 —— 顺序不可颠倒
        player.set_sync_resume_enabled(enabled);
        if enabled {
            player.set_cooldown_marks(computed.marks);
            player.set_cooldown_policy(computed.effective_days, scope);
            player.set_playback_stats(stats);
        }
    }
    Ok(SyncResumePolicyDto {
        adaptive: saved.adaptive,
        fixed_days: saved.fixed_days,
        scope: saved.scope,
        min_played_ms: saved.min_played_ms,
        effective_days: computed.effective_days,
        context_track_count: track_count,
        daily_completed_rate: computed.daily_rate,
    })
}

/// 保存无网同步续播策略（存于 `config.lab.settings["sync-resume"]`）。
#[tauri::command]
pub fn sync_resume_policy_save(
    state: State<'_, AppState>,
    adaptive: Option<bool>,
    fixed_days: Option<u32>,
    scope: Option<String>,
    min_played_ms: Option<u64>,
) -> AppResult<()> {
    let current: SyncResumePolicySaved = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.lab
            .settings
            .get(LAB_ID)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    };

    let next = SyncResumePolicySaved {
        adaptive: adaptive.unwrap_or(current.adaptive),
        fixed_days: fixed_days.unwrap_or(current.fixed_days).clamp(1, 365),
        scope: scope.unwrap_or(current.scope),
        min_played_ms: min_played_ms.unwrap_or(current.min_played_ms).max(1),
    };

    {
        let mut cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let value = serde_json::to_value(&next).map_err(|e| {
            crate::error::AppError::Config(format!("序列化无网同步续播策略失败: {e}"))
        })?;
        cfg.lab.settings.insert(LAB_ID.to_string(), value);
        cfg.save(&state.config_path)?;
    }

    // 保存后立即重算并注入
    let _ = refresh_policy(&state);
    Ok(())
}

/// 记录一次播放（供前端在曲目播完后上报）。
///
/// `completed` = 是否自然播完；`played_ms` = 实际收听时长；
/// `bypass` = 是否用户显式点播（显式意图优先，不抑制自动选曲）。
#[tauri::command]
pub fn sync_resume_record_play(
    app: AppHandle,
    state: State<'_, AppState>,
    track_id: String,
    played_ms: u64,
    completed: bool,
    bypass: Option<bool>,
    // W-06：前端持有的稳定事件 id（5s 定时落盘复用同一行）；
    // 缺省时由后端生成（老调用方 / 最终收口未带 id 的场景）。
    event_id: Option<String>,
) -> AppResult<()> {
    let _ = app;

    // ① player 锁：读上下文标识（立即释放）
    let context_key = {
        let player = state.player.lock().unwrap_or_else(|e| e.into_inner());
        player
            .current_context()
            .map(|c| c.context_key())
            .unwrap_or_else(|| "library:__all__".to_string())
    };

    // ② library 锁：写事件（立即释放）
    let now = chrono::Utc::now().timestamp_millis();
    // 事件 id 必须全局唯一：`INSERT OR REPLACE` 以 event_id 为主键，
    // 同一毫秒内的两次写入若 id 相同会互相覆盖、丢失一条播放记录。
    // 用「毫秒时间戳 + 单调递增序号」保证唯一且保持大致时序。
    let seq = EVENT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let event_id = event_id.unwrap_or_else(|| format!("{}-{:x}-{}", now, seq, track_id));
    {
        let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.open_play_event(
            &event_id,
            &track_id,
            &context_key,
            now,
            bypass.unwrap_or(false),
        )?;
        library.close_play_event(&event_id, now, played_ms, completed)?;
    }

    // ③ 重新计算并注入冷却标记（新事件可能让某些曲目进入冷却）
    let _ = refresh_policy(&state);
    Ok(())
}

/// 裁剪过期的播放事件（保留期 180 天）
#[tauri::command]
pub fn sync_resume_prune(state: State<'_, AppState>) -> AppResult<usize> {
    let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    library.prune_play_events(RETENTION_DAYS)
}

/// 查询某曲目的冷却状态（供 UI 展示"为什么这首被延后"）。
#[tauri::command]
pub fn sync_resume_track_status(
    state: State<'_, AppState>,
    track_id: String,
) -> AppResult<SyncResumeTrackStatus> {
    // ① player 锁：读上下文与生效作用域（立即释放）
    let (context_key, effective_days, scope) = {
        let player = state.player.lock().unwrap_or_else(|e| e.into_inner());
        let ctx_key = player
            .current_context()
            .map(|c| c.context_key())
            .unwrap_or_else(|| "library:__all__".to_string());
        (ctx_key, player.cooldown_days(), player.cooldown_scope())
    };

    // ② config 锁：读最小收听时长（立即释放）。
    // 必须取用户实际保存的值，不能硬编码默认值 —— 否则用户在 UI 调整了
    // 「有效收听时长」后，本命令仍按旧阈值判定冷却状态，与实际注入播放器的
    // 冷却标记不一致（UI 显示「未冷却」但实际被延后）。
    let min_played_ms = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.lab
            .settings
            .get(LAB_ID)
            .and_then(|v| serde_json::from_value::<SyncResumePolicySaved>(v.clone()).ok())
            .unwrap_or_default()
            .min_played_ms
    };

    // ③ library 锁：读事件（立即释放）
    let events = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.play_events_for_track(&track_id, MAX_EVENTS_PER_TRACK)?
    };

    let now = chrono::Utc::now().timestamp_millis();
    let marks = collect_cooldown_marks(
        &events,
        &context_key,
        now,
        effective_days,
        scope,
        min_played_ms,
    );
    Ok(SyncResumeTrackStatus {
        in_cooldown: marks.contains_key(&track_id),
        last_played_at: marks.get(&track_id).copied(),
        effective_days,
    })
}

// 运行时链路的集成测试（拆到独立文件，避免主文件过长）
#[cfg(test)]
#[path = "sync_resume_tests.rs"]
mod tests;
