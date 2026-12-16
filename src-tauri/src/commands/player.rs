//! 播放相关命令
//!
//! 每个命令对应 src/services/player.ts 中的一个方法（IPlayer 实现）。
//! 前端以 camelCase 传参，Tauri 自动映射到 snake_case 参数。

use std::sync::{Mutex, MutexGuard, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::error::{AppError, AppResult};
use crate::player::engine::{EngineCapabilities, EqConfig};
use crate::player::limiter::LimiterConfig;
use crate::player::output_mode::{DsdMode, OutputMode, OUTPUT_MODE_CHANGED_EVENT};
use crate::player::state::{PlayContext, PlayMode, PlaybackSnapshot, SleepTimerStatus};
use crate::player::PlayerConfig;
use crate::AppState;

/// UI 播放命令等待 player 锁的上限。
///
/// 进度时钟曾在持 player 锁时做网络探测 / ffprobe / 20s 引擎回执等待；
/// 早期还有 player↔library 反向加锁的 AB-BA。命令若无界 `lock()`，
/// 前端会一直 await，表现为「程序未响应」。这里给所有命令一个有界等待，
/// 超时后返回稳定的错误码，WebView 仍可操作，用户可重试或切歌绕过。
const PLAYER_LOCK_WAIT: Duration = Duration::from_secs(2);

pub(crate) fn lock_player<T>(mutex: &Mutex<T>) -> AppResult<MutexGuard<'_, T>> {
    let deadline = Instant::now() + PLAYER_LOCK_WAIT;
    loop {
        match mutex.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Ok(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(AppError::Player("PLAYER_BUSY".into()));
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// 应用前后台 / 焦点状态变化：降低后台进度推送频率并挂起频谱分析。
/// 由前端统一可见性模块在 visibilitychange / blur / Android 生命周期变化时下发。
/// `unfocused` 为可选参数以兼容旧版前端；缺省视为窗口有焦点。
#[tauri::command]
pub fn player_set_app_backgrounded(backgrounded: bool, unfocused: Option<bool>) {
    crate::player::handle::set_app_backgrounded(backgrounded, unfocused);
}

/// 初始化播放器（恢复曲目缓存、音量等）
///
/// 返回上次会话恢复出的播放上下文（断点续播），无恢复内容时为 None。
/// 断点曲目为原生可播的非 CUE 曲目时自动从断点位置续播；需前端 WASM 兜底
/// 解码的冷门格式（FFmpeg 缺失）与 CUE 分轨在 restore 阶段已跳过定位——
/// 避免启动即触发整文件慢解码或错误定位，用户可手动选择播放。
/// 自动续播失败（文件缺失等）不影响初始化，按队列顺序自动跳过尝试。
#[tauri::command]
pub async fn player_init(app: AppHandle) -> AppResult<Option<PlayContext>> {
    // 初始化会读全库并可能加载当前曲目（引擎打开/ffmpeg/SACD 提取会阻塞），
    // 放到阻塞线程池，避免卡住主线程。
    let app_bg = app.clone();
    let restored = tauri::async_runtime::spawn_blocking(move || -> AppResult<Option<PlayContext>> {
        let state = app.state::<AppState>().inner();
        let tracks = {
            let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library.tracks()?
        }; // 显式先释放 library，绝不与 player 形成 AB-BA
        let mut player = lock_player(&state.player)?;
        player.set_tracks(tracks);
        Ok(player.apply_pending_restore())
    })
    .await
    .map_err(|e| AppError::Player(format!("播放器初始化任务失败: {e}")))??;

    // 自动续播移到后台执行：避免在初始化命令内同步触发「打开文件 + 解码」，
    // 否则在 Android 单进程下会抢占 WebView 主线程，表现为「开屏无响应但音乐已响」。
    // 初始化命令立即返回 → 前端 appReady 翻转 → UI 可交互，续播稍后于后台开始。
    if restored.is_some() {
        tauri::async_runtime::spawn_blocking(move || {
            let state = app_bg.state::<AppState>().inner();
            let Ok(mut player) = lock_player(&state.player) else {
                return; // 播放器正忙：本次后台续播放弃，用户操作仍可进行
            };
            if player.resume(&app_bg).is_err() {
                let _ = player.play_current_or_skip(&app_bg);
            }
        });
    }
    Ok(restored)
}

/// 只读获取当前播放上下文（队列），不触发任何播放 / 续播副作用。
///
/// 独立桌面小组件、工作台等「第二前端」以及被「释放内存」后重建的主窗口，
/// 初始化时拿不到 `player_init` 的断点上下文（它只消费一次），
/// 若不回填就会表现为「播放队列为空」。这里只拷贝后端持有的上下文。
#[tauri::command]
pub async fn player_context(app: AppHandle) -> AppResult<Option<PlayContext>> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let player = lock_player(&state.player)?;
        Ok(player.current_context())
    })
    .await
    .map_err(|e| AppError::Player(format!("获取播放上下文任务失败: {e}")))?
}

