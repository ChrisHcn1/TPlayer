//! 播放状态机：管理当前播放状态、队列上下文、自动连播、事件推送
//! 位置追踪由本状态机负责（引擎线程不回传位置），通过 Instant 计时。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use rand::Rng;
use tauri::{AppHandle, Emitter, Manager};

use crate::error::{AppError, AppResult};
use crate::library::identity::canonical_id_from_track;
use crate::library::models::Track;
use crate::library::playback_stats::{bump, PlaybackStats};

use super::context_stack::{ContextStack, ContextStackEntry};
use super::engine::{spawn_engine, EngineCapabilities, EngineHandle, EqConfig};
use super::persist::{self, PersistedPlayback};
use super::shuffle::{
    build_round_order_deferred, build_round_order_deferred_avoiding,
    build_round_order_deferred_avoiding_with_stats, build_round_order_deferred_with_stats,
    CooldownMark, PlaybackMark,
};
use super::state::{
    PlayContext, PlayMode, PlaybackEvent, PlaybackSnapshot, PlaybackStatus, SleepTimerStatus,
};
use crate::library::history::CooldownScope;

/// 播放中持久化节流的间隔（毫秒）：最多丢失 5s 进度
const STATE_SAVE_INTERVAL_MS: u64 = 5000;

/// 进度事件推送间隔。
///
/// 过去时钟每 50ms 就 emit 一次 Progress（20Hz），前端每次都要跑一遍 Vue
/// 响应式更新、歌词行计算、播放条重绘；移动端这是持续唤醒 CPU 的主要来源。
/// 进度条 4Hz 已完全平滑，而自动连播换曲判定仍由 50ms 的 tick 独立保证精度。
const PROGRESS_EMIT_INTERVAL_MS: u64 = 250;

/// 后台进度推送间隔：WebView 不可见时 4Hz 刷新毫无意义，1Hz 校正足够
/// （原生 MediaSession / 悬浮歌词按墙钟自行外推，回到前台立即恢复 4Hz）。
const BACKGROUND_PROGRESS_EMIT_INTERVAL_MS: u64 = 1000;

/// 应用可见性：由前端 visibilitychange / blur / Android 生命周期下发，
/// 桌面端再叠加窗口事件（最小化 / 隐藏到托盘）判定。
/// 只影响渲染与跨进程通信频率，播放状态机与音频线程完全不依赖它。
static APP_BACKGROUNDED: AtomicBool = AtomicBool::new(false);
/// 窗口仍可见但失焦（桌面多窗口场景）：只降频，不挂起频谱。
static APP_UNFOCUSED: AtomicBool = AtomicBool::new(false);
/// 主窗口被系统隐藏（最小化 / 隐藏到托盘）：由桌面窗口事件维护。
/// 优先级高于前端上报——WebView 在最小化时可能不派发 DOM 事件，
/// 只靠前端上报会漏掉「已经进后台」这一刻，后端就会继续 4Hz 推送进度。
static WINDOW_HIDDEN: AtomicBool = AtomicBool::new(false);

/// 设置应用前后台 / 焦点状态（前端上报）。
/// - 真正后台：降低 Progress 推送频率并挂起 FFT（原 lab_set_visualizer_suspended）；
/// - 仅失焦：只降低 Progress 推送频率，用户仍在看播放器时频谱照常工作。
pub fn set_app_backgrounded(backgrounded: bool, unfocused: Option<bool>) {
    let hidden_by_window = WINDOW_HIDDEN.load(Ordering::Relaxed);
    let backgrounded = backgrounded || hidden_by_window;
    APP_BACKGROUNDED.store(backgrounded, Ordering::Relaxed);
    APP_UNFOCUSED.store(
        unfocused.unwrap_or(false) && !hidden_by_window,
        Ordering::Relaxed,
    );
    super::engine::VIZ_SUSPENDED.store(backgrounded, Ordering::Relaxed);
}

/// 桌面端窗口事件专用：按窗口的真实状态设置前后台 / 焦点。
///
/// - `hidden` = 最小化或隐藏到托盘：真正后台，推送降频并挂起 FFT；
/// - `focused` = 窗口是否有焦点：仅失焦时只降频，频谱照常。
pub fn set_window_visibility(hidden: bool, focused: bool) {
    WINDOW_HIDDEN.store(hidden, Ordering::Relaxed);
    APP_BACKGROUNDED.store(hidden, Ordering::Relaxed);
    APP_UNFOCUSED.store(!hidden && !focused, Ordering::Relaxed);
    super::engine::VIZ_SUSPENDED.store(hidden, Ordering::Relaxed);
}

/// 非播放态的时钟步进。停止 / 暂停时没有位置变化，无需 50ms 唤醒，
/// 放宽到 500ms 后仍能在恢复播放时立即由命令驱动的 tick 校正。
const IDLE_CLOCK_INTERVAL_MS: u64 = 500;

/// 播放态的时钟步进：自动连播的换曲判定精度直接决定续播间隔。
const ACTIVE_CLOCK_INTERVAL_MS: u64 = 50;

/// 一次播放操作中连续跳过无法播放曲目的上限（避免全队列不可播时长时间静默尝试）
const MAX_AUTO_SKIP: usize = 20;

/// 连续"异常秒切"多少首后判定解码链路不可用并停止（解码器缺失/批量损坏时避免无声快进）
const ABRUPT_END_LIMIT: usize = 8;

/// 后台 ReplayGain 响度分析的最大并发数：限制同时运行的 ffmpeg 全文件读取进程，
/// 避免快速连播未分析曲目时瞬间 fan-out 数十个 ffmpeg 拖垮整机。
const MAX_RG_CONCURRENT: usize = 4;

/// 分析并发信号量（计数 + 条件变量实现，std 无内置 Semaphore）。
struct RgSemaphore {
    permits: Mutex<usize>,
    cv: Condvar,
}
impl RgSemaphore {
    const fn new(permits: usize) -> Self {
        Self {
            permits: Mutex::new(permits),
            cv: Condvar::new(),
        }
    }
    fn acquire(&self) {
        let mut g = self.permits.lock().unwrap_or_else(|e| e.into_inner());
        while *g == 0 {
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        *g -= 1;
    }
    fn release(&self) {
        let mut g = self.permits.lock().unwrap_or_else(|e| e.into_inner());
        *g += 1;
        self.cv.notify_one();
    }
}
static RG_SEM: RgSemaphore = RgSemaphore::new(MAX_RG_CONCURRENT);
/// 进行中的分析（按 track_id 去重，避免同一首在分析中再次被触发重复拉起 ffmpeg）。
static RG_INFLIGHT: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();

/// 自动连播预加载提前量（毫秒）：当前曲剩余时长小于该值时提前预解码下一曲
const PRELOAD_LEAD_MS: u64 = 3000;

/// 睡眠定时器内部状态
struct SleepTimer {
    /// 到期时刻（Unix epoch 毫秒）
    ends_at_epoch_ms: u64,
    /// 到期后播完当前曲目才停止（否则到期立即暂停）
    wait_track_end: bool,
    /// 已到期：wait_track_end 模式下等待当前曲播完
    fired: bool,
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 播放器句柄：封装引擎与状态机，命令层通过它操作播放
/// ReplayGain 模式：true = 专辑级（整专辑同参考增益），false = 单曲级。
/// 由设置保存/加载时同步；AtomicBool 让热路径无锁读取。
static REPLAYGAIN_ALBUM_MODE: AtomicBool = AtomicBool::new(false);

/// 同步 ReplayGain 模式到播放器（设置保存/加载后调用）。
pub fn set_replaygain_album_mode(album: bool) {
    REPLAYGAIN_ALBUM_MODE.store(album, Ordering::Relaxed);
}

pub struct PlayerHandle {
    engine: EngineHandle,
    pub snapshot: PlaybackSnapshot,
    context: Option<PlayContext>,
    index: usize,
    /// 随机播放的洗牌排列（队列下标的 Fisher-Yates 排列）。
    /// 空 = 未生成（非随机模式或队列已变更待重建）；长度与队列不一致时按需重建。
    /// 只存下标不存 id：队列内容变化（增删/remap）时无需同步，长度不符即重建。
    shuffle_order: Vec<usize>,
    /// 全部曲目缓存（按 ID 索引），供 next/previous/自动连播查找文件路径
    track_map: HashMap<String, Track>,
    /// 位置计时
    position_offset_ms: u64,
    play_started_at: Option<Instant>,
    /// 最近一次拖动的时刻。独占输出 seek 需要重建解码源，起播瞬间 sink 可能短暂
    /// 报告"已排空"，若不设宽限会被误判为播完而跳到下一首。
    last_seek_at: Option<Instant>,
    is_paused: bool,
    /// 播放状态持久化文件路径（playback_state.json）
    persist_path: Option<PathBuf>,
    /// 按曲目续播位置文件路径（track_positions.json，与 persist_path 同目录）
    positions_path: Option<PathBuf>,
    /// 按曲目记忆的播放位置（trackId → 毫秒）：再次播放同一曲目时精准接续
    track_positions: HashMap<String, u64>,
    /// 位置表是否有未落盘的变更（随 save_state 节流落盘）
    positions_dirty: bool,
    /// 待恢复的断点（set_persist_path 时加载，apply_pending_restore 消费）
    pending_restore: Option<PersistedPlayback>,
    /// 上次持久化时间（tick 节流用）
    last_state_save: Instant,
    /// 上次推送 Progress 事件的时间（进度事件节流用）
    last_progress_emit: Instant,
    /// 恢复断点后引擎尚未装载曲目：首次 resume/seek 需先装载再定位
    needs_engine_load: bool,
    /// 连续"异常秒切"次数（sink 提前排空，如解码器缺失）；达到阈值停止并报错，
    /// 避免整张专辑的曲目被无声快速跳过
    abrupt_end_streak: usize,
    /// 已预解码到引擎待命链路的下一曲 id（P2 自动连播预加载）
    preloaded_track_id: Option<String>,
    /// 最近一次尝试预加载的曲目 id（成功/失败都记录，避免时钟重复尝试）
    preload_attempted: Option<String>,
    /// 交叉淡化开关：自动连播时按淡出时长提前换曲，与手动切歌体验一致
    crossfade_enabled: bool,
    /// 交叉淡化时长（ms）
    crossfade_ms: u64,
    /// 自动连播本次是否走无间隙（前端按同专辑连续曲目判定后下发）
    gapless_active: bool,
    /// 睡眠定时器（None = 未启用）
    sleep_timer: Option<SleepTimer>,
    /// AB 循环区间（毫秒，A < B）；到 B 点自动跳回 A 点。None = 未启用
    ab_loop: Option<(u64, u64)>,
    /// 请求的输出模式（共享 / 独占）。仅用于连播换曲策略：
    /// 独占端换源无法让新旧两路信号重叠，不能提前淡出换曲。
    output_mode: crate::player::OutputMode,
    /// 实验室·无网同步续播总开关：关闭时冷却与上下文栈完全失效，行为回归历史版本。
    sync_resume_enabled: bool,
    /// 处于冷却中的曲目（trackId → 最近一次有效播完的 Unix 毫秒）
    cooldown_marks: HashMap<String, i64>,
    /// 播放次数统计（canonical_id → 四元组），由命令层在策略刷新时注入。
    /// 本状态机只持有内存副本用于洗牌排序，落库统一走 record_playback_stat。
    playback_stats: HashMap<String, PlaybackStats>,
    /// 当前生效的冷却天数
    cooldown_days: u32,
    /// 当前冷却作用域
    cooldown_scope: CooldownScope,
    /// 上下文栈：切走再切回时恢复位置（仅内存，不持久化）
    context_stack: ContextStack,
}

impl PlayerHandle {
    pub fn new(engine: EngineHandle) -> Self {
        Self {
            engine,
            snapshot: PlaybackSnapshot::default(),
            context: None,
            index: 0,
            shuffle_order: Vec::new(),
            track_map: HashMap::new(),
            position_offset_ms: 0,
            play_started_at: None,
            last_seek_at: None,
            is_paused: false,
            persist_path: None,
            positions_path: None,
            track_positions: HashMap::new(),
            positions_dirty: false,
            pending_restore: None,
            last_state_save: Instant::now(),
            last_progress_emit: Instant::now(),
            needs_engine_load: false,
            abrupt_end_streak: 0,
            preloaded_track_id: None,
            preload_attempted: None,
            // 与前端设置默认值一致（设置 → 播放 → 交叉淡化：启用、1s）
            crossfade_enabled: true,
            crossfade_ms: 1000,
            gapless_active: false,
            sleep_timer: None,
            ab_loop: None,
            output_mode: crate::player::OutputMode::Shared,
            sync_resume_enabled: false,
            cooldown_marks: HashMap::new(),
            playback_stats: HashMap::new(),
            cooldown_days: 0,
            cooldown_scope: CooldownScope::Context,
            context_stack: ContextStack::new(),
        }
    }

