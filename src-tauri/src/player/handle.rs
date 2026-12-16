//! 播放状态机：管理当前播放状态、队列上下文、自动连播、事件推送
//! 位置追踪由本状态机负责（引擎线程不回传位置），通过 Instant 计时。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, TryLockError};
use std::time::{Duration, Instant};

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
    next_skippable_index, CooldownMark, PlaybackMark,
};
use super::state::{
    PlayContext, PlayMode, PlaybackEvent, PlaybackSnapshot, PlaybackStatus, SleepTimerStatus,
};
use crate::library::history::CooldownScope;

/// 单个进度时钟 tick 内预加载最多探测的候选数。
///
/// 探测在持有 player 锁的线程上进行，`path.exists()` 对掉线 NAS 的 SMB stat
/// 可达数十秒；限制每 tick 深度，避免一次 tick 把整队列坏曲全探测一遍而长期
/// 持锁（表现为界面"未响应"）。剩余候选由后续 tick 继续，最终仍会跳过。
const PRELOAD_MAX_PROBE_PER_TICK: usize = 5;

/// 本次 tick 的预加载探测预算 = min(队列长度, 上限)，至少 1。
fn preload_probe_budget(queue_len: usize) -> usize {
    queue_len.max(1).min(PRELOAD_MAX_PROBE_PER_TICK)
}

/// 预加载坏曲标记的 TTL：本地文件不存在等结果可能是暂时性的（SAF 授权延迟、
/// 临时 IO 抖动）——Android 上尤其常见，整会话不失效会误拉黑好曲、破坏连续
/// 播放。到期自动恢复候选资格；真坏曲到期后会被重新探测并重新写入，不会
/// 被每 tick 反复尝试（每次探测仍受每 tick 预算与 preload_attempted 门控）。
const PRELOAD_FAILED_TTL: Duration = Duration::from_secs(120);

/// 曲末硬上限的安全边界：有效播放位置超过「有效时长 + 30s」仍未结束才强制
/// 判定曲末。口径必须用倍速折算后的位置 —— 旧口径用墙钟时长，0.5x 时会
/// 在音频只播到一半时误切，2x 时真实位置早已越过却迟迟不切。
const HARD_END_GRACE_MS: u64 = 30_000;

/// 起播后的墙钟硬上限：dur=0、曲库时长=0、探测又失败时，三个曲末条件
/// （有效时长 / 时长到达 / sink 排空）可能同时失效，导致曲目永久不切歌。
/// 15 分钟足够长，不会误切正常曲目，又能兜住坏数据导致的自动续播卡死。
const WALL_CLOCK_END_CAP_MS: u128 = 15 * 60 * 1000;

/// sink 排空探询节流：进度时钟每 50ms 持锁调用，探询若走引擎命令通道
/// （同步回执）必然放大持锁时长。250ms（约 5 个 tick 一次）足够及时，
/// 又把引擎通道压力降到 1/5；曲末硬上限仍每 tick 判定，不受此节流影响。
const SINK_ENDED_POLL_INTERVAL_MS: u128 = 250;

fn preload_failed_blocked(at: Option<Instant>, now: Instant, ttl: Duration) -> bool {
    at.is_some_and(|failed_at| now.duration_since(failed_at) < ttl)
}

fn hard_deadline_reached(pos: u64, effective_dur: u64) -> bool {
    effective_dur > 0 && pos >= effective_dur.saturating_add(HARD_END_GRACE_MS)
}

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

/// 自动连播重试链在持 player 锁的 tick 内执行时，单曲起播的引擎回执短超时。
/// 引擎线程一旦卡死，20s×20 首=400s 持锁会让界面彻底无响应（实测持锁 300s+）。
/// 3s 足够健康引擎完成起播（正常回执仅毫秒级），卡死时则快速失败跳过。
const AUTOPLAY_ACK_TIMEOUT: Duration = Duration::from_secs(3);

/// 自动连播重试链的**总时间预算**：即便逐首用短超时，也要给整条链设硬上限，
/// 防止极端情况下（大量坏曲 + 慢盘）累计持锁仍过长。超预算立即停止连播。
const AUTOPLAY_RETRY_BUDGET: Duration = Duration::from_secs(12);

/// 时长探测的持锁安全包装。
///
/// 本函数调用点全部在持 player 锁的进度时钟 / 播放命令 / 换曲路径上。ffmpeg
/// libavformat 的 `stimeout` 只对网络协议生效，对本地文件与 Android SAF 镜像的
/// 真实路径完全无效——一次病态文件的 avformat open 能阻塞数分钟，冻结整个界面
/// （实测日志曾因此持锁 7 分钟）。因此这里**一律不碰 ffmpeg**：时长只信任曲库
/// scan 阶段已解析的元数据；返回 None 表示"用曲库值"，进度与续播另有墙钟兜底和
/// sink 排空判定，不依赖这里的探测。
fn probe_duration_for_playback(_path: &std::path::Path) -> Option<u64> {
    None
}

/// 连续"异常秒切"多少首后判定解码链路不可用并停止（解码器缺失/批量损坏时避免无声快进）
const ABRUPT_END_LIMIT: usize = 8;
/// 缺少 ReplayGain 峰值标签时的保守峰值（-1 dBFS）。播放侧已不再按 1/peak 硬压增益，
/// 这里只保证返回结构完整，避免有增益无峰值的曲目被整体跳过归一化。
const DEFAULT_REPLAYGAIN_PEAK: f32 = 0.891_250_9;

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

/// 兜底增益（dB，`f32` 位模式存原子）：曲目既无内嵌标签、也无分析结果时使用。
///
/// 取值来源 = **曲库已分析曲目增益中位数**（见 `LibraryStore::replaygain_median_db`），
/// 曲库暂无任何数据时为 0dB（等价于不调整）。这样冷启动期（绝大多数曲目还没分析）
/// 也不会整库打回 1.0 增益——那是「部分曲目几乎听不到、部分曲目炸响」的另一半原因。
/// 用原子而非每次查询曲库：起播/恢复/seek/预加载都在持播放锁的热路径上，
/// 不能再叠加曲库锁（会引入锁序倒置风险）。分析写回后由
/// [`refresh_loudness_fallback`] 刷新，下次播放即用真实值。
static LOUDNESS_FALLBACK_DB_BITS: AtomicU32 = AtomicU32::new(0.0f32.to_bits());

/// 当前兜底增益（dB）。
pub fn loudness_fallback_db() -> f32 {
    f32::from_bits(LOUDNESS_FALLBACK_DB_BITS.load(Ordering::Relaxed))
}

/// 用曲库已分析曲目增益中位数刷新兜底增益。曲库无数据 → 回落 0dB。
///
/// 调用时机：启动装载曲库后、扫描提交后、批量/单曲响度分析写回后。
pub fn refresh_loudness_fallback(library: &crate::library::store::LibraryStore) {
    let db = library.replaygain_median_db().unwrap_or(0.0);
    let db = if db.is_finite() { db } else { 0.0 };
    LOUDNESS_FALLBACK_DB_BITS.store(db.to_bits(), Ordering::Relaxed);
}