/// 查询当前引擎能力
#[tauri::command]
pub async fn player_capabilities(app: AppHandle) -> AppResult<EngineCapabilities> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        Ok(lock_player(&state.player)?.capabilities())
    })
    .await
    .map_err(|e| AppError::Player(format!("查询引擎能力任务执行失败: {e}")))?
}

/// 获取完整播放快照
///
/// 该命令在切歌后会被前端立即调用（`await playerService.snapshot()`），
/// 是最容易撞上 `player_play` 持锁窗口的热点路径。历史上它是同步命令，
/// 会在主线程 `lock()` 阻塞整个 WebView——这正是"点下一首后界面假死"
/// 的直接原因。现统一改走阻塞线程池。
#[tauri::command]
pub async fn player_snapshot(app: AppHandle) -> AppResult<PlaybackSnapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        Ok(lock_player(&state.player)?.snapshot.clone())
    })
    .await
    .map_err(|e| AppError::Player(format!("获取播放快照任务执行失败: {e}")))?
}

/// 音频输出设备变化（耳机插拔 / 蓝牙连接或断开）后重建输出流并从当前位置恢复。
///
/// 由 Android 侧 MediaSessionController 派发的 `android-audio-device` 事件触发；
/// 其它平台调用同样安全（等价于重新打开默认输出设备）。
#[tauri::command]
pub async fn player_reopen_output(app: AppHandle) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.reopen_output()
    })
    .await
    .map_err(|e| AppError::Player(format!("重建音频输出任务失败: {e}")))?
}