    // ——— 实验室·无网同步续播：冷却与上下文栈 ———

    /// 同步续播总开关。关闭时清空冷却标记与上下文栈，行为与历史版本一致。
    pub fn set_sync_resume_enabled(&mut self, enabled: bool) {
        if self.sync_resume_enabled == enabled {
            return;
        }
        self.sync_resume_enabled = enabled;
        if !enabled {
            self.cooldown_marks.clear();
            self.playback_stats.clear();
            self.cooldown_days = 0;
            self.cooldown_scope = CooldownScope::Context;
            self.context_stack.clear();
            self.shuffle_order.clear();
        }
    }

    /// 注入最新冷却标记（曲目 ID → 最近有效播完时刻）。
    pub fn set_cooldown_marks(&mut self, marks: HashMap<String, i64>) {
        self.cooldown_marks = marks;
        // 排列依赖冷却集：清空后由下一次 next_index 按新标记重建
        self.shuffle_order.clear();
    }

    /// 注入播放统计四元组（canonical_id 对齐，绝不使用对端文件路径）。
    pub fn set_playback_stats(&mut self, stats: Vec<PlaybackStats>) {
        self.playback_stats = stats
            .into_iter()
            .map(|s| (s.canonical_id.clone(), s))
            .collect();
        // 排列依赖统计键：清空后由下一次 next_index 按新统计重建
        self.shuffle_order.clear();
    }

    /// 注入冷却策略（天数 + 作用域）。
    pub fn set_cooldown_policy(&mut self, days: u32, scope: CooldownScope) {
        self.cooldown_days = days;
        self.cooldown_scope = scope;
    }

    pub fn cooldown_days(&self) -> u32 {
        self.cooldown_days
    }

    pub fn cooldown_scope(&self) -> CooldownScope {
        self.cooldown_scope
    }

    /// 冷却标记 → 当前队列下标（供延后洗牌使用）
    fn cooldown_marks_for_queue(&self) -> Vec<CooldownMark> {
        let Some(ctx) = self.context.as_ref() else {
            return Vec::new();
        };
        self.cooldown_marks
            .iter()
            .filter_map(|(id, ts)| {
                ctx.track_ids
                    .iter()
                    .position(|x| x == id)
                    .map(|index| CooldownMark {
                        index,
                        last_played_at: *ts,
                    })
            })
            .collect()
    }

    /// 队列曲目 → canonical_id。身份计算失败时退回本地 trackId，保证单端排序仍稳定。
    fn canonical_id_for_track_id(&self, track_id: &str) -> String {
        self.track_map
            .get(track_id)
            .and_then(canonical_id_from_track)
            .unwrap_or_else(|| track_id.to_string())
    }

    /// 播放统计 → 当前队列下标标记（供带统计键的洗牌使用）。
    fn playback_stats_for_queue(&self) -> Vec<PlaybackMark> {
        let Some(ctx) = self.context.as_ref() else {
            return Vec::new();
        };
        ctx.track_ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let canonical_id = self.canonical_id_for_track_id(id);
                let stats = self
                    .playback_stats
                    .get(&canonical_id)
                    .cloned()
                    .unwrap_or_else(|| PlaybackStats::new(canonical_id));
                PlaybackMark { index, stats }
            })
            .collect()
    }

    /// 记录一次收口：自然播完加 `played_count`，主动跳过加 `skip_count`。
    /// 落库与内存副本同步，随后让洗牌排列按新统计重建。
    fn record_playback_stat(&mut self, app: &AppHandle, track_id: &str, completed: bool) {
        if !self.sync_resume_enabled || track_id.is_empty() {
            return;
        }
        let canonical_id = self.canonical_id_for_track_id(track_id);
        let Some(state) = app.try_state::<crate::AppState>() else {
            return;
        };
        let Ok(library) = state.library.lock() else {
            return;
        };
        let current = library.playback_stats(&canonical_id);
        let stats = bump(
            current.as_ref(),
            &canonical_id,
            completed,
            now_epoch_ms() as i64,
        );
        if library.save_playback_stats(&stats).is_err() {
            return;
        }
        drop(library);
        self.playback_stats.insert(canonical_id, stats);
        self.shuffle_order.clear();
    }

    /// 交接窗口：当前曲目之后 `limit` 首（跨设备交接只用身份，不含路径）。
    pub fn handoff_window(&self, limit: usize) -> Vec<String> {
        let Some(ctx) = self.context.as_ref() else {
            return Vec::new();
        };
        let n = ctx.track_ids.len();
        if n == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(limit.min(n));
        // 随机模式按已生成的洗牌排列取后续；未生成时退回队列顺序。
        let order: Vec<usize> = if self.snapshot.mode == PlayMode::Shuffle
            && self.shuffle_order.len() == n
        {
            let start = self
                .shuffle_order
                .iter()
                .position(|&x| x == self.index)
                .unwrap_or(0);
            (0..n)
                .map(|step| self.shuffle_order[(start + 1 + step) % n])
                .collect()
        } else {
            (0..n).map(|step| (self.index + 1 + step) % n).collect()
        };
        for idx in order.into_iter().take(limit) {
            if let Some(id) = ctx.track_ids.get(idx) {
                out.push(id.clone());
            }
        }
        out
    }

    /// 从对端交接载荷接管播放：切换到目标曲目与上下文，并定位到对端进度。
    pub fn resume_from_peer(
        &mut self,
        track: &Track,
        context: PlayContext,
        position_ms: u64,
        playing: bool,
        app: &AppHandle,
    ) -> AppResult<()> {
        // resume_memory = false：以对端进度为准，不复用本机对这首歌的历史记忆
        self.play_once(track, Some(context), app, false, false)?;
        if position_ms > 0 {
            if let Err(err) = self.seek(position_ms) {
                crate::player::trace::log(format!(
                    "[sync] 接管后定位到 {}ms 失败: {err}",
                    position_ms
                ));
            }
        }
        if !playing {
            self.pause(app)?;
        }
        Ok(())
    }

    /// 设置持久化路径并加载上次会话的播放状态（待 player_init 应用）；
    /// 同时加载同目录下的按曲目续播位置表
    pub fn set_persist_path(&mut self, path: PathBuf) {
        self.pending_restore = persist::load(&path);
        self.positions_path = path
            .parent()
            .map(|dir| dir.join(persist::POSITIONS_FILE));
        if let Some(pos_path) = &self.positions_path {
            self.track_positions = persist::load_positions(pos_path);
        }
        self.persist_path = Some(path);
    }

    /// 记录某曲目的续播位置（值变化才标记脏，避免无谓落盘）
    fn note_position(&mut self, track_id: &str, position_ms: u64) {
        if track_id.is_empty() {
            return;
        }
        if self.track_positions.get(track_id) != Some(&position_ms) {
            self.track_positions.insert(track_id.to_string(), position_ms);
            self.positions_dirty = true;
        }
    }

    /// 查询曲目的有效续播位置（毫秒）；无记录/无效记录/CUE 分轨返回 0（从头播）。
    /// CUE 分轨的位置语义是文件绝对偏移、与子轨时间轴不一致，不参与续播记忆；
    /// 且统一走 ffmpeg 输入 seek 精确定位（含首轨 cue_offset=None 但 is_cue=true）。
    fn resume_position_for(&mut self, track: &Track) -> u64 {
        if track.is_cue || track.is_sacd {
            return 0;
        }
        let Some(pos) = self.track_positions.get(&track.id).copied() else {
            return 0;
        };
        let valid = persist::sanitize_resume_position(pos, (track.duration * 1000.0) as u64);
        if valid == 0 && pos != 0 {
            // 记忆已失效（越界 / 距末尾不足末尾保护）：连带删除，避免坏记忆长期残留。
            // 这类值多来自上一次异常播放（如白噪/中途异常退出），留着只会让下次
            // 点播再度「从末尾起播、几秒后自动跳走」。
            self.track_positions.remove(&track.id);
            self.positions_dirty = true;
        }
        valid
    }

    /// 刷新曲目缓存（曲库扫描完成后调用）
    pub fn set_tracks(&mut self, tracks: Vec<Track>) {
        self.track_map = tracks.into_iter().map(|t| (t.id.clone(), t)).collect();
    }

    /// 增量更新曲目缓存（后台补解析每批调用）：只插入新/变更曲目、移除失效 id，
    /// **不再整库重查 + 克隆**。避免每批都跑一遍全库去重 SQL 并重建 map（大库下
    /// 该开销会长时间占用 library 锁，拖住主线程）。
    pub fn apply_track_changes(&mut self, upserts: &[Track], removed: &[String]) {
        for id in removed {
            self.track_map.remove(id);
        }
        for track in upserts {
            self.track_map.insert(track.id.clone(), track.clone());
        }
    }

    /// 后台补解析把占位曲目替换成 CUE / SACD 分轨（id 变了）时，把当前曲目与播放队列里
    /// 指向旧占位的引用平滑迁移到新分轨，避免后台解析打断正在进行的播放。
    ///
    /// 仅更新引用（显示 / 队列），**不动引擎**——引擎按文件路径播放，与前端 trackId 无关，
    /// 正在进行的音频流不会因此停顿或重启。下一首 / 续播也基于更新后的队列继续。
    pub fn remap_context(&mut self, remap: &HashMap<String, Vec<String>>) {
        if remap.is_empty() {
            return;
        }
        // 当前曲目：迁移到对应分轨的第一首（与占位同一物理文件，音频无缝延续）
        if let Some(tid) = self.snapshot.track_id.clone() {
            if let Some(repl) = remap.get(&tid) {
                if let Some(first) = repl.first() {
                    self.snapshot.track_id = Some(first.clone());
                }
            }
        }
        // 队列：把旧占位 id 就地替换为整组新分轨，保持专辑连续可播，并修正当前下标
        if let Some(ctx) = self.context.as_mut() {
            let mut changed = false;
            let mut new_ids: Vec<String> = Vec::with_capacity(ctx.track_ids.len());
            for id in &ctx.track_ids {
                if let Some(repl) = remap.get(id) {
                    changed = true;
                    new_ids.extend(repl.iter().cloned());
                } else {
                    new_ids.push(id.clone());
                }
            }
            if changed {
                ctx.track_ids = new_ids;
                // 当前下标重算：基于已迁移的 snapshot.track_id
                if let Some(tid) = &self.snapshot.track_id {
                    self.index = ctx.track_ids.iter().position(|x| x == tid).unwrap_or(self.index);
                }
                // 队列已变更：洗牌排列长度不符，下次 next_index 自动重建
                self.shuffle_order.clear();
            }
        }
    }