/// 把一次播放收口统计写入曲库；成功时返回最新统计供内存副本对齐。
/// 只允许在已拿到 library 锁的调用方内使用，函数本身不再获取任何锁。
fn persist_playback_stat(
    library: &crate::library::store::LibraryStore,
    canonical_id: &str,
    completed: bool,
) -> Option<PlaybackStats> {
    let current = library.playback_stats(canonical_id);
    let stats = bump(
        current.as_ref(),
        canonical_id,
        completed,
        now_epoch_ms() as i64,
    );
    library.save_playback_stats(&stats).ok()?;
    Some(stats)
}

/// 分析并发槽位（RAII）：离开作用域自动归还 `RG_SEM`。
///
/// 供 `library_analyze_loudness_missing` 等**命令层**批量分析共享同一并发上限——
/// 播放期后台分析与一键全库分析合计不超过 `MAX_RG_CONCURRENT` 个解码任务，
/// 避免车机 / 低配机被全库解码打满 CPU。
pub struct LoudnessAnalysisSlot {
    _private: (),
}

impl Drop for LoudnessAnalysisSlot {
    fn drop(&mut self) {
        RG_SEM.release();
    }
}

/// 阻塞获取一个分析槽位（应在 `spawn_blocking` 线程内调用，勿占用异步线程）。
pub fn acquire_loudness_slot() -> LoudnessAnalysisSlot {
    RG_SEM.acquire();
    LoudnessAnalysisSlot { _private: () }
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
    /// sink 排空探询的上次时刻与最近结果（tick 内节流复用，见
    /// SINK_ENDED_POLL_INTERVAL_MS）。切歌时重置，避免旧曲目结果误判新曲目。
    last_sink_poll_at: Option<Instant>,
    last_sink_ended: bool,
    /// Android：上次尝试重建停摆输出流（防抖，避免每个 tick 重复 reopen_stream）。
    last_stream_recover: Option<Instant>,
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
    /// 预加载已确认无法播放的曲目（id → 失败时刻，TTL 见 PRELOAD_FAILED_TTL）。
    /// peek_next_track_id / next_index 会自动跳过 TTL 内的坏曲，避免在曲末才卡住；
    /// 超时后自动恢复候选资格（Android SAF 首访误判 / 临时 IO 抖动不被整会话拉黑）。
    preload_failed_ids: HashMap<String, Instant>,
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
            last_sink_poll_at: None,
            last_sink_ended: false,
            last_stream_recover: None,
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
            preload_failed_ids: HashMap::new(),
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

        // 本方法在持 player 锁的 tick / skip 路径上调用。若 library 此刻被别的任务
        // 持有（并等待 player），同步 `lock()` 就是 AB-BA 死锁。这里只做非阻塞
        // try_lock；拿不到就把落库投递到独立后台任务，绝不持 player 锁等待 library。
        let saved_stats = match state.library.try_lock() {
            Ok(library) => persist_playback_stat(&library, &canonical_id, completed),
            Err(TryLockError::Poisoned(poisoned)) => {
                persist_playback_stat(&poisoned.into_inner(), &canonical_id, completed)
            }
            Err(TryLockError::WouldBlock) => {
                let app_bg = app.clone();
                let id_bg = canonical_id.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let Some(state) = app_bg.try_state::<crate::AppState>() else {
                        return;
                    };
                    let library = match state.library.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    let _ = persist_playback_stat(&library, &id_bg, completed);
                });
                None
            }
        };
        if let Some(stats) = saved_stats {
            // 同步路径拿到了最新统计，内存副本立即对齐；异步落库失败不影响播放。
            self.playback_stats.insert(canonical_id, stats);
        }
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
        let start = if self.snapshot.mode == PlayMode::Shuffle
            && self.shuffle_order.len() == n
        {
            self.shuffle_order
                .iter()
                .position(|&x| x == self.index)
                .unwrap_or(0)
        } else {
            self.index
        };
        // 关键：绝不取模回绕到队列开头。跨设备交接窗口若把已播过的头部曲目
        // 重新塞进 upcoming，对端接管后会再播一遍，形成「几首歌在两台设备间
        // 来回播」的小循环。宁可窗口短（甚至为空），也不回绕。
        let order = linear_window_indices(start, n);
        let mut seen = std::collections::HashSet::new();
        for idx in order.into_iter().take(limit) {
            if let Some(id) = ctx.track_ids.get(idx) {
                // 交接窗口内也去重：同一首歌的多个本地副本只带一首。
                if seen.insert(id) {
                    out.push(id.clone());
                }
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
        // 同步接管为用户主动操作（非 tick 持锁路径），用完整引擎超时。
        self.play_once(track, Some(context), app, false, false, Duration::from_secs(20))?;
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

    /// 响度分析写回后同步播放器内曲目缓存，避免下一次播放仍用旧的 ReplayGain 值。
    pub fn update_track_replaygain(&mut self, track_id: &str, gain_db: f32, peak: f32) {
        if let Some(track) = self.track_map.get_mut(track_id) {
            track.replaygain_db = Some(gain_db);
            track.replaygain_peak = Some(peak);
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
        // 用户主动播放：在命令层的 spawn_blocking 线程执行（不占 tick 锁），
        // 用完整引擎超时与较宽的跳过预算，保证慢速但正常的起播不被误判。
        self.play_or_skip(track, context, app, true, Duration::from_secs(20), Duration::from_secs(60))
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
        ack_timeout: Duration,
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
            self.index = ctx.resolve_start_index(&track.id);
            // startIndex 仅本次起播定位用：落盘前清掉，避免断点恢复时再次误用旧下标
            let mut ctx = ctx;
            ctx.start_index = None;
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
                start_index: None,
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
            // 无新上下文但已有队列（如前端单曲播放未带 context）：按曲目重定位，
            // 避免 self.index 停留在旧曲目导致“下一首”跳出当前队列语义。
            self.index = idx;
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

        // ——— 网络路径 preflight 预检 ———
        // 放在 engine.play() 之前：engine 线程 File::open 卡在 SMB 挂载点时
        // recv_engine_ack 有 20s 超时，但超时前 player 锁一直被 play_once 持有，
        // UI 命令排队。preflight 用带超时的 TCP 探测（最多 ~1.6s），失败即拉黑，
        // 绝不阻塞 player 锁。不可达共享后续曲目零等待跳过。
        // 本地路径完全不走 preflight（is_network_path 返回 false）。
        if crate::player::net_guard::is_network_path(&track.file_path) {
            if let Err(reason) = crate::player::net_guard::preflight(&track.file_path) {
                let err = crate::error::AppError::NetworkUnreachable(reason);
                crate::player::trace::log(format!(
                    "[play] 预检未通过（网络共享不可达），跳过: {} (id={})",
                    track.file_path, track.id
                ));
                // 静默跳过：不进 Error 态、不写 error/error_code、不 emit。
                // 中间失败由 play_or_skip 立即尝试下一首；全部失败时它统一静默停播。
                // 若这里写 Error，即使下一首正常播放，前端 watch 也会闪一次错误态。
                self.play_started_at = None;
                return Err(err);
            }
        }

        let play_result = if resume_ms > 0 {
            self.engine.play_at_timeout(
                std::path::PathBuf::from(&track.file_path),
                resume_ms,
                gain,
                cue_range,
                ack_timeout,
            )
        } else {
            self.engine.play_timeout(
                std::path::PathBuf::from(&track.file_path),
                gain,
                cue_range,
                sacd_idx,
                ack_timeout,
            )
        };
        match play_result {
            Ok(_) => {
                self.snapshot.status = PlaybackStatus::Playing;
                self.snapshot.duration_ms = (track.duration * 1000.0) as u64;
                // 时长兜底：曲库中时长为 0（lofty 无法解析的旧数据）时用 ffprobe 探测，
                // 否则进度条不推进、自动连播失效
                if self.snapshot.duration_ms == 0 {
                    // 网络路径跳过 ffmpeg 探测（UNC 的 file 协议无 stimeout，掉线时
                    // 会无界阻塞并持锁冻结界面），时长信任曲库元数据。
                    if let Some(d) = probe_duration_for_playback(std::path::Path::new(&track.file_path)) {
                        self.snapshot.duration_ms = d;
                    }
                }
                self.position_offset_ms = resume_ms;
                self.snapshot.position_ms = resume_ms;
                self.play_started_at = Some(Instant::now());
                self.last_sink_poll_at = None;
                self.last_sink_ended = false;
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
                crate::player::trace::log(format!(
                    "[play] engine 播放失败: {} (id={} resume_ms={resume_ms}) err={e}",
                    track.file_path, track.id
                ));
                // 回收半初始化的播放链路，避免残留 sink 影响下一次尝试
                let _ = self.engine.stop();

                // ——— 网络路径 engine 失败 → 静默跳过 ———
                // preflight 刚通过但 engine 内部 File::open / 解码仍失败，
                // 说明共享在 preflight 之后瞬间掉线（少见但可能）。此时把
                // 错误转为 NetworkUnreachable 并拉黑，后续曲目零等待跳过。
                // 对网络路径不 emit Error 事件，避免打扰用户。
                let is_net = crate::player::net_guard::is_network_path(&track.file_path);
                let e = if is_net {
                    crate::player::net_guard::blacklist(
                        &track.file_path,
                        &format!("engine 播放失败：{}", e),
                    );
                    let net_err = crate::error::AppError::NetworkUnreachable(
                        "网络共享不可达（engine 打开失败）".to_string(),
                    );
                    crate::player::trace::log(format!(
                        "[play] engine 打开网络路径失败，已拉黑: {} (id={})",
                        track.file_path, track.id
                    ));
                    net_err
                } else {
                    e
                };

                self.play_started_at = None;
                if is_net {
                    // 网络共享打开失败：静默跳过，不写 Error 态 / error / error_code、
                    // 不 emit。play_or_skip 会立即尝试下一首，全部失败时静默停播。
                    crate::player::trace::log(format!(
                        "[play] 网络路径引擎失败，静默跳过: {} (id={})",
                        track.file_path, track.id
                    ));
                } else {
                    // 本地曲目错误按既有错误态播报；错误码随快照下发，前端据此
                    // 判断是否弹出「安装解码组件」引导（如 DEPENDENCY_MISSING）。
                    self.snapshot.status = PlaybackStatus::Error;
                    self.snapshot.error = Some(e.to_string());
                    self.snapshot.error_code = Some(e.code().to_string());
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
            self.index = ctx.resolve_start_index(&track.id);
            let mut ctx = ctx;
            ctx.start_index = None;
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
                start_index: None,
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
        // 网络路径跳过无界 ffmpeg open，时长信任曲库元数据。
        if let Some(ms) = probe_duration_for_playback(std::path::Path::new(&track.file_path)) {
            self.snapshot.duration_ms = ms;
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

    /// 播放；失败时自动跳过无法播放的曲目。
    /// 顺序模式按物理队列向后找；随机模式沿当前 shuffle 排列向后找（不再回绕到队首）。
    /// 最多尝试 MAX_AUTO_SKIP 首，全部失败时只播报一次最终错误。
    /// `resume_memory=false`（自动连播）时不读取按曲目续播记忆。
    fn play_or_skip(
        &mut self,
        track: &Track,
        context: Option<PlayContext>,
        app: &AppHandle,
        resume_memory: bool,
        ack_timeout: Duration,
        retry_budget: Duration,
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
        // 重试链总时间预算：即使逐首短超时，也要给整条链设硬上限，
        // 防止引擎卡死时累计持锁过长（持锁 tick 路径传 AUTOPLAY_RETRY_BUDGET）。
        let deadline = Instant::now() + retry_budget;

        loop {
            // 超时预算耗尽：停止重试，避免持锁 tick 长时间不返回。
            if skipped > 0 && Instant::now() >= deadline {
                crate::player::trace::log(format!(
                    "[play_or_skip] 重试总预算 {:?}ms 耗尽，停止连播（已跳过 {skipped} 首）",
                    retry_budget.as_millis()
                ));
                let _ = self.engine.stop();
                self.play_started_at = None;
                let message = last_err
                    .as_ref()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "无法播放".to_string());
                self.snapshot.status = PlaybackStatus::Error;
                self.snapshot.error = Some(message.clone());
                emit(app, PlaybackEvent::Error {
                    message: format!("{message}（连续 {skipped} 首曲目无法播放，已停止）"),
                    track_id: Some(current.id.clone()),
                });
                return Err(last_err.unwrap_or_else(|| {
                    AppError::Player("没有可播放的曲目".to_string())
                }));
            }
            tried.insert(current.id.clone());
            match self.play_once(&current, pending_ctx.take(), app, true, resume_memory, ack_timeout) {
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
                    // 网络路径不可达 → 静默跳过，不向前端 emit Error 事件。
                    // 用户不应被掉线的共享反复打扰；net_guard 已拉黑该共享，
                    // 后续同一共享的曲目零等待跳过。只有非网络错误才记录
                    // last_err 并在候选耗尽时播报。
                    let is_silent_skip = matches!(
                        &e,
                        crate::error::AppError::NetworkUnreachable(_)
                    );
                    if !is_silent_skip {
                        last_err = Some(e);
                    } else {
                        crate::player::trace::log(format!(
                            "[play_or_skip] 网络路径不可达，静默跳过: {} (id={})",
                            current.file_path, current.id
                        ));
                        last_err = Some(e); // 仍赋值，候选耗尽时据此判断是否静默停播
                    }
                    skipped += 1;
                    match self.next_skippable_id(&tried, skipped) {
                        Some((next_idx, next_id)) => {
                            // 跳过的曲目成为新的当前位置：否则下一次 next_index()
                            // 仍从失败的旧位置计算，随机模式下会回绕到队首/重播旧曲。
                            self.index = next_idx;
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
                            let message = last_err
                                .as_ref()
                                .map(|e| e.to_string())
                                .unwrap_or_else(|| "无法播放".to_string());
                            let all_network = last_err.as_ref().is_some_and(|e| {
                                matches!(e, crate::error::AppError::NetworkUnreachable(_))
                            });
                            if all_network {
                                // 全部候选都是网络路径不可达（网络盘掉线）：
                                // 完全静默停播——不进 Error 态、不写 error、不 emit。
                                // 队列/track_map 原样保留，用户换个位置重新挂上网络盘后，
                                // net_guard 黑名单到期 + 重试看门狗解除，这些曲目即恢复可播。
                                let _ = self.engine.stop();
                                self.play_started_at = None;
                                self.snapshot.status = PlaybackStatus::Stopped;
                                self.snapshot.error = None;
                                emit(app, PlaybackEvent::Status { status: PlaybackStatus::Stopped });
                                crate::player::trace::log(format!(
                                    "[play_or_skip] 所有候选均为网络路径不可达，静默停播（跳过 {skipped} 首，队列已保留）"
                                ));
                            } else {
                                // 非网络错误（解码器缺失 / 文件损坏）仍按既有错误态播报一次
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
                            }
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
        self.play_or_skip(&track, None, app, true, Duration::from_secs(20), Duration::from_secs(60))
    }

    /// 自动跳过专用：取未尝试过的下一首（返回物理下标 + id）。
    ///
    /// 随机模式沿当前 shuffle 排列推进，顺序/全部循环按物理队列推进；
    ///  any bad id 由 tried 集合排除，避免死循环与重复失败。
    fn next_skippable_id(
        &mut self,
        tried: &HashSet<String>,
        skipped: usize,
    ) -> Option<(usize, String)> {
        if skipped >= MAX_AUTO_SKIP {
            return None;
        }
        let (track_ids, shuffle, current) = {
            let ctx = self.context.as_ref()?;
            (
                ctx.track_ids.clone(),
                matches!(self.snapshot.mode, PlayMode::Shuffle) && ctx.track_ids.len() > 1,
                self.index,
            )
        };
        let n = track_ids.len();
        if n == 0 {
            return None;
        }
        let order = if shuffle {
            self.ensure_shuffle_order(n);
            self.shuffle_order.clone()
        } else {
            Vec::new()
        };
        let idx = next_skippable_index(shuffle, current, n, &order, |i| {
            track_ids.get(i).map_or(true, |id| {
                tried.contains(id) || self.id_is_unavailable(id)
            })
        })?;
        Some((idx, track_ids[idx].clone()))
    }

    /// 音频输出设备变化后重建输出流并从当前位置恢复（Android 耳机 / 蓝牙切换）。
    /// 不改状态机状态，也不发事件：进度条与 UI 保持连续。
    pub fn reopen_output(&mut self) -> AppResult<()> {
        let position = self.current_position();
        // reopen_stream 会 halt 预加载的 next sink 并清 next_path；若不同步清
        // handle 侧标记，曲末 swap_to_next 仍以为已有预加载 → 必失败（虽有回退，
        // 但每次设备切换都走慢路径）。清掉后下一 tick 会重新预加载。
        self.preloaded_track_id = None;
        self.preload_attempted = None;
        crate::player::trace::log(format!(
            "[handle] reopen_output 开始 pos={}ms path={:?} status={:?}",
            position,
            self.snapshot.track_id,
            self.snapshot.status
        ));
        let r = self.engine.reopen_stream(position);
        match &r {
            Ok(()) => crate::player::trace::log("[handle] reopen_output 成功"),
            Err(e) => crate::player::trace::log(format!("[handle] reopen_output 失败: {e}")),
        }
        r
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

    /// 下发 DSD 输出模式；DoP 从下一条 DSD 起播生效，不打断当前播放。
    pub fn set_dsd_mode(&mut self, mode: crate::player::DsdMode) {
        self.engine.set_dsd_mode(mode);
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
                self.last_sink_poll_at = None;
                self.last_sink_ended = false;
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
                self.last_sink_poll_at = None;
                self.last_sink_ended = false;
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
        // 专辑模式优先用专辑级增益（整专辑不忽大忽小），缺失则回退单曲级。
        // 峰值标签缺失不再让整首曲目放弃归一化：用保守峰值补齐即可，
        // 实际削波保护由 LoudnessGainSource 的逐样本限幅负责。
        if REPLAYGAIN_ALBUM_MODE.load(Ordering::Relaxed) {
            if let Some(db) = track.replaygain_album_db {
                return Some((
                    db,
                    track
                        .replaygain_album_peak
                        .unwrap_or(DEFAULT_REPLAYGAIN_PEAK),
                ));
            }
        }
        if let Some(db) = track.replaygain_db {
            return Some((db, track.replaygain_peak.unwrap_or(DEFAULT_REPLAYGAIN_PEAK)));
        }
        // 既无内嵌标签、也无分析结果 → 用曲库已分析曲目的增益中位数兜底
        // （曲库无任何数据时为 0dB，等价于不调整）。分析写回后 track.replaygain_db
        // 有值，下次播放自然走上面的真实值分支，兜底只是冷启动期的过渡。
        Some((loudness_fallback_db(), DEFAULT_REPLAYGAIN_PEAK))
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
                    // 曲库中位数随分析写回而变化：同步刷新兜底增益，
                    // 让后续「无数据曲目」的临时增益越来越贴近真实分布。
                    refresh_loudness_fallback(&library);
                }
                if let Ok(mut player) = state.player.lock() {
                    player.update_track_replaygain(&track_id, gain_db, peak);
                }
            }
        });
    }

    /// 由时钟线程调用：同步位置并决定是否切歌
    pub fn tick(&mut self, app: &AppHandle) {
        if self.snapshot.status == PlaybackStatus::Playing {
            let pos = self.current_position();
            self.snapshot.position_ms = pos;
            // Android：输出流停摆自愈（见 engine::ENGINE_STREAM_STALLED）。
            // Oboe/AAudio 流断开后 cpal/rodio 不会重建，所有曲目都会"进度照走但无声"。
            // 引擎线程检测到音频回调停摆后置位，这里按当前位置重建整条输出链路。
            // （该原子量仅在 Android 分支被置位，其它平台恒为 false。）
            if self.engine.is_stream_stalled() {
                let due = self
                    .last_stream_recover
                    .map(|t| t.elapsed().as_millis() >= 3000)
                    .unwrap_or(true);
                if due {
                    self.last_stream_recover = Some(Instant::now());
                    let recover_pos = self.current_position();
                    self.preloaded_track_id = None;
                    self.preload_attempted = None;
                    crate::player::trace::log(format!(
                        "[tick] 检测到音频输出流停摆，重建输出链路 pos={recover_pos}ms"
                    ));
                    match self.engine.reopen_stream(recover_pos) {
                        Ok(()) => crate::player::trace::log("[tick] 输出链路重建成功"),
                        Err(e) => {
                            crate::player::trace::log(format!("[tick] 输出链路重建失败: {e}"))
                        }
                    }
                }
            }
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
            // 时长兜底：dur=0（probe 失败）时用曲库元数据时长（track.duration * 1000，
            // lofty / symphonia 在扫描时已解析过），防止 Android 连播断点。
            let fallback_dur_ms = self.track_map.get(
                self.snapshot.track_id.as_deref().unwrap_or(""),
            ).map(|t| (t.duration * 1000.0) as u64).unwrap_or(0);
            let effective_dur = if dur > 0 { dur } else { fallback_dur_ms };
            // 曲末硬上限兜底（Android AAudio 的 sink.empty() 可能永不排空）：
            // 用倍速折算后的播放位置 pos 与「有效时长 + 30s 安全边界」比较。
            // 不能用墙钟时长 —— play_started_at 会被 seek / resume / 倍速切换
            // 重置，且 0.5x 时墙钟恒为音频位置的 2 倍（旧口径必然提前误切），
            // 2x 时又迟迟不切。pos 已含 position_offset_ms + 墙钟×倍速
            // （见 current_position），seek 后从新偏移继续累加，口径自然正确。
            // 最终兜底：起播后墙钟超过 15 分钟仍未切换即强制判曲末，避免时长
            // 未知（dur=0 且曲库时长=0 且探测失败）时三个条件全灭、永不切歌。
            let wall_cap_reached = self
                .play_started_at
                .map(|t| t.elapsed().as_millis() >= WALL_CLOCK_END_CAP_MS)
                .unwrap_or(false);
            let hard_deadline_reached =
                hard_deadline_reached(pos, effective_dur) || wall_cap_reached;

            let reached_duration = dur > 0 && pos >= dur.saturating_sub(crossfade_ms);
            // 兜底：时长未知（0）或解码器中途退出（如 ffmpeg 缺失/秒退）时，
            // sink 已排空即视为结束。600ms 宽限避免起流瞬间误判。
            // 探询走引擎命令通道（同步回执），每 50ms 持锁调用会放大压力：
            // 节流到每 SINK_ENDED_POLL_INTERVAL_MS 一次，结果缓存复用。
            // 引擎忙到回执超时（is_current_ended 内部短超时）时返回 false，
            // 本轮不误判、下一轮重试；曲末还有硬上限兜底，不会无限拖延。
            let grace_passed = self
                .play_started_at
                .map(|t| t.elapsed().as_millis() > 600)
                .unwrap_or(false);
            let poll_due = self
                .last_sink_poll_at
                .map(|t| t.elapsed().as_millis() >= SINK_ENDED_POLL_INTERVAL_MS)
                .unwrap_or(true);
            let sink_drained = if grace_passed && poll_due {
                self.last_sink_poll_at = Some(Instant::now());
                self.last_sink_ended = self.engine.is_current_ended();
                self.last_sink_ended
            } else {
                self.last_sink_ended
            };

            // 刚拖动过进度：独占输出 seek 会重建解码源（并重新打开独占客户端），
            // 起播瞬间位置推算与排空判定都不可信，1.5s 内不触发换曲。
            let seek_grace = self
                .last_seek_at
                .map(|t| t.elapsed().as_millis() < 1500)
                .unwrap_or(false);

            if seek_grace {
                // 保持当前曲目，等待新链路真正出声
            } else if reached_duration {
                // 正常播完（时长已知 + 墙钟追上 dur）
                crate::player::trace::log(format!(
                    "[tick] reached_duration：pos={}ms dur={}ms crossfade={}ms preloaded={}",
                    pos,
                    dur,
                    crossfade_ms,
                    self.preloaded_track_id.is_some()
                ));
                self.abrupt_end_streak = 0;
                self.on_track_ended(app);
            } else if hard_deadline_reached {
                // 墙钟硬上限兜底：dur=0 或 sink.empty() 在 Android AAudio 上失效时
                // 播到 fallback_dur + 30s 强制触发。计为正常播完（非 abrupt）。
                crate::player::trace::log(format!(
                    "[tick] 曲末硬上限触发：pos={}ms effective_dur={}ms dur={} sink_drained={}",
                    pos, effective_dur, dur, sink_drained,
                ));
                self.abrupt_end_streak = 0;
                self.on_track_ended(app);
            } else if sink_drained {
                // 提前排空：解码器缺失/文件损坏，也可能是 Android AAudio 上
                // sink.empty() 提前/频繁为 true（预加载的暂停 sink、解码秒退）。
                // 旧逻辑连续 8 首即把 status 置 Error 永久关闭自动连播，误判时
                // 表现为"播完几首后彻底不动"。这里降级为仅记录一次诊断并继续
                // 推进下一首——on_track_ended 会真正前移 index，不会原地打转。
                crate::player::trace::log(format!(
                    "[tick] sink_drained：pos={}ms dur={}ms effective_dur={}ms",
                    pos, dur, effective_dur
                ));
                self.abrupt_end_streak += 1;
                if self.abrupt_end_streak >= ABRUPT_END_LIMIT {
                    crate::player::trace::log(format!(
                        "[tick] 连续 {} 首疑似异常提前排空（pos={}ms），仅记录并继续自动连播",
                        self.abrupt_end_streak, pos,
                    ));
                    self.abrupt_end_streak = 0;
                }
                self.on_track_ended(app);
            }

            // 稳定播放超过 5s 视为解码链路健康，清除异常计数
            if pos > 5000 {
                self.abrupt_end_streak = 0;
            }
        }
    }

    fn on_track_ended(&mut self, app: &AppHandle) {
        let track_id = self.snapshot.track_id.clone().unwrap_or_default();
        crate::player::trace::log(format!(
            "[track-end] 曲目结束 id={} preloaded={:?} crossfade={}ms gapless={}",
            track_id, self.preloaded_track_id, self.crossfade_ms, self.gapless_active
        ));
        // 自然播完收口：played_count +1。与主动跳过严格分开，不放在 next_index()
        // 里，否则预加载 peek_next_track_id() 会额外计数。
        self.record_playback_stat(app, &track_id, true);
        emit(app, PlaybackEvent::Ended { track_id: track_id.clone() });

        // 睡眠定时器"播完当前曲目"已到期：停止而不连播
        if let Some(st) = &self.sleep_timer {
            if st.fired && st.wait_track_end {
                crate::player::trace::log("[track-end] 睡眠定时器到期，停止连播");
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
        let mut preloaded_track: Option<Track> = None;
        if let Some(preloaded_id) = self.preloaded_track_id.take() {
            // 把 index 定位到预加载曲目（Order/RepeatAll 与 peek 一致；Shuffle 以预加载时选定的为准）
            if let Some(idx) = self
                .context
                .as_ref()
                .and_then(|c| c.track_ids.iter().position(|id| id == &preloaded_id))
            {
                self.index = idx;
            }
            preloaded_track = self.track_map.get(&preloaded_id).cloned();
            if let Some(track) = self.track_map.get(&preloaded_id).cloned() {
                // 同专辑连续曲目走 gapless：引擎下一 tick 直接拉满增益，不产生淡变/静音段。
                self.engine.set_gapless(self.gapless_active);
                // 2s 有界超时：避免引擎卡住时把 player 锁（由 tick 线程持有）长期占用，
                // 导致 UI 命令全部 PLAYER_BUSY / 界面无响应。失败已有回退普通播放路径。
                let swap_result = self.engine.swap_to_next_timeout(Duration::from_secs(2));
                if let Err(e) = &swap_result {
                    crate::player::trace::log(format!(
                        "[track-end] swap_to_next 失败，回退普通播放: id={preloaded_id} err={e}"
                    ));
                    // 接管失败时不能残留 gapless 标记污染下一次手动切歌
                    self.engine.set_gapless(false);
                }
                if swap_result.is_ok() {
                    crate::player::trace::log(format!(
                        "[track-end] swap_to_next 成功: id={preloaded_id}"
                    ));
                    // 接管成功：直接进入 playing（跳过 Loading，避免切歌闪烁）
                    self.snapshot.status = PlaybackStatus::Playing;
                    self.snapshot.track_id = Some(track.id.clone());
                    self.snapshot.position_ms = 0;
                    self.snapshot.duration_ms = (track.duration * 1000.0) as u64;
                    if self.snapshot.duration_ms == 0 {
                        if let Some(ms) = probe_duration_for_playback(std::path::Path::new(&track.file_path)) {
                            self.snapshot.duration_ms = ms;
                        }
                    }
                    self.position_offset_ms = 0;
                    self.play_started_at = Some(Instant::now());
                    self.last_sink_poll_at = None;
                    self.last_sink_ended = false;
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
            // 接管失败时 index 已校正到预加载曲目 —— 若再走 next_track_id()
            // 会整首跳过（表现为连续播放时无故漏一首）。直接用普通路径
            // 播放预加载曲目本身；曲目已不存在才走 next_track_id 兜底。
            if let Some(track) = preloaded_track {
                crate::player::trace::log(format!(
                    "[track-end] 预加载接管不可用，普通播放预加载曲目: {} ({})",
                    track.id, track.file_path
                ));
                if let Err(e) = self.play_or_skip(
                    &track, None, app, false, AUTOPLAY_ACK_TIMEOUT, AUTOPLAY_RETRY_BUDGET,
                ) {
                    crate::player::trace::log(format!(
                        "[track-end] 普通播放预加载曲目失败: {} err={e}",
                        track.id
                    ));
                }
                return;
            }
        }

        if let Some(next_id) = self.next_track_id() {
            if let Some(track) = self.track_map.get(&next_id).cloned() {
                crate::player::trace::log(format!(
                    "[track-end] 无预加载，普通连播下一首: {} ({})",
                    track.id, track.file_path
                ));
                // 自动连播：不读取续播记忆，一律从头播放。
                // 持 player 锁的 tick 线程执行，用短超时 + 总预算，防止引擎卡死时
                // 「20s × 20 首 = 400s 持锁」令 UI 全卡（playback.log 实测持锁 300s+）。
                if let Err(e) = self.play_or_skip(
                    &track, None, app, false, AUTOPLAY_ACK_TIMEOUT, AUTOPLAY_RETRY_BUDGET,
                ) {
                    crate::player::trace::log(format!(
                        "[track-end] 普通连播失败: {} err={e}",
                        track.id
                    ));
                }
            } else {
                crate::player::trace::log(format!(
                    "[track-end] 下一首 {next_id} 不在 track_map，停止"
                ));
                let _ = self.engine.stop();
                self.snapshot.status = PlaybackStatus::Stopped;
                self.position_offset_ms = 0;
                self.play_started_at = None;
                self.is_paused = false;
                emit(app, PlaybackEvent::Status { status: PlaybackStatus::Stopped });
            }
        } else {
            crate::player::trace::log("[track-end] 队列无下一首，停止");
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
        // RepeatOne 要重播本曲，预加载别的曲只会污染语义（还白占解码资源）。
        if self.snapshot.mode == PlayMode::RepeatOne {
            return;
        }
        // 用循环方式探测可播放的下一首：遇到坏曲（文件不存在/不可打开/预加载失败）
        // 立即标记并继续下一首，直到找到候选或耗尽
        // 每个 tick 只探测有限个候选：整段逻辑在持有 player 锁的进度时钟线程上
        // 执行，而 path.exists() 对 \\NAS\... 走的是真实 SMB stat——共享掉线时单次
        // 可达数十秒。若不设上限，一整队列坏曲会在**一次 tick 内**持续持锁，所有
        // UI 命令（snapshot/play/seek）在 spawn_blocking 里排队 → 界面"未响应"。
        // 下一 tick 会接着探测被标记的坏曲之后的候选，因此限制深度不影响最终跳过。
        let total = self
            .context
            .as_ref()
            .map(|c| c.track_ids.len())
            .unwrap_or(5);
        let budget = preload_probe_budget(total);
        let mut probed = 0;
        // next_index 只在循环外调用一次：它带轮末重洗牌副作用（2433-2434 口径，
        // 见 next_index Shuffle 分支），每次探测都调会污染洗牌序并可能
        // 选到刚播完的曲目当下一曲。候选序列的起点固定为本次调用时的
        // next_index，具体 id 由 peek 沿该序列扫描得到。
        let start_idx = match self.next_index() {
            Some(idx) => idx,
            None => return,
        };
        while probed < budget {
            probed += 1;
            let Some(next_id) = self.peek_next_track_id(Some(start_idx)) else {
                return;
            };
            if self.preload_attempted.as_deref() == Some(next_id.as_str()) {
                return; // 当前候选已尝试过，等下次 tick 再试
            }
            let Some(track) = self.track_map.get(&next_id).cloned() else {
                self.preload_attempted = Some(next_id.clone());
                self.mark_preload_failed(&next_id);
                continue; // track_map 里没有也标记坏曲，继续找
            };
            if track.file_path.is_empty() {
                self.preload_attempted = Some(next_id.clone());
                self.mark_preload_failed(&next_id);
                continue;
            }
            // 兜底解码曲目不进原生预加载链路（解码必败，且 swap_to_next 可能误接管）
            if self.track_needs_compat(&next_id) {
                self.preload_attempted = Some(next_id);
                return; // compat 曲目交给前端，不标记坏
            }

            // ——— 第一级：快速可达性检查 ———
            // 网络路径走 net_guard::preflight：带硬超时的 TCP 连通性探测（而非
            //  SMB stat），断网时最多等一个 TCP 超时（~700ms），绝不卡在
            // `path.exists()` 的 SMB 系统调用上。失败即拉黑，后续曲目零等待跳过。
            // 本地路径继续用 path.exists()（磁盘 stat 零成本）。
            let path = std::path::Path::new(&track.file_path);
            let is_net = crate::player::net_guard::is_network_path(&track.file_path);
            let stage = std::time::Instant::now();
            let exists = if is_net {
                // preflight 内部：黑名单快速返回 / tcp_probe 带超时 / 失败即拉黑
                crate::player::net_guard::preflight(&track.file_path).is_ok()
            } else {
                path.exists()
            };
            let exists_ms = stage.elapsed().as_millis();
            if exists_ms >= 500 {
                crate::player::trace::log(format!(
                    "[preload] 可达性检查耗时 {exists_ms}ms（持 player 锁，疑似 NAS 卡顿）: {}",
                    track.file_path
                ));
            }
            if !exists {
                self.preload_attempted = Some(next_id.clone());
                // 网络共享不可达是**暂时**状态（net_guard 黑名单有 TTL + 60s 重试
                // 看门狗），不能像坏文件那样永久写进 preload_failed_ids——否则用户
                // 换个位置重新挂上盘后，这些曲目仍被当成坏曲永久跳过。暂时性失败
                // 只由黑名单门控，恢复后下一轮 tick 自然重新尝试。
                // 本地文件不存在才是永久性坏曲，写入集合。
                if !is_net {
                    self.mark_preload_failed(&next_id);
                }
                crate::player::trace::log(format!(
                    "[preload] 跳过不存在/不可达的文件{}: {} (id={})",
                    if is_net {
                        "（网络共享不可达，暂不标记坏曲）"
                    } else {
                        ""
                    },
                    track.file_path,
                    next_id
                ));
                continue;
            }

            // ——— 第二级：轻量探测（时长 / 容器可打开）———
            // 网络路径跳过 ffprobe：preflight 已确认主机可达，ffprobe 进程内
            // `File::open` 仍会卡在 SMB 挂载点的首次 stat（Windows 上可达主机
            // 但挂载点 stat 仍可阻塞数十秒）。预加载的时长探测只是 UI 先行展示，
            // 播放阶段 engine 会自行探测并以 loadedmetadata 真值覆盖。
            let probe_ok = if is_net {
                // 网络路径信任 preflight 结果，跳过 ffprobe
                true
            } else {
                // 持 player 锁的路径上绝不调用 ffmpeg probe_duration：它对本地 /
                // SAF 镜像路径无有效超时（AVIO 的 stimeout 只对网络协议生效），
                // 一次病态文件的 avformat open 能阻塞数分钟并冻结整个界面。
                // path.exists() 已确认文件存在；容器能否真正打开交给下一级
                // engine.preload 验证——它走独立引擎线程且有 1.5s 短超时，失败
                // 会走既有 mark_preload_failed，不会误伤 duration 未知的曲目。
                true
            };
            if !probe_ok {
                self.preload_attempted = Some(next_id.clone());
                self.mark_preload_failed(&next_id);
                crate::player::trace::log(format!(
                    "[preload] 容器探测失败，标记坏曲: {} (id={})",
                    track.file_path, next_id
                ));
                continue;
            }

            // ——— 第三级：完整预加载（构建解码链路）———
            self.preload_attempted = Some(next_id.clone());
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
            let stage = std::time::Instant::now();
            let preload_result = self.engine.preload(
                path.to_path_buf(),
                self.replaygain_of(&track),
                cue_range,
                sacd_idx,
            );
            let preload_ms = stage.elapsed().as_millis();
            if preload_ms >= 500 {
                crate::player::trace::log(format!(
                    "[preload] 链路预加载耗时 {preload_ms}ms（持 player 锁）: {}",
                    track.file_path
                ));
            }
            match preload_result {
                Ok(()) => {
                    self.preloaded_track_id = Some(next_id);
                    // 预加载成功：清除之前可能的坏曲标记
                    self.preload_failed_ids.remove(self.preloaded_track_id.as_deref().unwrap_or(""));
                    return;
                }
                Err(e) => {
                    let msg = e.to_string();
                    // 预加载回执 1.5s 超时不代表解码失败：引擎侧可能仍在后台完成
                    // 本次预加载（随后 play() 会命中 next_path 直接接管）。此前一律
                    // mark_preload_failed + continue，会把健康曲目拉黑并在同一 tick 内
                    // 叠加阻塞（每个候选再等 1.5s，全程持 player 锁 → 界面未响应）。
                    if msg.contains("超时") {
                        crate::player::trace::log(format!(
                            "[preload] 引擎回执超时（{}ms），不标记坏曲、留待曲末 play 接管: {} (id={}): {msg}",
                            preload_ms, track.file_path, next_id
                        ));
                        return;
                    }
                    self.mark_preload_failed(&next_id);
                    crate::player::trace::log(format!(
                        "[preload] 链路预加载失败（{}ms），标记坏曲: {} (id={}): {msg}",
                        preload_ms, track.file_path, next_id
                    ));
                    continue; // 继续探测下一首
                }
            }
        }
        // 队列中所有候选均已尝试：曲末 on_track_ended 会自然遇到 None → 走 play_or_skip 兜底
        crate::player::trace::log(format!(
            "[preload] 已探测 {} 首候选，无可用预加载目标", probed
        ));
    }

    /// 标记一首预加载失败曲目（记录失败时刻，供 TTL 判定用）。
    fn mark_preload_failed(&mut self, id: &str) {
        self.preload_failed_ids.insert(id.to_string(), Instant::now());
    }

    /// 曲目当前是否不可播：预加载失败标记仍在 TTL 内，或其网络共享正处于
    /// 不可达黑名单期。
    ///
    /// 网络不可达是**暂时**状态，不能写进 `preload_failed_ids`（否则恢复后永不重播），
    /// 改由 net_guard 黑名单动态判定：黑名单到期 + 重试看门狗解除后，曲目自动恢复
    /// 候选资格。本地坏曲写入 preload_failed_ids，但同样有 TTL（见
    /// PRELOAD_FAILED_TTL）：真坏曲到期后会被重新探测并重新拉黑，不会被
    /// 每 tick 反复尝试；暂时性失败（SAF 授权延迟、临时 IO 抖动）到期自动恢复。
    fn id_is_unavailable(&self, id: &str) -> bool {
        if preload_failed_blocked(
            self.preload_failed_ids.get(id).copied(),
            Instant::now(),
            PRELOAD_FAILED_TTL,
        ) {
            return true;
        }
        self.track_map.get(id).is_some_and(|t| {
            crate::player::net_guard::is_network_path(&t.file_path)
                && crate::player::net_guard::is_blacklisted(&t.file_path)
        })
    }

    /// 取下一曲 id（不推进 index）。Shuffle 下预加载时随机选定，
    /// on_track_ended 以 preloaded_track_id 为准定位 index，保证两者一致。
    /// 需 `&mut self`：Shuffle 模式会按需重建洗牌排列（含轮末重洗牌副作用）。
    ///
    /// **自动跳过预加载标记为坏曲的曲目**：沿当前模式的播放序列向后找首个
    /// 可用曲目（Order 停在队尾、RepeatAll 回绕、Shuffle 沿洗牌序；RepeatOne
    /// 不在此路径——预加载只在正常连播时触发，RepeatOne 由 tick 对当前曲目
    /// 重播处理）。扫描整段序列（每 tick 的实际探测深度仍受
    /// preload_probe_budget 限制），坏曲标记只决定跳过、不消耗探测预算。
    fn peek_next_track_id(&mut self, start_idx: Option<usize>) -> Option<String> {
        let start_idx = start_idx?;
        let (track_ids, shuffle) = {
            let ctx = self.context.as_ref()?;
            (ctx.track_ids.clone(), self.snapshot.mode == PlayMode::Shuffle)
        };
        let n = track_ids.len();
        if n == 0 {
            return None;
        }
        // 构造播放序列：当前模式下的物理序 / 洗牌序（与 next_index 同口径）。
        let order: Vec<usize> = if shuffle && n > 1 {
            self.ensure_shuffle_order(n);
            self.shuffle_order.clone()
        } else {
            (0..n).collect()
        };
        let Some(start_pos) = order.iter().position(|&x| x == start_idx) else {
            return None;
        };
        // 沿播放序列向后扫描（含回绕）首个可用曲目，不限跳过个数（整队列全坏
        // 时返回 None 交上层停播）。注意 start_pos 可能映射到队尾之后：
        // 顺序模式下 next_index=None 已在外层挡回；此处保留回绕口径与
        // play_or_skip 的跳过语义一致。
        for step in 1..=n {
            let idx = order[(start_pos + step) % n];
            if idx == self.index {
                continue;
            }
            let id = &track_ids[idx];
            if !self.id_is_unavailable(id) {
                return Some(id.clone());
            }
        }
        None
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
        // 统一走 play_or_skip：手动下一曲/上一曲切到不可达网络曲目时，与批量播放、
        // 顺序切换、自动续播一致地静默跳过，不把 NetworkUnreachable 冒泡成前端错误。
        self.play_or_skip(track, None, app, false, Duration::from_secs(20), Duration::from_secs(60))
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
            // 只读状态用 try_lock：拿不到就假定非播放（空闲档），本轮不做快照。
            // 进度时钟绝不排队等锁——它一旦参与锁竞争，就会和持锁的 UI 命令互相
            // 拖住，正是"任何操作都不行"的放大器。
            let playing = match handle.try_lock() {
                Ok(h) => h.snapshot.status == PlaybackStatus::Playing,
                Err(TryLockError::Poisoned(p)) => {
                    p.into_inner().snapshot.status == PlaybackStatus::Playing
                }
                Err(TryLockError::WouldBlock) => false,
            };
            let interval = if playing {
                ACTIVE_CLOCK_INTERVAL_MS
            } else {
                IDLE_CLOCK_INTERVAL_MS
            };
            std::thread::sleep(std::time::Duration::from_millis(interval));
            {
                // 关键：时钟只用 try_lock。若 UI 命令（play/seek/切歌）正持锁，
                // 直接跳过本 tick 而不是排队——这样即使某条 UI 命令本身较慢，
                // 时钟也不会排在它后面把 player 锁越攒越长。上一版用阻塞 lock()
                // 且 tick 内做 20s 引擎回执等待，曾把锁累积持有 7 分钟，界面全卡。
                let mut h = match handle.try_lock() {
                    Ok(h) => h,
                    Err(TryLockError::Poisoned(p)) => p.into_inner(),
                    Err(TryLockError::WouldBlock) => continue,
                };
                // 看门狗据此识别"谁在持锁"：tick 内仍含预加载探测 / 时长探测，
                // 任一处卡住都会让所有 UI 命令停摆；超时上限见各子系统。
                let _op = crate::player::trace::OpGuard::begin(
                    "progress-clock.tick(预加载/时长探测)",
                );
                // tick 内 panic 若逃出会毒化 player 锁，令所有 UI 命令与后续 tick
                // 永久失效。就地兜住并记录，保持锁与时钟干净。
                if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    h.tick(&app);
                })) {
                    let detail = p
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_string())
                        .or_else(|| p.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "<non-string panic>".to_string());
                    crate::player::trace::log(format!(
                        "progress-clock tick panicked: {}",
                        detail
                    ));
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

/// 交接窗口的索引序列：从 `start` 之后线性取到 `n`，到尾即停，绝不回绕到开头。
/// 回绕会把已播曲目重新塞进跨设备 upcoming，造成两设备间来回重播同一批。
fn linear_window_indices(start: usize, n: usize) -> Vec<usize> {
    if start.saturating_add(1) >= n {
        Vec::new()
    } else {
        ((start + 1)..n).collect()
    }
}

#[cfg(test)]
mod sync_window_tests {
    use super::{
        hard_deadline_reached, linear_window_indices, preload_failed_blocked,
        preload_probe_budget, HARD_END_GRACE_MS, PRELOAD_FAILED_TTL,
        PRELOAD_MAX_PROBE_PER_TICK, WALL_CLOCK_END_CAP_MS,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn linear_window_never_wraps_to_beginning() {
        // 当前在第 3 首（共 5 首）：只带后面的第 4、5 首，不回到第 1 首。
        assert_eq!(linear_window_indices(2, 5), vec![3, 4]);
        // 当前在最后一首：窗口为空，绝不回绕到开头重播。
        assert!(linear_window_indices(4, 5).is_empty());
        // 单曲队列：空窗口。
        assert!(linear_window_indices(0, 1).is_empty());
    }

    #[test]
    fn linear_window_at_start_takes_all_following() {
        assert_eq!(linear_window_indices(0, 4), vec![1, 2, 3]);
    }

    /// 预加载每 tick 探测预算必须有上界：整队列坏曲不得在一次持锁 tick 内
    /// 全部探测完（对掉线 NAS 的 path.exists 会累积成数十秒的界面卡死）。
    #[test]
    fn preload_budget_is_bounded_even_for_huge_queue() {
        assert_eq!(preload_probe_budget(0), 1, "空队列也至少探测 1 次后退出");
        assert_eq!(preload_probe_budget(3), 3, "小队列按实际长度");
        assert_eq!(preload_probe_budget(5), 5);
        assert_eq!(preload_probe_budget(5000), PRELOAD_MAX_PROBE_PER_TICK);
        assert!(preload_probe_budget(usize::MAX) <= 5);
    }

    /// 预加载坏曲标记必须在 TTL 后失效（Android SAF 首访误判 / 临时 IO 抖动
    /// 不能被整会话拉黑），TTL 内仍阻断候选。
    #[test]
    fn preload_failed_mark_expires_after_ttl() {
        let start = Instant::now();
        let ttl = Duration::from_millis(50);
        assert!(!preload_failed_blocked(None, start, ttl), "无标记不阻断");
        assert!(
            preload_failed_blocked(Some(start), start + Duration::from_millis(10), ttl),
            "TTL 内仍阻断"
        );
        assert!(
            !preload_failed_blocked(Some(start), start + Duration::from_millis(60), ttl),
            "TTL 后自动恢复候选资格"
        );
        assert!(!preload_failed_blocked(Some(start), start + PRELOAD_FAILED_TTL, PRELOAD_FAILED_TTL));
        assert!(PRELOAD_FAILED_TTL >= Duration::from_secs(60));
    }

    /// 曲末硬上限必须用倍速折算后的播放位置：0.5x 时墙钟恒为音频位置的 2 倍，
    /// 旧墙钟口径必然在中途误切；2x 时旧口径又迟迟不切。新口径下：音频位置
    /// 未到「时长 + 30s」前不触发，到达即触发；时长未知（0）时永不误触发。
    #[test]
    fn hard_deadline_uses_position_not_wall_clock() {
        let dur = 60_000;
        assert!(!hard_deadline_reached(0, dur));
        assert!(!hard_deadline_reached(dur - 1, dur));
        // 音频只播到一半（0.5x 时墙钟已达 60s）——不得误切
        assert!(!hard_deadline_reached(30_000, dur));
        assert!(!hard_deadline_reached(dur + HARD_END_GRACE_MS - 1, dur));
        assert!(hard_deadline_reached(dur + HARD_END_GRACE_MS, dur));
        assert!(hard_deadline_reached(dur + HARD_END_GRACE_MS + 1, dur));
        assert!(!hard_deadline_reached(u64::MAX, 0), "时长未知永不触发硬上限");
    }

    /// 墙钟兜底放在 tick 层，本函数对"时长未知"必须保持 false 原语义，
    /// 否则探测失败/0.5x 时会在曲中途误切。真正的兜底是 tick 内的
    /// WALL_CLOCK_END_CAP_MS（15 分钟）：足够长不误切正常曲，又能防止
    /// dur=0 且曲库时长=0 且探测失败时三个结束条件全灭、永久不切歌。
    #[test]
    fn hard_deadline_stays_false_when_duration_unknown() {
        assert!(!hard_deadline_reached(0, 0));
        assert!(!hard_deadline_reached(HARD_END_GRACE_MS, 0));
        assert!(!hard_deadline_reached(10 * 60 * 1000, 0));
        assert!(!hard_deadline_reached(u64::MAX, 0));
        assert_eq!(WALL_CLOCK_END_CAP_MS, 15 * 60 * 1000);
        assert!(WALL_CLOCK_END_CAP_MS > u128::from(HARD_END_GRACE_MS));
    }
}