/// 播放指定曲目
#[tauri::command]
pub async fn player_play(app: AppHandle, track_id: String, context: Option<PlayContext>) -> AppResult<()> {
    // player.play 内部会同步等引擎打开音频（ffmpeg 探测 / SACD 提取可能很慢），
    // 放到阻塞线程池，绝不能阻塞主线程导致「未响应」。
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let track = state
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_track(&track_id)
            .ok_or_else(|| AppError::Player(format!("曲目不存在: {}", track_id)))?;

        let mut player = lock_player(&state.player)?;
        player.play(&track, context, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("播放任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn player_pause(app: AppHandle) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.pause(&app)
    })
    .await
    .map_err(|e| AppError::Player(format!("暂停任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn player_stop(app: AppHandle) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.stop(&app)
    })
    .await
    .map_err(|e| AppError::Player(format!("停止任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn player_resume(app: AppHandle) -> AppResult<()> {
    // resume 可能触发引擎加载当前曲目（阻塞），移出主线程
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.resume(&app)
    })
    .await
    .map_err(|e| AppError::Player(format!("继续播放任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn player_next(app: AppHandle) -> AppResult<()> {
    // 先预览下一首 id（锁外预取曲目），再在同一 player 锁内完成推进 + 起播，
    // 避免时钟线程在窗口期内二次推进造成跳两首/双链路。起播会等引擎 ack，移出主线程。
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let next_id = lock_player(&state.player)?
            .peek_next_id()
            .ok_or_else(|| AppError::Player("队列已到末尾或队列为空".into()))?;
        let track = state
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_track(&next_id)
            .ok_or_else(|| AppError::Player(format!("曲目不存在: {}", next_id)))?;
        lock_player(&state.player)?
            .advance_and_play(false, &track, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("下一曲任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn player_previous(app: AppHandle) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let prev_id = lock_player(&state.player)?
            .peek_previous_id()
            .ok_or_else(|| AppError::Player("队列为空".into()))?;
        let track = state
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_track(&prev_id)
            .ok_or_else(|| AppError::Player(format!("曲目不存在: {}", prev_id)))?;
        lock_player(&state.player)?
            .advance_and_play(true, &track, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("上一曲任务执行失败: {e}")))?
}

/// 跳转到指定毫秒位置
#[tauri::command]
pub async fn player_seek(app: AppHandle, position_ms: u64) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.seek(position_ms)
    })
    .await
    .map_err(|e| AppError::Player(format!("跳转任务执行失败: {e}")))?
}

/// 设置音量（0.0 - 1.0）
///
/// 全部播放命令统一 `async + spawn_blocking`：`state.player` 是普通 `Mutex`，
/// 而 `player_play` 会在持锁期间完成打开文件 / 启动 ffmpeg / SACD 提取等
/// 数十毫秒到数秒的操作。若本命令以**同步** Tauri 命令实现，它会跑在
/// WebView 主线程上，`lock()` 一等就把整个窗口冻结（表现为"程序未响应"）。
#[tauri::command]
pub async fn player_set_volume(app: AppHandle, volume: f32) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.set_volume(volume, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("设置音量任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn player_set_muted(app: AppHandle, muted: bool) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.set_muted(muted, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("设置静音任务执行失败: {e}")))?
}

/// 设置播放模式
#[tauri::command]
pub async fn player_set_mode(app: AppHandle, mode: PlayMode) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.set_mode(mode, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("设置播放模式任务执行失败: {e}")))?
}

/// 释放播放器资源
#[tauri::command]
pub async fn player_dispose(app: AppHandle) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.dispose()
    })
    .await
    .map_err(|e| AppError::Player(format!("释放播放器任务执行失败: {e}")))?
}

/// 设置交叉淡化（启用开关 + 时长毫秒，0~3000）
///
/// 写入 config.json 持久化，并立即下发引擎线程生效。
#[tauri::command]
pub async fn player_set_crossfade(
    app: AppHandle,
    enabled: bool,
    duration_ms: u64,
    curve: Option<String>,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let duration_ms = duration_ms.min(3000);
        let curve_code = {
            let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
            config.crossfade.enabled = enabled;
            config.crossfade.duration_ms = duration_ms;
            if let Some(value) = curve {
                config.crossfade.curve = crate::config::CrossfadeCurve::parse(&value);
            }
            let code = config.crossfade.curve.code();
            config.save(&state.config_path)?;
            code
        };
        lock_player(&state.player)?.set_crossfade(enabled, duration_ms, curve_code)
    })
    .await
    .map_err(|e| AppError::Player(format!("设置交叉淡化任务执行失败: {e}")))?
}

/// 设置音量归一化 ReplayGain 开关
///
/// 写入 config.json 持久化，并立即下发引擎线程生效（当前曲目按新策略重算增益）。
#[tauri::command]
pub async fn player_set_replaygain(
    app: AppHandle,
    enabled: bool,
    target_lufs: Option<f32>,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let target = {
            let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
            config.replaygain.enabled = enabled;
            if let Some(lufs) = target_lufs {
                if lufs.is_finite() {
                    config.replaygain.target_lufs = lufs.clamp(-40.0, 0.0);
                }
            }
            let target = config.replaygain.target_lufs;
            config.save(&state.config_path)?;
            target
        };
        lock_player(&state.player)?.set_replaygain(enabled, target);
        Ok(())
    })
    .await
    .map_err(|e| AppError::Player(format!("设置 ReplayGain 任务执行失败: {e}")))?
}