    /// 应用启动恢复：音量/静音/播放模式与播放队列上下文始终恢复；
    /// 断点曲目为原生可播的非 CUE 曲目时，恢复为 paused 态并定位到中断位置
    /// （引擎待首次 resume 装载）。冷门格式在 FFmpeg 缺失时需前端 WASM 整文件
    /// 解码（启动即长加载、体验差），CUE 分轨断点位置与子轨时间轴不一致——
    /// 两类曲目跳过自动续播定位。返回恢复出的播放上下文（供前端还原队列显示）。
    pub fn apply_pending_restore(&mut self) -> Option<PlayContext> {
        let state = self.pending_restore.take()?;

        // 播放习惯：音量/静音/播放模式
        self.snapshot.volume = state.volume.clamp(0.0, 1.0);
        self.snapshot.muted = state.muted;
        self.snapshot.mode = state.mode;
        let _ = self.engine.set_volume(self.snapshot.volume);
        let _ = self.engine.set_muted(self.snapshot.muted);

        // 队列上下文始终还原（断点曲目失效时队列显示仍可用）
        self.context = state.context.clone();
        self.index = state.index;

        // 断点续播：曲目需仍在曲库中
        if let Some(track_id) = &state.track_id {
            if let Some(track) = self.track_map.get(track_id).cloned() {
                if !self.track_needs_compat(&track.id) && track.cue_offset.is_none() && !track.is_sacd {
                    let mut position_ms = state.position_ms;
                    let duration_ms = (track.duration * 1000.0) as u64;
                    // 剩余不足末尾保护阈值（10s）视为已播完，从头开始；时长未知（0）时按原样恢复
                    if duration_ms > 0
                        && duration_ms.saturating_sub(position_ms) < persist::RESUME_END_GUARD_MS
                    {
                        position_ms = 0;
                    }
                    if let Some(idx) = self
                        .context
                        .as_ref()
                        .and_then(|c| c.track_ids.iter().position(|id| id == track_id))
                    {
                        self.index = idx;
                    }
                    self.snapshot.status = PlaybackStatus::Paused;
                    self.snapshot.track_id = Some(track.id.clone());
                    self.snapshot.position_ms = position_ms;
                    self.snapshot.duration_ms = duration_ms;
                    self.position_offset_ms = position_ms;
                    self.play_started_at = None;
                    self.is_paused = true;
                    self.needs_engine_load = true;
                }
            }
        }

        // 队列与下标已定型：按模式同步洗牌排列（随机模式以当前曲目为起点重建）
        self.sync_shuffle_after_context_change();

        self.context.clone()
    }

    /// 持久化当前播放状态（断点 + 播放习惯）；停止/空闲时不记录曲目。
    /// 同时把当前曲目位置写入按曲目续播位置表并落盘（切歌/暂停/seek/音量与
    /// 模式变更/5s tick/退出均经过此处，保证"退出、切换曲目、关闭播放器"场景
    /// 下位置记录实时且准确）。
    pub fn save_state(&mut self) {
        self.save_state_with(false);
    }

    /// `defer_write=true`：准备数据后由 detached 线程落盘，调用方不阻塞在磁盘 IO 上。
    /// 仅用于持 player 锁的 5s 心跳；切歌/暂停/seek/退出仍走同步 `save_state` 确保落盘完成。
    fn save_state_with(&mut self, defer_write: bool) {
        let Some(path) = self.persist_path.clone() else { return };
        let playing_track = match self.snapshot.status {
            PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Loading => {
                self.snapshot.track_id.clone()
            }
            _ => None,
        };
        let position_ms = if self.snapshot.status == PlaybackStatus::Playing {
            self.current_position()
        } else {
            self.position_offset_ms
        };
        // 按曲目续播记忆：Loading 态位置尚未就绪（恒为 0），不覆盖旧记录
        if let Some(track_id) = &playing_track {
            if self.snapshot.status != PlaybackStatus::Loading {
                self.note_position(track_id, position_ms);
            }
        }
        let state = PersistedPlayback {
            track_id: playing_track,
            position_ms,
            context: self.context.clone(),
            index: self.index,
            volume: self.snapshot.volume,
            muted: self.snapshot.muted,
            mode: self.snapshot.mode,
        };
        let positions = if self.positions_dirty {
            self.positions_path.as_ref().map(|p| (p.clone(), self.track_positions.clone()))
        } else {
            None
        };
        self.positions_dirty = false;
        self.last_state_save = Instant::now();

        if defer_write {
            persist::save_async(path, state);
            if let Some((p, map)) = positions {
                persist::save_positions_async(p, map);
            }
        } else {
            persist::save(&path, &state);
            if let Some((p, ref map)) = positions {
                persist::save_positions(&p, map);
            }
        }
    }

    pub fn capabilities(&self) -> EngineCapabilities {
        // 与 engine::NATIVE_EXT 保持一致的原生格式表。
        // Linux：rodio 0.19 无 aac/m4a/opus 解码器，这三个扩展名不属原生
        // （ffmpeg 可用时经 ffmpeg_formats 补入，见 engine::FFMPEG_EXT）；
        // Windows：保持原表，行为零变化。
        // Android：内置 symphonia 直接解码的格式 + 随包 FFmpeg.wasm 可兜底的
        // 冷门无损格式。能力表只用于前端展示/放行判断，实际解码路由由
        // track_needs_compat() 决定；必须把兜底格式列入，否则这些曲目即使已经
        // 扫描入库，前端也会以「不支持的格式」拦下，用户完全无法验证播放。
        #[cfg(target_os = "android")]
        let mut formats: Vec<String> = crate::player::builtin::BUILTIN_EXT
            .iter()
            .map(|ext| ext.to_string())
            .chain(
                [
                    "wma", "ape", "wv", "tta", "tak", "dsf", "dff", "dts", "thd", "mlp",
                    "aifc", "au", "snd",
                ]
                .iter()
                .map(|ext| ext.to_string()),
            )
            .collect();
        #[cfg(target_os = "linux")]
        let mut formats = vec![
            "mp3".to_string(),
            "flac".to_string(),
            "wav".to_string(),
            "ogg".to_string(),
            "oga".to_string(),
        ];
        #[cfg(all(not(target_os = "linux"), not(target_os = "android")))]
        let mut formats = vec![
            "mp3".to_string(),
            "flac".to_string(),
            "wav".to_string(),
            "ogg".to_string(),
            "oga".to_string(),
            "opus".to_string(),
            "aac".to_string(),
            "m4a".to_string(),
        ];
        if !cfg!(target_os = "android") && super::engine::ffmpeg_available() {
            formats.extend(super::engine::ffmpeg_formats());
        }
        EngineCapabilities {
            seek: true,
            volume_control: true,
            rate_control: true,
            supported_formats: formats,
        }
    }

    fn current_position(&self) -> u64 {
        if self.is_paused {
            return self.position_offset_ms;
        }
        if let Some(started) = self.play_started_at {
            let wall_elapsed_ms = started.elapsed().as_millis() as u64;
            let rate = self.snapshot.rate.max(0.25);
            // 倍速下播放位置 = 位置偏移 + 墙钟流逝 * 速率
            let accelerated = (wall_elapsed_ms as f64 * rate as f64) as u64;
            self.position_offset_ms + accelerated
        } else {
            self.position_offset_ms
        }
    }

    /// 播放指定曲目；无法播放（缺解码器/文件损坏或缺失）时自动顺序跳过后续曲目
    pub fn play(
        &mut self,
        track: &Track,
        context: Option<PlayContext>,
        app: &AppHandle,
    ) -> AppResult<()> {
        self.play_or_skip(track, context, app, true)
    }

    /// 切歌前把上一曲的播放位置写入续播记忆（"切换曲目"捕获点）。
    /// 仅记录 Playing/Paused 态的实际位置；Loading 态位置未就绪不覆盖。
    fn note_prev_position_before_switch(&mut self, next_track_id: &str) {
        let Some(prev_id) = self.snapshot.track_id.clone() else {
            return;
        };
        if prev_id == next_track_id {
            return;
        }
        if !matches!(
            self.snapshot.status,
            PlaybackStatus::Playing | PlaybackStatus::Paused
        ) {
            return;
        }
        let pos = if self.is_paused {
            self.position_offset_ms
        } else {
            self.current_position()
        };
        self.note_position(&prev_id, pos);
    }