/// 设置播放倍速（有效区间 0.25 ~ 4.0）；引擎立即生效并向前端广播 Rate 事件
#[tauri::command]
pub async fn player_set_rate(app: AppHandle, rate: f32) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.set_rate(rate, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("设置倍速任务执行失败: {e}")))?
}

/// 设置 AB 循环区间（毫秒）；a_ms 与 b_ms 同时为 Some 时启用，任一为 None 时关闭。
/// 到 B 点自动跳回 A 点；切歌会自动清除区间。
#[tauri::command]
pub async fn player_set_ab_loop(
    app: AppHandle,
    a_ms: Option<u64>,
    b_ms: Option<u64>,
) -> AppResult<()> {
    let range = match (a_ms, b_ms) {
        (Some(a), Some(b)) => Some((a, b)),
        _ => None,
    };
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?
            .set_ab_loop(range, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("设置 AB 循环任务失败: {e}")))?
}

/// 设置均衡器配置（频段增益 + 总开关 + 输出增益）；写入 config.json 持久化，
/// 并立即下发引擎线程生效（下一首起沿用新配置）。
#[tauri::command]
pub async fn player_set_eq(
    app: AppHandle,
    enabled: bool,
    bands: Vec<crate::player::engine::EqBand>,
    output_gain_db: f32,
    bypass: Option<bool>,
    crossfeed: Option<crate::player::engine::CrossfeedConfig>,
    auto_eq: Option<crate::player::auto_eq::AutoEqConfig>,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let bypass = bypass.unwrap_or(false);
        let (crossfeed, auto_eq) = {
            let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
            config.eq.enabled = enabled;
            config.eq.bands = bands.clone();
            config.eq.output_gain_db = output_gain_db;
            config.eq.bypass = bypass;
            if let Some(cf) = crossfeed {
                config.eq.crossfeed = cf;
            }
            if let Some(ae) = auto_eq {
                config.eq.auto_eq = ae;
            }
            let cf = config.eq.crossfeed.clone();
            let ae = config.eq.auto_eq.clone();
            config.save(&state.config_path)?;
            (cf, ae)
        };
        lock_player(&state.player)?.set_eq(EqConfig {
            enabled,
            bands,
            output_gain_db,
            bypass,
            crossfeed,
            auto_eq,
        });
        Ok(())
    })
    .await
    .map_err(|e| AppError::Player(format!("设置均衡器任务执行失败: {e}")))?
}

/// 读取当前实验室均衡器配置（供「实验室」面板回显已保存的频段增益）。
#[tauri::command]
pub async fn player_get_eq(app: AppHandle) -> AppResult<EqConfig> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        Ok(state.config.lock().unwrap_or_else(|e| e.into_inner()).eq.clone())
    })
    .await
    .map_err(|e| AppError::Player(format!("读取均衡器任务执行失败: {e}")))?
}

/// 只更新自动 EQ 参数（步长 / 阶数 / 目标曲线 / 强度），运行中无缝生效。
///
/// 与 `player_set_eq` 不同：这里不触碰用户手动 EQ 曲线、开关与输出增益，
/// 只替换 `EqConfig.auto_eq` 后复用既有 `SetEq` 引擎命令下发，因此不会重建播放链，
/// Biquad 系数仍走 1024 样本斜坡，音频流不中断。
#[tauri::command]
pub async fn player_set_auto_eq(
    app: AppHandle,
    config: crate::player::auto_eq::AutoEqConfig,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let eq = {
            let mut guard = state.config.lock().unwrap_or_else(|e| e.into_inner());
            guard.eq.auto_eq = config.normalized();
            guard.save(&state.config_path)?;
            guard.eq.clone()
        };
        lock_player(&state.player)?.set_eq(eq);
        Ok(())
    })
    .await
    .map_err(|e| AppError::Player(format!("设置自动 EQ 任务执行失败: {e}")))?
}