    /// 尝试播放一首曲目。
    /// `quiet=true` 时不向前端推送任何事件（自动跳过链中的试探性播放），
    /// 由调用方在最终成功/失败时统一播报，避免错误 toast 风暴与中间态闪烁。
    /// `resume_memory=false`（自动连播）时不读取按曲目续播记忆，一律从头播放。
    fn play_once(
        &mut self,
        track: &Track,
        context: Option<PlayContext>,
        app: &AppHandle,
        quiet: bool,
        resume_memory: bool,
    ) -> AppResult<()> {
        // 任何主动播放都会改变"下一曲"计划：使既有预加载失效
        // （引擎 play() 会按路径匹配自动复用同曲预加载链路，其余情况丢弃）
        self.preloaded_track_id = None;
        self.preload_attempted = None;
        // 切歌前记录上一曲位置（自然播完的曲目已在 on_track_ended 记 0，
        // 且末尾位置经 sanitize 后同样回到 0，不会误存）
        self.note_prev_position_before_switch(&track.id);
        // 续播记忆读取规则：仅"切换到另一首曲目"的用户播放生效；
        // 重播当前曲目=用户意图从头开始，自动连播由调用方以 resume_memory=false 排除
        // 上下文栈恢复：切回同一歌单且仍播放离开时的那首 → 沿用离开时的位置
        let stack_resume_ms = if self.sync_resume_enabled {
            context.as_ref().and_then(|new_ctx| {
                let key = new_ctx.context_key();
                self.context_stack
                    .get(&key)
                    .filter(|e| e.context.track_ids.get(e.index) == Some(&track.id))
                    .map(|e| e.position_ms)
            })
        } else {
            None
        };
        let resume_ms = if let Some(pos) = stack_resume_ms {
            pos
        } else if !resume_memory || self.snapshot.track_id.as_deref() == Some(track.id.as_str()) {
            0
        } else {
            self.resume_position_for(track)
        };

        if let Some(ctx) = context {
            // 离开旧上下文前记录其位置（仅同步续播开启时；仅内存）
            if self.sync_resume_enabled {
                if let Some(old) = self.context.as_ref() {
                    let old_key = old.context_key();
                    if old_key != ctx.context_key() {
                        self.context_stack.remember(ContextStackEntry {
                            context_key: old_key,
                            context: old.clone(),
                            index: self.index,
                            position_ms: self.snapshot.position_ms,
                            mode: self.snapshot.mode,
                            updated_at: chrono::Utc::now().timestamp_millis(),
                        });
                    }
                }
            }
            self.index = ctx
                .track_ids
                .iter()
                .position(|id| id == &track.id)
                .unwrap_or(0);
            self.context = Some(ctx);
            // 队列（上下文）既定：按模式同步洗牌排列（随机模式以当前曲目为起点重建）
            self.sync_shuffle_after_context_change();
        } else if self.context.is_none() {
            let ids: Vec<String> = self.track_map.keys().cloned().collect();
            self.context = Some(PlayContext {
                source: super::state::PlayContextSource::Library,
                source_id: None,
                track_ids: ids,
                remote_only: Vec::new(),
                played: Vec::new(),
            });
            self.index = self
                .context
                .as_ref()
                .unwrap()
                .track_ids
                .iter()
                .position(|id| id == &track.id)
                .unwrap_or(0);
        }

        self.snapshot.status = PlaybackStatus::Loading;
        self.snapshot.track_id = Some(track.id.clone());
        // 切歌时同步重置进度，避免旧曲目的 position/duration 残留到 Loading 窗口期
        self.snapshot.position_ms = 0;
        self.snapshot.duration_ms = 0;
        self.position_offset_ms = 0;
        self.play_started_at = None;
        self.ab_loop = None;
        self.snapshot.error = None;
        self.needs_engine_load = false;
        if !quiet {
            emit(app, PlaybackEvent::Status { status: PlaybackStatus::Loading });
        }

        // 引擎线程播放（异步），UI 立即切到 playing 态。
        // 命中有效续播记忆（非 CUE、剩余 ≥3s）时用 play_at 精准接续：
        // FFmpeg 管道曲目由解码进程直接从目标位置起流（无跳秒），
        // 原生解码曲目先起流再定位（~150ms 内完成，听感无感知）
        let gain = self.replaygain_of(track);
        // CUE 分轨：每轨都带上 (起点, 时长) 区间。首轨 cue_offset 为 None，但起点即 0，
        // 仍需时长——引擎据此用 ffmpeg 的 -ss/-t 精确播放该轨并在轨末自动连播；
        // 缺了时长首轨会把整个镜像播完。普通曲目 / SACD 不设区间。
        let cue_range = if track.is_cue {
            Some((track.cue_offset.unwrap_or(0.0), track.duration))
        } else {
            None
        };
        let sacd_idx = if track.is_sacd {
            Some(track.sacd_track_index)
        } else {
            None
        };
        let play_result = if resume_ms > 0 {
            self.engine.play_at(
                std::path::PathBuf::from(&track.file_path),
                resume_ms,
                gain,
                cue_range,
            )
        } else {
            self.engine
                .play(std::path::PathBuf::from(&track.file_path), gain, cue_range, sacd_idx)
        };
        match play_result {
            Ok(_) => {
                self.snapshot.status = PlaybackStatus::Playing;
                self.snapshot.duration_ms = (track.duration * 1000.0) as u64;
                // 时长兜底：曲库中时长为 0（lofty 无法解析的旧数据）时用 ffprobe 探测，
                // 否则进度条不推进、自动连播失效
                if self.snapshot.duration_ms == 0 {
                    // 先用 loptr 探测；失败（APE / DTS / DSD 等 symphonia 不支持的
                    // 容器）再回退到 ffmpeg 进程内探测，避免进度条恒为 0 不动
                    let mut probed: Option<u64> = super::engine::probe_duration(
                        std::path::Path::new(&track.file_path),
                    )
                    .map(|s| (s * 1000.0) as u64);
                    #[cfg(all(target_os = "android", feature = "ffmpeg-decode"))]
                    if probed.is_none() {
                        probed = crate::player::ffmpeg_decoder::FfmpegSource::probe_duration(
                            std::path::Path::new(&track.file_path),
                        );
                    }
                    if let Some(d) = probed {
                        self.snapshot.duration_ms = d;
                    }
                }
                self.position_offset_ms = resume_ms;
                self.snapshot.position_ms = resume_ms;
                self.play_started_at = Some(Instant::now());
                self.is_paused = false;
                // ReplayGain 兜底：曲目无内嵌/已算增益时，后台用 ffmpeg ebur128
                // 分析响度并写回曲库（本次播放仍按 1.0 增益；此后播放即生效）
                if track.replaygain_db.is_none() || track.replaygain_peak.is_none() {
                    self.ensure_replaygain_analyzed(app, track);
                }
                if !quiet {
                    emit(
                        app,
                        PlaybackEvent::Track {
                            track_id: track.id.clone(),
                            duration_ms: self.snapshot.duration_ms,
                        },
                    );
                    emit(app, PlaybackEvent::Status { status: PlaybackStatus::Playing });
                    // 切歌后立刻广播新位置：避免节流窗口内前端仍显示上一首的进度
                    self.last_progress_emit = Instant::now();
                    emit(app, PlaybackEvent::Progress { position_ms: self.snapshot.position_ms });
                    self.save_state();
                }
            }
            Err(e) => {
                // 回收半初始化的播放链路，避免残留 sink 影响下一次尝试
                let _ = self.engine.stop();
                self.snapshot.status = PlaybackStatus::Error;
                self.snapshot.error = Some(e.to_string());
                // 错误码随快照下发：前端据此判断是否弹出「安装解码组件」引导
                // （如 DEPENDENCY_MISSING），而不是靠文案匹配。
                self.snapshot.error_code = Some(e.code().to_string());
                self.play_started_at = None;
                self.is_paused = true;
                if !quiet {
                    emit(
                        app,
                        PlaybackEvent::Error {
                            message: e.to_string(),
                            track_id: Some(track.id.clone()),
                        },
                    );
                }
                return Err(e);
            }
        }
        Ok(())
    }

    /// 兜底解码曲目（DTS/DSD/APE 等冷门格式）的占位接管：
    /// 不进原生引擎（硬解必败/噪声），仅同步状态机上下文与快照，
    /// 并发 compat-play 事件交由前端 compat 层完成解码与播放。
    /// 手动点歌 / 自动连播 / 断点续播统一经此路径，保证队列 index 与"下一曲"推进一致。
    fn stage_compat(&mut self, track: &Track, context: Option<PlayContext>, app: &AppHandle) {
        // 任何主动播放都会改变"下一曲"计划：使既有预加载失效
        self.preloaded_track_id = None;
        self.preload_attempted = None;
        // 切歌前记录上一曲位置（与原生播放路径同规则）
        self.note_prev_position_before_switch(&track.id);
        if let Some(ctx) = context {
            self.index = ctx
                .track_ids
                .iter()
                .position(|id| id == &track.id)
                .unwrap_or(0);
            self.context = Some(ctx);
            // 队列（上下文）既定：按模式同步洗牌排列（随机模式以当前曲目为起点重建）
            self.sync_shuffle_after_context_change();
        } else if self.context.is_none() {
            let ids: Vec<String> = self.track_map.keys().cloned().collect();
            self.context = Some(PlayContext {
                source: super::state::PlayContextSource::Library,
                source_id: None,
                track_ids: ids,
                remote_only: Vec::new(),
                played: Vec::new(),
            });
            self.index = self
                .context
                .as_ref()
                .unwrap()
                .track_ids
                .iter()
                .position(|id| id == &track.id)
                .unwrap_or(0);
        } else if let Some(idx) = self
            .context
            .as_ref()
            .and_then(|c| c.track_ids.iter().position(|id| id == &track.id))
        {
            // 上下文已存在：按曲目 id 重定位 index（兜底曲目不经 play_once，index 不会自动推导）
            self.index = idx;
        }

        // 停掉原生引擎（可能仍有上一首在响），避免双声叠加
        let _ = self.engine.stop();

        self.snapshot.status = PlaybackStatus::Loading;
        self.snapshot.track_id = Some(track.id.clone());
        self.snapshot.position_ms = 0;
        self.snapshot.duration_ms = 0;
        self.position_offset_ms = 0;
        self.play_started_at = None;
        self.is_paused = false;
        self.snapshot.error = None;
        self.needs_engine_load = false;
        // 时长探测：供 UI 先行展示（前端兜底接管后会以 loadedmetadata 真值覆盖）
        if let Some(secs) = super::engine::probe_duration(std::path::Path::new(&track.file_path)) {
            self.snapshot.duration_ms = (secs * 1000.0) as u64;
        }
        emit(
            app,
            PlaybackEvent::Track {
                track_id: track.id.clone(),
                duration_ms: self.snapshot.duration_ms,
            },
        );
        emit(app, PlaybackEvent::Status { status: PlaybackStatus::Loading });
        let ctx = self.context.clone();
        let _ = app.emit(
            "compat-play",
            serde_json::json!({ "trackId": track.id, "context": ctx, "force": true }),
        );
        self.save_state();
    }

    /// 播放；失败时自动按队列顺序跳过无法播放的曲目（忽略单曲循环/随机模式）。
    /// 最多尝试 MAX_AUTO_SKIP 首，全部失败时只播报一次最终错误。
    /// `resume_memory=false`（自动连播）时不读取按曲目续播记忆。
    fn play_or_skip(
        &mut self,
        track: &Track,
        context: Option<PlayContext>,
        app: &AppHandle,
        resume_memory: bool,
    ) -> AppResult<()> {
        // 兜底解码曲目：不进原生引擎（必败触发 skip 会错误跳曲），
        // 占位同步状态后交由前端 compat 层接管（含自动连播路径）
        if self.track_needs_compat(&track.id) {
            self.stage_compat(track, context, app);
            return Ok(());
        }
        let mut tried: HashSet<String> = HashSet::new();
        let mut current = track.clone();
        let mut pending_ctx = context;
        #[allow(unused_assignments)]
        let mut last_err: Option<AppError> = None;
        let mut skipped = 0usize;

        loop {
            tried.insert(current.id.clone());
            match self.play_once(&current, pending_ctx.take(), app, true, resume_memory) {
                Ok(()) => {
                    // 成功：统一播报最终曲目（跳过计数仅供内部调试，不刷控制台）
                    let _ = skipped;
                    emit(
                        app,
                        PlaybackEvent::Track {
                            track_id: current.id.clone(),
                            duration_ms: self.snapshot.duration_ms,
                        },
                    );
                    emit(app, PlaybackEvent::Status { status: PlaybackStatus::Playing });
                    self.save_state();
                    return Ok(());
                }
                Err(e) => {
                    last_err = Some(e);
                    skipped += 1;
                    match self.next_skippable_id(&tried, skipped) {
                        Some(next_id) => {
                            // 队列引用了已从曲库移除的 id：不计入尝试配额（根本没解码），
                            // 直接跳过继续向后找，避免 MAX_AUTO_SKIP 被无效 id 耗尽
                            match self.track_map.get(&next_id).cloned() {
                                Some(next_track) => current = next_track,
                                None => {
                                    tried.insert(next_id);
                                    continue;
                                }
                            }
                        }
                        None => {
                            // 候选耗尽：错误态只播报一次
                            let message = last_err
                                .as_ref()
                                .map(|e| e.to_string())
                                .unwrap_or_else(|| "无法播放".to_string());
                            self.snapshot.status = PlaybackStatus::Error;
                            self.snapshot.error = Some(message.clone());
                            emit(
                                app,
                                PlaybackEvent::Error {
                                    message: format!(
                                        "{message}（连续 {skipped} 首曲目无法播放，已停止）"
                                    ),
                                    track_id: Some(current.id.clone()),
                                },
                            );
                            return Err(last_err.unwrap_or_else(|| {
                                AppError::Player("没有可播放的曲目".to_string())
                            }));
                        }
                    }
                }
            }
        }
    }