/// 设置本次自动连播是否走无间隙（由前端按同专辑连续曲目判定，不持久化）。
///
/// 必须 `async + spawn_blocking`：本命令在切歌/断点续播时由前端 watch 触发，
/// 而后台续播任务正持有 `player` 锁执行 `engine.play()` 的同步 ack 等待与
/// 状态写盘。同步命令会跑在 WebView 主线程上，`lock()` 一等就把整个窗口
/// 冻结成"未响应"，连系统托盘都点不动。
#[tauri::command]
pub async fn player_set_gapless(app: AppHandle, enabled: bool) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?
            .set_gapless(enabled)
    })
    .await
    .map_err(|e| AppError::Player(format!("设置无间隙任务执行失败: {e}")))?
}

/// 设置真峰值限制器配置（持久化 + 在播立即生效）。
#[tauri::command]
pub async fn player_set_limiter(
    app: AppHandle,
    enabled: bool,
    threshold_db: f32,
    release_ms: f32,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let cfg = LimiterConfig {
            enabled,
            threshold_db: threshold_db.clamp(-12.0, 0.0),
            release_ms: release_ms.clamp(20.0, 500.0),
        };
        {
            let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
            config.limiter = cfg.clone();
            config.save(&state.config_path)?;
        }
        lock_player(&state.player)?.set_limiter(cfg);
        Ok(())
    })
    .await
    .map_err(|e| AppError::Player(format!("设置限制器任务执行失败: {e}")))?
}

/// 读取当前真峰值限制器配置。
#[tauri::command]
pub async fn player_get_limiter(app: AppHandle) -> AppResult<LimiterConfig> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        Ok(state.config.lock().unwrap_or_else(|e| e.into_inner()).limiter.clone())
    })
    .await
    .map_err(|e| AppError::Player(format!("读取限制器任务执行失败: {e}")))?
}

/// 设置睡眠定时器（delay_ms 毫秒后到期；wait_track_end=true 时到期后播完当前曲目才停止）
#[tauri::command]
pub async fn player_set_sleep_timer(
    app: AppHandle,
    delay_ms: u64,
    wait_track_end: bool,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?
            .set_sleep_timer(delay_ms, wait_track_end, &app);
        Ok(())
    })
    .await
    .map_err(|e| AppError::Player(format!("设置睡眠定时器任务执行失败: {e}")))?
}

/// 取消睡眠定时器
#[tauri::command]
pub async fn player_cancel_sleep_timer(app: AppHandle) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.cancel_sleep_timer(&app);
        Ok(())
    })
    .await
    .map_err(|e| AppError::Player(format!("取消睡眠定时器任务执行失败: {e}")))?
}

/// 查询睡眠定时器状态
#[tauri::command]
pub async fn player_sleep_timer_status(app: AppHandle) -> AppResult<SleepTimerStatus> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        Ok(lock_player(&state.player)?.sleep_timer_status())
    })
    .await
    .map_err(|e| AppError::Player(format!("查询睡眠定时器任务执行失败: {e}")))?
}

/// 从播放队列中移除指定下标的曲目（移除当前播放曲目不打断播放）
#[tauri::command]
pub async fn player_remove_from_queue(app: AppHandle, index: usize) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.remove_from_queue(index, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("移除队列项任务执行失败: {e}")))?
}

/// 拖动队列项排序：把 from 位置移到 to 位置
#[tauri::command]
pub async fn player_move_in_queue(app: AppHandle, from: usize, to: usize) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        lock_player(&state.player)?.move_in_queue(from, to, &app)
    })
    .await
    .map_err(|e| AppError::Player(format!("队列排序任务执行失败: {e}")))?
}