    /// 从播放队列中移除指定下标的曲目（右面板队列操作）。
    /// 移除当前播放曲目不打断播放（结束后从后继继续）；移除后推送 Queue
    /// 事件同步前端队列，并立即持久化断点。
    pub fn remove_from_queue(&mut self, index: usize, app: &AppHandle) -> AppResult<()> {
        let Some(ctx) = self.context.as_mut() else {
            return Err(AppError::Player("没有可操作的播放队列".into()));
        };
        if index >= ctx.track_ids.len() {
            return Err(AppError::Player(format!("队列下标越界: {}", index)));
        }
        let removed_id = ctx.track_ids.remove(index);

        // 修正当前曲目下标：移除当前曲之前的项则前移；移除当前曲本身时
        // 下标自然指向原后继（next/previous 语义基于该下标继续）
        if index < self.index && self.index > 0 {
            self.index -= 1;
        }
        if self.index >= ctx.track_ids.len() {
            self.index = ctx.track_ids.len().saturating_sub(1);
        }
        // 队列已变更：洗牌排列长度不符，下次 next_index 自动重建（这里直接清空更直观）
        self.shuffle_order.clear();

        // 被移除项正是预加载的下一曲：标记失效（切歌时 play 因路径不一致自动回收）
        if self.preloaded_track_id.as_deref() == Some(removed_id.as_str()) {
            self.preloaded_track_id = None;
            self.preload_attempted = None;
        }

        let context = ctx.clone();
        emit(app, PlaybackEvent::Queue { context });
        self.save_state();
        Ok(())
    }

    /// 拖动队列项：把 from 位置移到 to 位置（右面板拖放排序）。
    /// 同步修正当前曲目下标，使"正在播放"指向的仍是原曲目；清空洗牌缓存。
    pub fn move_in_queue(&mut self, from: usize, to: usize, app: &AppHandle) -> AppResult<()> {
        let Some(ctx) = self.context.as_mut() else {
            return Err(AppError::Player("没有可操作的播放队列".into()));
        };
        let len = ctx.track_ids.len();
        if from >= len || to >= len || from == to {
            return Ok(());
        }
        let moved_id = ctx.track_ids.remove(from);
        ctx.track_ids.insert(to, moved_id);

        // 当前下标跟随被移动项，保证排序后高亮/下一首仍对应同一曲目
        if from == self.index {
            self.index = to;
        } else if from < self.index && to >= self.index {
            self.index = self.index.saturating_sub(1);
        } else if from > self.index && to <= self.index {
            self.index = (self.index + 1).min(len - 1);
        }
        self.shuffle_order.clear();
        let context = ctx.clone();
        emit(app, PlaybackEvent::Queue { context });
        self.save_state();
        Ok(())
    }

    /// 断点续播失败后调用：从当前断点曲目开始尝试，不可播则自动跳过
    pub fn play_current_or_skip(&mut self, app: &AppHandle) -> AppResult<()> {
        let track_id = self
            .snapshot
            .track_id
            .clone()
            .ok_or_else(|| AppError::Player("没有可播放的曲目".into()))?;
        let track = self
            .track_map
            .get(&track_id)
            .cloned()
            .ok_or_else(|| AppError::Player(format!("曲目不存在: {}", track_id)))?;
        // context 已由 apply_pending_restore 恢复，传 None 沿用；
        // 目标即当前断点曲目（同曲重播规则下从头尝试，不读续播记忆）
        self.play_or_skip(&track, None, app, true)
    }

    /// 自动跳过专用：始终按队列顺序向后取未尝试过的下一首索引
    fn next_skippable_id(
        &self,
        tried: &HashSet<String>,
        skipped: usize,
    ) -> Option<String> {
        if skipped >= MAX_AUTO_SKIP {
            return None;
        }
        let ctx = self.context.as_ref()?;
        let n = ctx.track_ids.len();
        if n == 0 {
            return None;
        }
        for step in 1..=n {
            let idx = (self.index + step) % n;
            let id = ctx.track_ids.get(idx)?;
            if !tried.contains(id) {
                return Some(id.clone());
            }
        }
        None
    }

    /// 音频输出设备变化后重建输出流并从当前位置恢复（Android 耳机 / 蓝牙切换）。
    /// 不改状态机状态，也不发事件：进度条与 UI 保持连续。
    pub fn reopen_output(&mut self) -> AppResult<()> {
        let position = self.current_position();
        self.engine.reopen_stream(position)
    }

    /// 切换输出设备（桌面用户选择）。返回实际生效的设备名。
    /// 不改状态机状态也不发事件：进度条与 UI 保持连续。
    pub fn set_output_device(&mut self, device: Option<String>) -> AppResult<Option<String>> {
        let position = self.current_position();
        self.engine.set_output_device(device, position)
    }

    /// 切换输出模式（共享 / 独占）并重建当前链路。
    /// 进度与 UI 保持连续；独占初始化失败时引擎内部回退共享并写入状态快照。
    pub fn set_output_mode(&mut self, mode: crate::player::OutputMode) -> AppResult<()> {
        let position = self.current_position();
        // 先记录请求值：自动连播的换曲点计算依赖它（独占端不能让新旧两路重叠，
        // 不能像共享端那样提前一个淡出时长换曲，否则每首都会丢掉末尾一段）。
        self.output_mode = mode;
        self.engine.set_output_mode(mode, position)
    }

    pub fn pause(&mut self, app: &AppHandle) -> AppResult<()> {
        if self.snapshot.status != PlaybackStatus::Playing {
            return Ok(());
        }
        self.engine.pause()?;
        self.position_offset_ms = self.current_position();
        self.play_started_at = None;
        self.is_paused = true;
        self.snapshot.status = PlaybackStatus::Paused;
        emit(app, PlaybackEvent::Status { status: PlaybackStatus::Paused });
        self.save_state();
        Ok(())
    }

    pub fn resume(&mut self, app: &AppHandle) -> AppResult<()> {
        if self.snapshot.status != PlaybackStatus::Paused {
            return Ok(());
        }
        if self.needs_engine_load {
            // 断点恢复后的首次播放：引擎尚未装载曲目，先装载再定位到中断位置
            let track_id = self
                .snapshot
                .track_id
                .clone()
                .ok_or_else(|| AppError::Player("没有可恢复的曲目".into()))?;
            let track = self
                .track_map
                .get(&track_id)
                .cloned()
                .ok_or_else(|| AppError::Player(format!("曲目不存在: {}", track_id)))?;
            let track_gain = self.replaygain_of(&track);
            let range = if track.is_cue {
                Some((track.cue_offset.unwrap_or(0.0), track.duration))
            } else {
                None
            };
            self.engine.play_at(
                std::path::PathBuf::from(&track.file_path),
                self.position_offset_ms,
                track_gain,
                range,
            )?;
            self.needs_engine_load = false;
        } else {
            self.engine.resume()?;
        }
        self.play_started_at = Some(Instant::now());
        self.is_paused = false;
        self.snapshot.status = PlaybackStatus::Playing;
        emit(app, PlaybackEvent::Status { status: PlaybackStatus::Playing });
        // 空闲态时钟已降频，恢复播放时主动广播一次，避免进度条短暂停滞
        self.last_progress_emit = Instant::now();
        emit(app, PlaybackEvent::Progress { position_ms: self.snapshot.position_ms });
        Ok(())
    }

    pub fn stop(&mut self, app: &AppHandle) -> AppResult<()> {
        self.engine.stop()?;
        self.preloaded_track_id = None;
        self.preload_attempted = None;
        self.snapshot.status = PlaybackStatus::Stopped;
        self.snapshot.position_ms = 0;
        self.position_offset_ms = 0;
        self.play_started_at = None;
        self.is_paused = false;
        self.needs_engine_load = false;
        emit(app, PlaybackEvent::Status { status: PlaybackStatus::Stopped });
        self.save_state();
        Ok(())
    }

    pub fn seek(&mut self, position_ms: u64) -> AppResult<()> {
        if !self.capabilities().seek {
            return Err(AppError::Player("当前引擎不支持 seek".into()));
        }
        // 记录拖动时刻：独占输出重建链路期间抑制"已播完"自动换曲。
        self.last_seek_at = Some(Instant::now());
        if self.needs_engine_load {
            // 断点恢复后直接拖动进度：先装载曲目再定位
            let track_id = self
                .snapshot
                .track_id
                .clone()
                .ok_or_else(|| AppError::Player("没有可恢复的曲目".into()))?;
            let track = self
                .track_map
                .get(&track_id)
                .cloned()
                .ok_or_else(|| AppError::Player(format!("曲目不存在: {}", track_id)))?;
            let sacd_idx = if track.is_sacd {
                Some(track.sacd_track_index)
            } else {
                None
            };
            // CUE 分轨恢复：只传"分轨基址 + 整轨时长"，起播偏移交给紧随其后的
            // engine.seek()（其 ffmpeg 分支按 base + position 计算绝对位置与剩余时长）。
            // 若把偏移先叠进 range，seek 会再叠一次 → 定位翻倍甚至越界成静音。
            let range = if track.is_cue {
                Some((track.cue_offset.unwrap_or(0.0), track.duration))
            } else {
                None
            };
            self.engine
                .play(
                    std::path::PathBuf::from(&track.file_path),
                    self.replaygain_of(&track),
                    range,
                    sacd_idx,
                )?;
            self.needs_engine_load = false;
        }
        self.engine.seek(position_ms)?;
        self.position_offset_ms = position_ms;
        if !self.is_paused {
            self.play_started_at = Some(Instant::now());
        }
        self.snapshot.position_ms = position_ms;
        self.save_state();
        Ok(())
    }

    pub fn set_volume(&mut self, volume: f32, app: &AppHandle) -> AppResult<()> {
        let v = volume.clamp(0.0, 1.0);
        self.engine.set_volume(v)?;
        self.snapshot.volume = v;
        emit(
            app,
            PlaybackEvent::Volume {
                volume: v,
                muted: self.snapshot.muted,
            },
        );
        self.save_state();
        Ok(())
    }

    pub fn set_muted(&mut self, muted: bool, app: &AppHandle) -> AppResult<()> {
        self.engine.set_muted(muted)?;
        self.snapshot.muted = muted;
        emit(
            app,
            PlaybackEvent::Volume {
                volume: self.snapshot.volume,
                muted,
            },
        );
        self.save_state();
        Ok(())
    }

    pub fn set_mode(&mut self, mode: PlayMode, app: &AppHandle) -> AppResult<()> {
        self.snapshot.mode = mode;
        // 切到随机模式：按当前曲目重建洗牌排列（其余队列随机排）；
        // 离开随机模式：清空排列释放内存
        self.sync_shuffle_after_context_change();
        emit(app, PlaybackEvent::Mode { mode });
        self.save_state();
        Ok(())
    }

    /// 设置播放倍速（有效区间 0.25 ~ 4.0）；引擎立即生效，暂停后下次 resume 也沿用
    pub fn set_rate(&mut self, rate: f32, app: &AppHandle) -> AppResult<()> {
        let r = rate.clamp(0.25, 4.0);
        let prev = self.snapshot.rate;
        if (r - prev).abs() < 1e-3 {
            return Ok(());
        }
        // 切换倍速瞬间：把墙钟累计位置按旧速率折算，把 play_started_at 重置，
        // 让 current_position 从这一时刻起按新速率继续累加，避免倍速切换时位置跳变
        let now = Instant::now();
        if let Some(started) = self.play_started_at {
            let wall_elapsed_ms = now.duration_since(started).as_millis() as u64;
            let old_rate = prev.max(0.25);
            self.position_offset_ms += (wall_elapsed_ms as f64 * old_rate as f64) as u64;
            self.play_started_at = Some(now);
        }
        self.snapshot.rate = r;
        self.engine.set_rate(r);
        emit(app, PlaybackEvent::Rate { rate: r });
        Ok(())
    }

    /// 设置 AB 循环区间（毫秒）。传 None 关闭；A 必须小于 B 且不超过曲目时长。
    pub fn set_ab_loop(&mut self, range: Option<(u64, u64)>, app: &AppHandle) -> AppResult<()> {
        if let Some((a, b)) = range {
            let dur = self.snapshot.duration_ms;
            if a >= b || (dur > 0 && b > dur) {
                return Err(AppError::Player("AB 区间无效：A 必须小于 B 且 B 不超过曲目时长".into()));
            }
            // 设置区间时若当前位置已在区间外，立即跳到 A，避免等到曲末才回跳
            if self.current_position() < a || self.current_position() > b {
                self.seek(a)?;
            }
        }
        self.ab_loop = range;
        // 发一个进度事件让 UI 立即刷新位置（若刚跳到 A）
        emit(app, PlaybackEvent::Progress { position_ms: self.current_position() });
        Ok(())
    }

    /// 下发实验室均衡器配置到引擎线程（频段增益 + 总开关）。
    /// 新曲目装载时沿用新配置；已在播的曲目因 `PcmStreamSource` 已被 rodio
    /// sink 持有、无法从外部访问，EQ 变更在下一首生效（前端可据此提示）。
    pub fn set_eq(&mut self, cfg: EqConfig) {
        self.engine.set_eq(cfg);
    }

    /// 下发真峰值限制器配置到引擎线程（在播立即生效）。
    pub fn set_limiter(&mut self, cfg: crate::player::limiter::LimiterConfig) {
        self.engine.set_limiter(cfg);
    }

    /// 下发交叉淡化参数到引擎线程（启用开关 + 时长毫秒）。
    /// 状态机同时留存该配置：自动连播据此提前一个淡出时长换曲，
    /// 使新曲淡入与旧曲淡出重叠，消除续播静音间隔。
    pub fn set_crossfade(&mut self, enabled: bool, duration_ms: u64, curve: u8) -> AppResult<()> {
        self.crossfade_enabled = enabled;
        self.crossfade_ms = duration_ms;
        self.engine.set_crossfade(enabled, duration_ms, curve);
        Ok(())
    }

    /// 下发音轨末切换是否走 gapless（前端按同专辑连续曲目判定）。
    pub fn set_gapless(&mut self, enabled: bool) -> AppResult<()> {
        self.gapless_active = enabled;
        self.engine.set_gapless(enabled);
        Ok(())
    }

    /// 下发音量归一化开关与目标 LUFS 到引擎线程（当前曲目立即重算响度 DSP 增益）
    pub fn set_replaygain(&mut self, enabled: bool, target_lufs: f32) {
        self.engine.set_replaygain(enabled, target_lufs);
    }

    /// 设置睡眠定时器：delay_ms 毫秒后到期；wait_track_end=true 时到期后
    /// 播完当前曲目才停止（delay_ms=0 表示立即进入"播完当前曲"等待）。
    pub fn set_sleep_timer(&mut self, delay_ms: u64, wait_track_end: bool, app: &AppHandle) {
        self.sleep_timer = Some(SleepTimer {
            ends_at_epoch_ms: now_epoch_ms() + delay_ms.max(1000),
            wait_track_end,
            fired: wait_track_end && delay_ms == 0,
        });
        self.emit_sleep_timer(app);
    }

    /// 取消睡眠定时器
    pub fn cancel_sleep_timer(&mut self, app: &AppHandle) {
        if self.sleep_timer.take().is_some() {
            self.emit_sleep_timer(app);
        }
    }

    /// 查询睡眠定时器状态
    pub fn sleep_timer_status(&self) -> SleepTimerStatus {
        match &self.sleep_timer {
            Some(st) => SleepTimerStatus {
                active: true,
                wait_track_end: st.wait_track_end,
                ends_at_ms: Some(st.ends_at_epoch_ms),
            },
            None => SleepTimerStatus::default(),
        }
    }

    fn emit_sleep_timer(&self, app: &AppHandle) {
        let status = self.sleep_timer_status();
        emit(
            app,
            PlaybackEvent::SleepTimer {
                active: status.active,
                wait_track_end: status.wait_track_end,
                ends_at_ms: status.ends_at_ms,
            },
        );
    }

    /// 取曲目的 ReplayGain 数据：专辑模式优先用专辑级增益（整专辑不忽大忽小），
    /// 缺失则回退单曲级。标签/已算增益都持久化在曲库，两者齐备才下发。
    fn replaygain_of(&self, track: &Track) -> Option<(f32, f32)> {
        if REPLAYGAIN_ALBUM_MODE.load(Ordering::Relaxed) {
            if let (Some(db), Some(peak)) =
                (track.replaygain_album_db, track.replaygain_album_peak)
            {
                return Some((db, peak));
            }
        }
        match (track.replaygain_db, track.replaygain_peak) {
            (Some(db), Some(peak)) => Some((db, peak)),
            _ => None,
        }
    }