/// 读取当前音频输出模式（共享 / 独占）。
///
/// 独立文件 `player_config.json` 持久化，与应用设置（config.json）解耦：
/// 设置保存是整体替换语义，输出模式放进去会被每次存设置冲回默认值。
#[tauri::command]
pub async fn player_get_output_mode(app: AppHandle) -> AppResult<OutputMode> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        Ok(PlayerConfig::load(&state.player_config_path).output_mode)
    })
    .await
    .map_err(|e| AppError::Player(format!("读取输出模式任务执行失败: {e}")))?
}

/// 设置音频输出模式：写入 `player_config.json` 并广播变更事件。
///
/// 只落盘、不立即切换输出流：真正切换由引擎在下次打开输出流时读取生效
/// （独占初始化失败会回退共享并再广播一次，载荷里的 mode 始终是实际生效值）。
#[tauri::command]
pub async fn player_set_output_mode(app: AppHandle, mode: OutputMode) -> AppResult<OutputMode> {
    let app_bg = app.clone();
    let applied = tauri::async_runtime::spawn_blocking(move || -> AppResult<OutputMode> {
        let state = app_bg.state::<AppState>().inner();
        let mut config = PlayerConfig::load(&state.player_config_path);
        config.output_mode = mode;
        config.save(&state.player_config_path)?;
        Ok(config.output_mode)
    })
    .await
    .map_err(|e| AppError::Player(format!("设置输出模式任务执行失败: {e}")))?
    .map_err(|e| AppError::Player(format!("保存输出模式失败: {e}")))?;

    // 立即让引擎重建输出链路（独占失败会在引擎内回退共享并记录原因）。
    // 放在持久化之后：即使设备切换失败，下次启动仍按用户选择重试。
    let app_switch = app.clone();
    let switch_result = tauri::async_runtime::spawn_blocking(move || -> AppResult<()> {
        let state = app_switch.state::<AppState>().inner();
        // 先取当前曲目与状态，再取采样率：不嵌套持锁（播放路径是「先库后 player」）。
        let (track_id, idle) = {
            let player = lock_player(&state.player)?;
            (
                player.snapshot.track_id.clone(),
                matches!(
                    player.snapshot.status,
                    crate::player::PlaybackStatus::Idle | crate::player::PlaybackStatus::Stopped
                ),
            )
        };
        let prewarm_rate = if applied.is_exclusive() && idle {
            track_id
                .and_then(|id| {
                    state
                        .library
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_track(&id)
                })
                // SACD 虚拟轨的 DSD 采样率不能作为 PCM 独占格式，按设备原生协商。
                .map(|t| if t.is_sacd { 0 } else { t.sample_rate.unwrap_or(0) })
                .unwrap_or(0)
        } else {
            0
        };
        {
            let mut player = lock_player(&state.player)?;
            player.set_output_mode(applied)?;
        }
        // 空闲切到独占：后台预热，下次起播直接接管，避免再从零初始化 WASAPI。
        if applied.is_exclusive() && idle {
            crate::player::exclusive_sink::prewarm_in_background(prewarm_rate);
        }
        Ok(())
    })
    .await
    .map_err(|e| AppError::Player(format!("切换输出模式任务执行失败: {e}")))?;
    if let Err(e) = switch_result {
        // 不阻断设置保存：状态快照里已记录回退原因，前端据此提示。
        eprintln!("[player] 切换输出模式失败: {e}");
    }

    let _ = app.emit(
        OUTPUT_MODE_CHANGED_EVENT,
        serde_json::json!({ "mode": applied.as_str() }),
    );
    Ok(applied)
}

/// 读取当前输出链路状态：实际生效模式 / 采样率 / 位深 / Bit-Perfect 判定。
#[tauri::command]
pub fn player_get_output_status() -> crate::player::output_status::OutputStatus {
    crate::player::output_status::get()
}