    /// 无标签曲目后台分析响度并写回曲库（仅开关开启时执行；写库+内存缓存双更新，
    /// 后续播放/预加载直接复用，避免重复分析）。
    ///
    /// 性能：受 `RG_SEM` 并发上限约束（默认 4），避免快速连播未分析曲目时瞬间
    /// fan-out 数十个 ffmpeg 全文件读取进程；`RG_INFLIGHT` 按 track_id 去重，
    /// 保证同一首曲目的分析至多执行一次。分析结果与原有逻辑完全一致。
    fn ensure_replaygain_analyzed(&self, app: &AppHandle, track: &Track) {
        let replaygain_enabled = app
            .try_state::<crate::AppState>()
            .map(|st| st.config.lock().unwrap_or_else(|e| e.into_inner()).replaygain.enabled)
            .unwrap_or(true);
        if !replaygain_enabled {
            return;
        }
        let track_id = track.id.clone();
        let file_path = track.file_path.clone();
        let app = app.clone();
        std::thread::spawn(move || {
            // 去重：同一首已在分析中则跳过，避免重复拉起 ffmpeg
            {
                let mut inflight = RG_INFLIGHT
                .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
                .lock()
                .unwrap_or_else(|e| e.into_inner());
                if !inflight.insert(track_id.clone()) {
                    return;
                }
            }
            // 受控并发：无空位时在此阻塞，避免播放期 ffmpeg 进程 fan-out。
            // RAII 释放：任何 panic（含外部库内部 unwrap）都必须同时归还并发槽和
            // inflight 去重标记，否则该曲目从此不再被分析、并发槽永久泄漏。
            struct RgGuard<'a>(&'a str);
            impl Drop for RgGuard<'_> {
                fn drop(&mut self) {
                    RG_SEM.release();
                    let _ = RG_INFLIGHT
                        .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
                        .lock()
                        .map(|mut set| {
                            set.remove(self.0);
                        });
                }
            }
            let result = {
                RG_SEM.acquire();
                let _guard = RgGuard(&track_id);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::replaygain::analyze_loudness(&file_path)
                }))
                .unwrap_or(None)
            };
            let Some((gain_db, peak)) = result else {
                return;
            };
            if let Some(state) = app.try_state::<crate::AppState>() {
                if let Ok(mut library) = state.library.lock() {
                    let _ = library.update_replaygain(&track_id, Some(gain_db), Some(peak));
                }
                if let Ok(mut player) = state.player.lock() {
                    if let Some(t) = player.track_map.get_mut(&track_id) {
                        t.replaygain_db = Some(gain_db);
                        t.replaygain_peak = Some(peak);
                    }
                }
            }
        });
    }

    /// 由时钟线程调用：同步位置并决定是否切歌
    pub fn tick(&mut self, app: &AppHandle) {
        if self.snapshot.status == PlaybackStatus::Playing {
            let pos = self.current_position();
            self.snapshot.position_ms = pos;
            // 位置每次 tick 都更新（换曲判定需要精确值），只在节流窗口到期时广播。
            // 前台 4Hz 保证进度条平滑；后台 / 失焦降到 1Hz，避免持续唤醒 WebView / 车机。
            let throttled = APP_BACKGROUNDED.load(Ordering::Relaxed)
                || APP_UNFOCUSED.load(Ordering::Relaxed);
            let emit_interval = if throttled {
                BACKGROUND_PROGRESS_EMIT_INTERVAL_MS
            } else {
                PROGRESS_EMIT_INTERVAL_MS
            };
            if self.last_progress_emit.elapsed().as_millis() as u64 >= emit_interval {
                self.last_progress_emit = Instant::now();
                emit(app, PlaybackEvent::Progress { position_ms: pos });
            }

            // 播放习惯与断点的节流持久化（崩溃/强退时最多丢失一个间隔的进度）
            if self.last_state_save.elapsed().as_millis() as u64 >= STATE_SAVE_INTERVAL_MS {
                // 心跳在持 player 锁的线程上，写盘交给 detached 线程避免锁内 IO 尖峰。
                self.save_state_with(true);
            }

            // 睡眠定时器：到期立即暂停；"播完当前曲"模式只标记，停止动作在 on_track_ended 执行
            let fire_pause = match &self.sleep_timer {
                Some(st) if !st.fired && now_epoch_ms() >= st.ends_at_epoch_ms => {
                    if st.wait_track_end {
                        if let Some(st) = self.sleep_timer.as_mut() {
                            st.fired = true;
                        }
                        false
                    } else {
                        true
                    }
                }
                _ => false,
            };
            if fire_pause {
                self.sleep_timer = None;
                let _ = self.pause(app);
                self.emit_sleep_timer(app);
            }

            // AB 循环：到达 B 点立即跳回 A 点，并跳过本轮后续「曲末换曲」判定，
            // 避免 A/B 区间靠近曲尾时被误判为播放结束。seek 内部会重置计时锚点并同步引擎位置。
            if let Some((a, b)) = self.ab_loop {
                if b > a && pos >= b {
                    if self.seek(a).is_ok() {
                        self.snapshot.position_ms = a;
                        emit(app, PlaybackEvent::Progress { position_ms: a });
                    }
                    return;
                }
            }

            let dur = self.snapshot.duration_ms;

            // P2 自动连播预加载：在交叉淡化窗口开始之前完成下一曲解码
            // （提前量取「3s」与「淡出时长 + 1s」的较大值，保证换曲点时待命链路已就绪）
            if self.preloaded_track_id.is_none() {
                let remaining = dur.saturating_sub(pos);
                let lead = PRELOAD_LEAD_MS.max(self.crossfade_ms.saturating_add(1000));
                if remaining <= lead {
                    self.maybe_preload_next();
                }
            }

            // 自动连播换曲点：启用交叉淡化时提前一个淡出时长触发，让新曲淡入与
            // 旧曲淡出重叠——与手动切歌走同一引擎路径（swap_to_next / play 的交叉淡化），
            // 从而消除自动续播的静音间隔；未启用时仍在曲末触发，残余间隔由 50ms
            // 时钟压在感知阈值内。淡出时长按半曲长封顶，避免短曲被过早切走。
            // 例外：睡眠定时器"播完当前曲目后停止"已触发时按真实曲末结束，
            // 保证语义（不会提前 ~1s 停止）。
            let sleep_waiting = matches!(
                &self.sleep_timer,
                Some(st) if st.fired && st.wait_track_end
            );
            // 独占输出：换源是"预热换环 + 30ms 接缝淡化"，新旧两路不能长时重叠，
            // 因此不提前换曲（提前换 = 每首丢掉末尾一段）；改在真实曲末换曲，
            // 此时设备里还有约一个渲染块的旧音频，接缝依然连续。
            let crossfade_ms = if self.crossfade_enabled
                && !self.gapless_active
                && !sleep_waiting
                && !self.output_mode.is_exclusive()
            {
                self.crossfade_ms.min(dur / 2)
            } else {
                0
            };
            let reached_duration = dur > 0 && pos >= dur.saturating_sub(crossfade_ms);
            // 兜底：时长未知（0）或解码器中途退出（如 ffmpeg 缺失/秒退）时，
            // sink 已排空即视为结束。600ms 宽限避免起流瞬间误判。
            let grace_passed = self
                .play_started_at
                .map(|t| t.elapsed().as_millis() > 600)
                .unwrap_or(false);
            let sink_drained = grace_passed && self.engine.is_current_ended();

            // 刚拖动过进度：独占输出 seek 会重建解码源（并重新打开独占客户端），
            // 起播瞬间位置推算与排空判定都不可信，1.5s 内不触发换曲。
            let seek_grace = self
                .last_seek_at
                .map(|t| t.elapsed().as_millis() < 1500)
                .unwrap_or(false);

            if seek_grace {
                // 保持当前曲目，等待新链路真正出声
            } else if reached_duration {
                // 正常播完
                self.abrupt_end_streak = 0;
                self.on_track_ended(app);
            } else if sink_drained {
                // 提前排空：解码器缺失/文件损坏的典型表现。连续多首即停止，
                // 避免整张专辑被无声快速跳过
                self.abrupt_end_streak += 1;
                if self.abrupt_end_streak >= ABRUPT_END_LIMIT {
                    let _ = self.engine.stop();
                    self.play_started_at = None;
                    self.snapshot.status = PlaybackStatus::Error;
                    let message = format!(
                        "连续 {ABRUPT_END_LIMIT} 首曲目无法播放（解码器缺失或文件损坏），已停止自动连播"
                    );
                    self.snapshot.error = Some(message.clone());
                    emit(
                        app,
                        PlaybackEvent::Error {
                            message,
                            track_id: self.snapshot.track_id.clone(),
                        },
                    );
                } else {
                    self.on_track_ended(app);
                }
            }

            // 稳定播放超过 5s 视为解码链路健康，清除异常计数
            if pos > 5000 {
                self.abrupt_end_streak = 0;
            }
        }
    }

    fn on_track_ended(&mut self, app: &AppHandle) {
        let track_id = self.snapshot.track_id.clone().unwrap_or_default();
        // 自然播完收口：played_count +1。与主动跳过严格分开，不放在 next_index()
        // 里，否则预加载 peek_next_track_id() 会额外计数。
        self.record_playback_stat(app, &track_id, true);
        emit(app, PlaybackEvent::Ended { track_id: track_id.clone() });

        // 睡眠定时器"播完当前曲目"已到期：停止而不连播
        if let Some(st) = &self.sleep_timer {
            if st.fired && st.wait_track_end {
                self.sleep_timer = None;
                let _ = self.engine.stop();
                self.preloaded_track_id = None;
                self.preload_attempted = None;
                self.snapshot.status = PlaybackStatus::Stopped;
                self.position_offset_ms = 0;
                self.play_started_at = None;
                self.is_paused = false;
                emit(app, PlaybackEvent::Status { status: PlaybackStatus::Stopped });
                self.emit_sleep_timer(app);
                self.save_state();
                return;
            }
        }

        // P2 无缝衔接：已预加载下一曲时直接接管（无 Loading 窗口、解码已在后台完成）
        if let Some(preloaded_id) = self.preloaded_track_id.take() {
            // 把 index 定位到预加载曲目（Order/RepeatAll 与 peek 一致；Shuffle 以预加载时选定的为准）
            if let Some(idx) = self
                .context
                .as_ref()
                .and_then(|c| c.track_ids.iter().position(|id| id == &preloaded_id))
            {
                self.index = idx;
            }
            if let Some(track) = self.track_map.get(&preloaded_id).cloned() {
                // 同专辑连续曲目走 gapless：引擎下一 tick 直接拉满增益，不产生淡变/静音段。
                self.engine.set_gapless(self.gapless_active);
                let swapped = self.engine.swap_to_next().is_ok();
                if !swapped {
                    // 接管失败时不能残留 gapless 标记污染下一次手动切歌
                    self.engine.set_gapless(false);
                }
                if swapped {
                    // 接管成功：直接进入 playing（跳过 Loading，避免切歌闪烁）
                    self.snapshot.status = PlaybackStatus::Playing;
                    self.snapshot.track_id = Some(track.id.clone());
                    self.snapshot.position_ms = 0;
                    self.snapshot.duration_ms = (track.duration * 1000.0) as u64;
                    if self.snapshot.duration_ms == 0 {
                        if let Some(secs) =
                            super::engine::probe_duration(std::path::Path::new(&track.file_path))
                        {
                            self.snapshot.duration_ms = (secs * 1000.0) as u64;
                        }
                    }
                    self.position_offset_ms = 0;
                    self.play_started_at = Some(Instant::now());
                    self.is_paused = false;
                    self.snapshot.error = None;
                    self.needs_engine_load = false;
                    self.preload_attempted = None;
                    emit(
                        app,
                        PlaybackEvent::Track {
                            track_id: track.id.clone(),
                            duration_ms: self.snapshot.duration_ms,
                        },
                    );
                    emit(app, PlaybackEvent::Status { status: PlaybackStatus::Playing });
                    self.save_state();
                    return;
                }
            }
            // 接管失败或曲目已不存在：清空尝试记录，回退普通播放路径
            self.preload_attempted = None;
        }

        if let Some(next_id) = self.next_track_id() {
            if let Some(track) = self.track_map.get(&next_id).cloned() {
                // 自动连播：不读取续播记忆，一律从头播放
                let _ = self.play_or_skip(&track, None, app, false);
            }
        } else {
            let _ = self.engine.stop();
            self.snapshot.status = PlaybackStatus::Stopped;
            self.position_offset_ms = 0;
            self.play_started_at = None;
            self.is_paused = false;
            emit(app, PlaybackEvent::Status { status: PlaybackStatus::Stopped });
        }
    }

    /// 预加载下一曲：仅读取下一曲 id（不推进 index），成功则记录 preloaded_track_id。
    /// 预加载是内部优化（无缝衔接），不向前端推送任何事件。
    /// preload_attempted 记录最近一次尝试（含失败），避免时钟重复尝试同一曲目。
    fn maybe_preload_next(&mut self) {
        let Some(next_id) = self.peek_next_track_id() else {
            return;
        };
        if self.preload_attempted.as_deref() == Some(next_id.as_str()) {
            return;
        }
        let Some(track) = self.track_map.get(&next_id).cloned() else {
            self.preload_attempted = Some(next_id);
            return;
        };
        if track.file_path.is_empty() {
            self.preload_attempted = Some(next_id);
            return;
        }
        // 兜底解码曲目不进原生预加载链路（解码必败，且 swap_to_next 可能误接管）
        if self.track_needs_compat(&next_id) {
            self.preload_attempted = Some(next_id);
            return;
        }
        self.preload_attempted = Some(next_id.clone());
        // 与 play 保持一致：CUE 分轨每轨都带 (起点, 时长) 区间（首轨起点为 0 也带时长），
        // 使预加载/无缝衔接同样走 ffmpeg 输入 seek，避免 rodio try_seek 竞态导致从头播。
        let cue_range = if track.is_cue {
            Some((track.cue_offset.unwrap_or(0.0), track.duration))
        } else {
            None
        };
        let sacd_idx = if track.is_sacd {
            Some(track.sacd_track_index)
        } else {
            None
        };
        match self.engine.preload(
            std::path::PathBuf::from(&track.file_path),
            self.replaygain_of(&track),
            cue_range,
            sacd_idx,
        ) {
            Ok(()) => {
                // 预加载成功即进入待命链路；不向前端推送事件——
                // 预加载是内部优化，无需在界面上提示「正在准备下一首」
                self.preloaded_track_id = Some(next_id);
            }
            Err(_) => {
                // 预加载失败：切歌时走普通 play（play_or_skip 会处理跳过）。
                // 预加载是内部优化，失败不影响播放，静默即可
            }
        }
    }

    /// 取下一曲 id（不推进 index）。Shuffle 下预加载时随机选定，
    /// on_track_ended 以 preloaded_track_id 为准定位 index，保证两者一致。
    /// 需 `&mut self`：Shuffle 模式会按需重建洗牌排列。
    fn peek_next_track_id(&mut self) -> Option<String> {
        let idx = self.next_index()?;
        self.context
            .as_ref()
            .and_then(|c| c.track_ids.get(idx).cloned())
    }

    /// Fisher-Yates 洗牌 `0..n`，并把 `start` 旋到最前：
    /// 保证「当前曲目仍是起点、其余按随机顺序播放」。
    fn rebuild_shuffle_order(&mut self, n: usize, start: usize) {
        if n == 0 {
            self.shuffle_order.clear();
            return;
        }
        // 无网同步续播开启：冷却中的曲目延后；有统计时用确定性排序键替代随机洗牌。
        if self.sync_resume_enabled {
            let cooled = self.cooldown_marks_for_queue();
            let stats = self.playback_stats_for_queue();
            let has_stats = stats
                .iter()
                .any(|m| m.stats.played_count > 0 || m.stats.skip_count > 0);
            if has_stats {
                self.shuffle_order =
                    build_round_order_deferred_with_stats(n, start, &cooled, &stats);
                return;
            }
            // 没有任何统计记录时保持历史冷却/随机行为，不改变默认听感。
            if !cooled.is_empty() {
                self.shuffle_order = build_round_order_deferred(n, start, &cooled);
                return;
            }
        }
        let mut order: Vec<usize> = (0..n).collect();
        let mut rng = rand::thread_rng();
        for i in (1..n).rev() {
            let j = rng.gen_range(0..=i);
            order.swap(i, j);
        }
        // 把 start 旋到最前，使当前曲目从排列首部开始
        if let Some(pos) = order.iter().position(|&x| x == start) {
            order[..=pos].rotate_right(1);
        }
        self.shuffle_order = order;
    }

    /// 重新洗牌一轮（用于一轮播完），并避免把 `avoid` 放在第一位
    /// （避免一轮结束时立刻重播刚播完的那首）。
    fn reshuffle_avoiding(&mut self, n: usize, avoid: usize) {
        if n == 0 {
            self.shuffle_order.clear();
            return;
        }
        // 无网同步续播开启：冷却曲目延后，且刚播完的曲目强制排到本轮末尾；
        // 有统计记录时同时应用播放/跳过排序键。
        if self.sync_resume_enabled {
            let cooled = self.cooldown_marks_for_queue();
            let stats = self.playback_stats_for_queue();
            let has_stats = stats
                .iter()
                .any(|m| m.stats.played_count > 0 || m.stats.skip_count > 0);
            self.shuffle_order = if has_stats {
                build_round_order_deferred_avoiding_with_stats(n, avoid, &cooled, &stats)
            } else {
                build_round_order_deferred_avoiding(n, avoid, &cooled)
            };
            return;
        }
        let mut order: Vec<usize> = (0..n).collect();
        let mut rng = rand::thread_rng();
        for i in (1..n).rev() {
            let j = rng.gen_range(0..=i);
            order.swap(i, j);
        }
        if n > 1 && order[0] == avoid {
            order.swap(0, 1);
        }
        self.shuffle_order = order;
    }

    /// 确保洗牌排列与当前队列匹配；不匹配则从当前曲目重建
    fn ensure_shuffle_order(&mut self, n: usize) {
        if self.shuffle_order.len() != n {
            self.rebuild_shuffle_order(n, self.index.min(n.saturating_sub(1)));
        }
    }

    /// 当前曲目在洗牌排列中的位置
    fn shuffle_pos_of(&self, n: usize) -> usize {
        self.shuffle_order
            .iter()
            .position(|&x| x == self.index)
            .unwrap_or(0)
            .min(n.saturating_sub(1))
    }

    /// 上下文（队列）变更后同步洗牌排列：
    /// - 随机模式且队列 > 1：以当前曲目为起点重建洗牌排列；
    /// - 否则清空排列（节省内存，非随机模式不依赖它）。
    fn sync_shuffle_after_context_change(&mut self) {
        // 延迟构建洗牌排列：不在「起播路径」上同步做 Fisher-Yates，避免大队列阻塞
        // 起播。当前曲目（self.index）天然成为下一轮排列的首位——`ensure_shuffle_order`
        // 首次被 `next_index` 调用时才按当前曲目重建并旋到最前（详见该方法）。
        // 即使用户点「播放全部」时曲目很多，被选中的那首也会立刻开始播放，其余在后台
        // 洗牌（约 50ms 后的预加载 / 切歌时才用到），无需等待重排完成。
        self.shuffle_order.clear();
    }

    fn next_index(&mut self) -> Option<usize> {
        let ctx = self.context.as_ref()?;
        if ctx.track_ids.is_empty() {
            return None;
        }
        // 跨设备交接的临时窗口上下文（≤20 首）：播到窗口尾即停，不回绕。
        // RepeatAll/Shuffle 的取模/重洗牌会在这个小队列里无限循环，
        // 表现为「接续播放几首后又从头循环交接曲目」的错误队列。
        let sync_window = matches!(ctx.source, super::state::PlayContextSource::Custom);
        match self.snapshot.mode {
            PlayMode::RepeatOne => Some(self.index),
            PlayMode::Order => {
                if self.index + 1 < ctx.track_ids.len() {
                    Some(self.index + 1)
                } else {
                    None
                }
            }
            PlayMode::RepeatAll => {
                if sync_window && self.index + 1 >= ctx.track_ids.len() {
                    None
                } else {
                    Some((self.index + 1) % ctx.track_ids.len())
                }
            }
            PlayMode::Shuffle => {
                let n = ctx.track_ids.len();
                if n <= 1 {
                    // 单曲窗口：交接上下文播完即停，否则原地打转
                    if sync_window {
                        None
                    } else {
                        Some(0)
                    }
                } else {
                    self.ensure_shuffle_order(n);
                    let pos = self.shuffle_pos_of(n);
                    if pos + 1 < n {
                        Some(self.shuffle_order[pos + 1])
                    } else if sync_window {
                        // 交接窗口一轮播完即停，不重新洗牌回绕
                        None
                    } else {
                        // 一轮播完：重新洗牌继续（随机模式不停止），
                        // 避免立刻重播刚播完的那首
                        self.reshuffle_avoiding(n, self.index);
                        Some(self.shuffle_order[0])
                    }
                }
            }
        }
    }

    fn next_track_id(&mut self) -> Option<String> {
        let idx = self.next_index()?;
        self.index = idx;
        self.context
            .as_ref()
            .and_then(|c| c.track_ids.get(idx).cloned())
    }

    /// 当前播放上下文（队列）快照，供命令层判断续播/连播目标
    pub fn current_context(&self) -> Option<PlayContext> {
        self.context.clone()
    }

    /// 该曲目是否需要前端 wasm 兜底解码（不进原生引擎）。
    /// ffmpeg 可用时，冷门格式（ape/dsd/dts/wma/wv/tta/tak/aiff 等）由引擎内
    /// ffmpeg 子进程流式解码为 PCM 管道播放——秒级出声、可 seek、支持预加载；
    /// 仅 ffmpeg 缺失时才交给前端 wasm 整文件解码兜底。
    pub fn track_needs_compat(&self, id: &str) -> bool {
        let Some(track) = self.track_map.get(id) else {
            return false;
        };
        // 启用进程内 FFmpeg 后，APE / DTS / DSD / WavPack / TTA / TAK 及伪装 WAV
        // 全部由 FfmpegSource 解成 s16 PCM，不再需要前端 wasm 整文件兜底。
        if cfg!(all(target_os = "android", feature = "ffmpeg-decode")) {
            return false;
        }
        let ext = std::path::Path::new(&track.file_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        // Android：内置解码器覆盖的格式一律进原生引擎，不触发前端 WASM 兜底。
        // 其余格式（ape/wv/tta/tak/dsd…）仍可走随包内置的 FFmpeg.wasm，
        // 但全程不涉及任何「安装第三方解码组件」的用户操作。
        #[cfg(target_os = "android")]
        {
            let p = std::path::Path::new(&track.file_path);
            // 伪装容器的压缩流（DTS/WavPack/APE in WAV、非 PCM 的 EXTENSIBLE、
            // RF64）必须显式改道前端 FFmpeg.wasm。这里若只写「确认原生才 return
            // false」，遇到 .wav 会继续落到下面的 native 分支而返回 false，
            // 引擎无条件用 BuiltinSource 按 PCM 直读压缩比特流 —— 正是白噪音来源。
            if crate::player::builtin::needs_compat_container(p) {
                return true;
            }
            // 其余内置格式（flac/wav/aiff/m4a/mp3…）走原生 symphonia；
            // 不落到下面桌面版的 NATIVE_EXT 白名单，避免 m4a/aac 等被误判为需兜底。
            if crate::player::builtin::is_builtin_format(p) {
                return false;
            }
        }
        let native = matches!(
            ext.as_str(),
            "mp3" | "flac" | "ogg" | "oga" | "opus" | "aac" | "m4a" | "wav"
        );
        if native {
            return false;
        }
        !super::engine::ffmpeg_available()
    }

    pub fn next(&mut self) -> Option<String> {
        self.next_track_id()
    }

    pub fn previous(&mut self) -> Option<String> {
        let ctx = self.context.as_ref()?;
        if ctx.track_ids.is_empty() {
            return None;
        }
        let idx = if self.index == 0 {
            ctx.track_ids.len() - 1
        } else {
            self.index - 1
        };
        self.index = idx;
        ctx.track_ids.get(idx).cloned()
    }

    /// 预览「下一首」id（不改队列索引）：命令层据此预取 Track，
    /// 再以 `advance_and_play` 在同一临界区内完成推进 + 起播。
    pub fn peek_next_id(&mut self) -> Option<String> {
        let idx = self.next_index()?;
        self.context.as_ref()?.track_ids.get(idx).cloned()
    }

    /// 预览「上一首」id（不改队列索引）
    pub fn peek_previous_id(&self) -> Option<String> {
        let ctx = self.context.as_ref()?;
        if ctx.track_ids.is_empty() {
            return None;
        }
        let idx = if self.index == 0 {
            ctx.track_ids.len() - 1
        } else {
            self.index - 1
        };
        ctx.track_ids.get(idx).cloned()
    }

    /// 推进到下一首（`backwards = false`）或上一首并起播。
    ///
    /// 推进与起播在同一临界区完成，消除旧实现「命令层先 next() 释放锁、
    /// 再重新加锁 play()」的窗口——该窗口内 50ms 时钟线程的 `on_track_ended`
    /// 可能再次推进索引并起播，导致跳两首 / 事件乱序 / 双链路交叉淡化。
    /// `track` 应为调用方用 `peek_*_id` 预取的曲目；若窗口期内队列已被
    /// 时钟推进，以本曲目为准校正索引，保证播放用户点选的那一首。
    pub fn advance_and_play(
        &mut self,
        backwards: bool,
        track: &Track,
        app: &AppHandle,
    ) -> AppResult<()> {
        // 显式上一曲/下一曲属于主动跳过：只在推进成功后记 skip_count，
        // 队列为空时不计数；当前曲目 id 必须在 self.next() 改索引前取好。
        let current_id = self.snapshot.track_id.clone().unwrap_or_default();
        let id = if backwards {
            self.previous()
        } else {
            self.next()
        }
        .ok_or_else(|| AppError::Player("队列为空".into()))?;
        self.record_playback_stat(app, &current_id, false);
        if id != track.id {
            if let Some(ctx) = self.context.as_mut() {
                if let Some(pos) = ctx.track_ids.iter().position(|x| x == &track.id) {
                    self.index = pos;
                }
            }
        }
        self.play_once(track, None, app, false, false)
    }

    pub fn dispose(&mut self) -> AppResult<()> {
        self.engine.stop()?;
        Ok(())
    }
}