/// 列举注册表中的 ASIO 驱动（前端实验室面板用）。
/// 非 Windows 平台无 ASIO 注册表，返回空数组而不是报错。
#[tauri::command]
pub fn player_list_asio_drivers() -> Vec<crate::player::AsioDriverInfo> {
    #[cfg(windows)]
    {
        crate::player::asio::list_drivers()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// 探测默认输出设备是否支持给定采样率的独占输出（设置页展示可用性）。
#[tauri::command]
pub fn player_probe_exclusive_output(sample_rate: u32) -> bool {
    crate::player::platform_backend::is_sample_rate_supported(sample_rate)
}

/// 读取 DSD 输出模式，返回**实际生效值**：平台不能交付 DoP 时恒为 `pcm`
/// （DSD 由进程内 FFmpeg 解码为 PCM 播放）。
#[tauri::command]
pub async fn player_get_dsd_mode(app: AppHandle) -> AppResult<DsdMode> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let config = PlayerConfig::load(&state.player_config_path);
        Ok(config
            .dsd_mode
            .effective(crate::player::platform_backend::dop_supported()))
    })
    .await
    .map_err(|e| AppError::Player(format!("读取 DSD 输出模式任务执行失败: {e}")))?
}

/// 设置 DSD 输出模式：请求值落 `player_config.json`，返回值是**实际生效值**。
///
/// 与 `player_set_output_mode` 不同，这里不重建输出链路，也**绝不返回错误**：
/// DoP 能否交付由平台后端能力（`platform_backend::dop_supported`）决定，不支持时
/// 把用户请求原样存下来（日后接通 DoP 不必重设），但对前端回 `pcm`。
/// 历史上这两个命令从未注册，前端一点开关就撞「切换 DSD 输出失败」。
#[tauri::command]
pub async fn player_set_dsd_mode(app: AppHandle, dsd_mode: DsdMode) -> AppResult<DsdMode> {
    let effective = {
        let app_bg = app.clone();
        tauri::async_runtime::spawn_blocking(move || -> AppResult<DsdMode> {
            let state = app_bg.state::<AppState>().inner();
            let mut config = PlayerConfig::load(&state.player_config_path);
            config.dsd_mode = dsd_mode;
            config.save(&state.player_config_path)?;
            let effective = config
                .dsd_mode
                .effective(crate::player::platform_backend::dop_supported());
            let mut player = lock_player(&state.player)?;
            player.set_dsd_mode(effective);
            drop(player);
            Ok(effective)
        })
        .await
        .map_err(|e| AppError::Player(format!("设置 DSD 输出模式任务执行失败: {e}")))?
        .map_err(|e| AppError::Player(format!("保存 DSD 输出模式失败: {e}")))?
    };

    Ok(effective)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 锁被长任务持有时，UI 命令必须在有界时间内拿到 PLAYER_BUSY 错误返回，
    /// 而不是无界 `lock()` 那样让 WebView 一直 await（表现为程序未响应）。
    #[test]
    fn lock_player_times_out_instead_of_blocking_forever() {
        let mutex = Mutex::new(0u32);
        let guard = mutex.lock().unwrap();
        let start = Instant::now();
        let result = lock_player(&mutex);
        let elapsed = start.elapsed();
        assert!(result.is_err(), "锁被占用时必须返回错误而非拿到锁");
        assert!(
            matches!(&result, Err(AppError::Player(code)) if code == "PLAYER_BUSY"),
            "必须返回稳定的 PLAYER_BUSY 错误码，实际: {result:?}"
        );
        assert!(
            elapsed >= PLAYER_LOCK_WAIT && elapsed < PLAYER_LOCK_WAIT + Duration::from_secs(1),
            "等待应有界且接近上限，实际: {elapsed:?}"
        );
        drop(guard);
        // 释放后立即可再次获取，证明没有把锁永久占住或毒化
        assert!(lock_player(&mutex).is_ok());
    }

    /// 锁被正常释放后（未被持有），lock_player 应立即成功。
    #[test]
    fn lock_player_succeeds_when_free() {
        let mutex = Mutex::new(42u32);
        let guard = lock_player(&mutex).unwrap();
        assert_eq!(*guard, 42);
    }
}