impl Default for PlayerHandle {
    fn default() -> Self {
        Self::new(spawn_engine())
    }
}

/// 启动进度时钟线程。
///
/// 播放态步进 50ms：自动连播的换曲判定精度直接决定续播间隔（250ms 步进会在
/// 曲末留下可感知的静音），50ms 已低于人耳对「接缝」的感知阈值。
/// 非播放态降到 500ms：暂停/停止时位置不变，50ms 唤醒纯属空转，移动端会
/// 持续阻止 CPU 进入低功耗状态。恢复播放由命令立即驱动，不依赖时钟唤醒。
pub fn spawn_progress_clock(
    handle: Arc<Mutex<PlayerHandle>>,
    app: AppHandle,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // 曲库「好状态」快照心跳：每 5 分钟尝试一次（db 内部按 5 分钟节流，
        // 与扫描后的快照合并去重）。这样即便用户长时间不扫描、只改收藏/歌单/
        // 最近播放，异常退出后的回退点也最多落后 5 分钟。
        let mut last_snapshot = std::time::Instant::now();
        loop {
            let playing = handle
                .lock()
                .map(|h| h.snapshot.status == PlaybackStatus::Playing)
                .unwrap_or(false);
            let interval = if playing {
                ACTIVE_CLOCK_INTERVAL_MS
            } else {
                IDLE_CLOCK_INTERVAL_MS
            };
            std::thread::sleep(std::time::Duration::from_millis(interval));
            {
                if let Ok(mut h) = handle.lock() {
                    h.tick(&app);
                }
            }
            // 只在播放态做 5 分钟快照心跳：整夜待机时不再周期性唤醒 CPU 与闪存写盘。
            // 曲库变更在扫描/编辑时已有独立快照路径，退出时也会落盘。
            if playing && last_snapshot.elapsed() >= std::time::Duration::from_secs(300) {
                last_snapshot = std::time::Instant::now();
                if let Some(state) = app.try_state::<crate::AppState>() {
                    // 后台独立连接执行 VACUUM INTO，不持 library 锁、不阻塞 UI。
                    crate::library::db::commit_good_detached(&state.library_path);
                }
            }
            // 应用退出时进程终止，线程随之结束
        }
    })
}

fn emit(app: &AppHandle, event: PlaybackEvent) {
    let _ = app.emit("playback://event", &event);
}
