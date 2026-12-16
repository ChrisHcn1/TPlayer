//! TPlayer 后端 lib 入口
//!
//! 业务装配（状态注入、命令注册、插件初始化）集中于此，main.rs 仅调用 run()。

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
#[cfg(not(mobile))]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

// 系统托盘与菜单 API 仅桌面端存在（Android / iOS 无这些模块），移动端排除导入。
#[cfg(not(mobile))]
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
#[cfg(not(mobile))]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent};
// Emitter::emit 用于桌面托盘与启动期 SACD 时长校正事件；校正线程移动端同样运行，
// 故 trait 必须无条件导入（否则 Android 报 no method named `emit`）。
use tauri::Emitter;
// Listener::listen 仅用于桌面托盘块的 playback://event 同步，移动端不编译该块。
#[cfg(not(mobile))]
use tauri::Listener;
#[cfg(not(mobile))]
use tauri::WebviewWindow;

pub mod commands;
pub mod config;
pub mod util;
// 音频转换器依赖 FFmpeg 外部进程，Android 已改由内置解码器直接播放，
// 不再编译该模块（deps 领域层仍保留，tools.rs 定位桌面工具时会用到）。
#[cfg(desktop)]
pub mod converter;
pub mod cover;
pub mod deps;
pub mod error;
pub mod library;
pub mod lyrics;
pub mod open_files;
pub mod paths;
pub mod player;
pub mod replaygain;
pub mod security;
pub mod sync;
pub mod tools;
pub mod website;
#[cfg(windows)]
pub mod smtc;
pub mod watch;

use config::AppConfig;
use library::store::LibraryStore;
use player::{spawn_progress_clock, PlayerHandle};
#[cfg(not(mobile))]
use player::PlaybackStatus;

/// 前端就绪后取走「双击文件打开」传入的路径（取走即清空，避免重复导入）。
#[tauri::command]
fn open_files_take() -> Vec<String> {
    open_files::take()
}

/// 前端加载封面后上报路径，用于 Windows 系统媒体中心缩略图（非 Windows 无操作）。
#[tauri::command]
fn smtc_set_thumbnail(path: String) {
    #[cfg(windows)]
    smtc::set_thumbnail(&path);
    #[cfg(not(windows))]
    let _ = path;
}

/// 应用全局状态：命令通过 `State<AppState>` 访问
pub struct AppState {
    /// 播放器句柄（Arc<Mutex> 因进度时钟线程需要访问）
    pub player: Arc<Mutex<PlayerHandle>>,
    /// 曲库存储
    pub library: Mutex<LibraryStore>,
    /// 应用配置
    pub config: Mutex<AppConfig>,
    /// 扫描取消标志：`library_cancel_scan` 置位，快扫与后台补解析循环据此中止
    pub scan_cancel: Arc<AtomicBool>,
    /// 配置文件路径
    pub config_path: PathBuf,
    /// 播放器域配置文件路径（player_config.json）
    ///
    /// 与应用配置分开持久化：`settings_save` 对 AppConfig 是整体替换语义，
    /// 输出模式放进去会被每次保存设置冲回默认值。
    pub player_config_path: PathBuf,
    /// 曲库数据文件路径
    pub library_path: PathBuf,
    /// 歌词偏移持久化文件路径
    pub lyrics_offsets_path: PathBuf,
    /// 目录自动监控管理器
    pub watch: watch::WatchManager,
    /// 实验室·无网同步续播：设备发现 / 配对 / 加密会话管理器
    pub sync: sync::SyncManager,
    /// 音频转换器状态（running/cancel 原子标志）：仅桌面
    #[cfg(desktop)]
    pub converter: converter::ConverterState,
    /// 解码组件安装互斥标志（同一时刻只允许一个安装任务）：仅桌面
    #[cfg(desktop)]
    pub deps_installing: Arc<std::sync::atomic::AtomicBool>,
    /// AppHandle（用于事件推送，命令层也可直接从参数获取）
    pub app: AppHandle,
    /// 「真正退出」标志：托盘"退出"或"关闭即退出"置位；窗口关闭据此区分"隐藏/释放内存"与"真正退出"
    pub should_quit: Arc<AtomicBool>,
}

/// lib 入口：构建 Tauri 应用并运行
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 文件关联「双击打开」：先捕获启动参数里的文件路径，前端就绪后经命令取走。
    #[cfg(desktop)]
    open_files::capture_from_args();

    let mut builder = tauri::Builder::default();

    // Android 曲库走系统目录访问框架（SAF）+ 系统栏占位查询：注册 Kotlin 插件桥接，
    // 桌面端不编译。
    #[cfg(target_os = "android")]
    {
        builder = builder
            .plugin(crate::library::saf::init())
            .plugin(crate::library::insets::init());
    }

    builder = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init());

    // 系统级全局快捷键：仅桌面（crate 也在 Cargo.toml 里按桌面 cfg 引入，
    // 移动端无此能力，注册处必须同样 cfg 保护，否则 Android 交叉编译报 unresolved crate）。
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        builder = builder.plugin(tauri_plugin_global_shortcut::Builder::new().build());
    }

    // 应用自动升级（签名校验由 plugins.updater.pubkey 保证，配置见 tauri.conf.json）。
    // 但经 Microsoft Store 分发的版本**不能**自带更新器（Store 政策要求更新只能走 Store），
    // 否则审核会被拒。因此仅在「未打包进 MSIX / 非 Store 版」时注册更新器插件——
    // 普通 NSIS 安装版保留 GitHub Releases 升级通道，Store 版由 Store 统一更新。
    // 更新器插件仅桌面端可用（Android / iOS 无此通道），移动端跳过注册。
    #[cfg(desktop)]
    if !is_packaged_msix() {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    }

    builder = builder.plugin(tauri_plugin_process::init());

    builder
        .setup(|app| {
            let app_handle = app.handle().clone();

            // Android 的 std::env::temp_dir() 指向 /data/local/tmp 且应用无写权限；
            // 注入应用私有 cacheDir，SACD ISO 分轨的临时 DSF/DFF 与解码日志才能落盘。
            #[cfg(target_os = "android")]
            if let Ok(dir) = app.path().cache_dir() {
                crate::paths::init_cache_dir(dir);
            }

            // 数据目录：Windows 上为 %APPDATA%\com.tplayer（由 identifier 决定）
            let app_data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default());

            // 彻底改名（com.tplayer.next -> com.tplayer）后，一次性迁移旧数据目录的配置与曲库，
            // 避免用户升级后丢失已扫描的曲目与设置（旧目录保留，旧版若仍安装可继续使用）。
            migrate_legacy_app_data(&app_data_dir);

            let config_path = app_data_dir.join("config.json");
            let player_config_path = app_data_dir.join(crate::player::PLAYER_CONFIG_FILE_NAME);
            let library_path = app_data_dir.join("library.db");
            let legacy_library_path = app_data_dir.join("library.json");
            let playback_path = app_data_dir.join("playback_state.json");
            let lyrics_offsets_path = app_data_dir.join("lyrics_offsets.json");

            // 自适应降级规则表：按曲目签名学习过的档位预判，避免每次启动都试错降级
            crate::player::adaptive::init(&config_path);
            let config = AppConfig::load(&config_path);
            // 首次启动自动把旧 library.json 导入 SQLite 并备份为 library.json.bak
            let mut library = LibraryStore::open(library_path.clone(), legacy_library_path)?;
            // 一次性清掉历史 WebDAV 扫描误入库的回收站 / 快照死曲目（新扫描已入口过滤）。
            match library.purge_junk_webdav_tracks() {
                Ok(0) => {}
                Ok(n) => crate::player::trace::log(format!("已清理 {n} 条 WebDAV 回收站死曲目")),
                Err(e) => crate::player::trace::log(format!("清理 WebDAV 回收站死曲目失败: {e}")),
            }
            // 启动后台预探测网络共享：不可达的共享进 net_guard 黑名单，播放/预加载
            // 路径即可零网络访问跳过，避免持 player 锁的 SMB stat 拖垮界面。
            // 后台线程执行，不阻塞启动。
            if let Ok(tracks) = library.tracks() {
                let net_paths: Vec<String> = tracks
                    .into_iter()
                    .map(|t| t.file_path)
                    .filter(|p| crate::player::net_guard::is_network_path(p))
                    .collect();
                crate::player::net_guard::preprobe(&net_paths);
            }

            // 启动预热用采样率：优先取断点曲目（多数场景首个播放的就是它），
            // 无断点 / SACD 虚拟轨（DSD 率不能作 PCM 独占格式）时按设备原生协商（0）。
            let prewarm_rate = crate::player::persist::load(&playback_path)
                .and_then(|p| p.track_id)
                .and_then(|id| library.get_track(&id))
                .map(|t| if t.is_sacd { 0 } else { t.sample_rate.unwrap_or(0) })
                .unwrap_or(0);

            // 注入全局 AppHandle，供实验室音频可视化等播放链事件发射使用（仅启动期一次）
            crate::player::engine::ENGINE_APP.get_or_init(|| app.handle().clone());
            // 启动引擎线程，返回可发送命令的句柄
            let engine_handle = player::spawn_engine();
            // 应用持久化的输出模式（共享 / 独占）：启动期无曲目，仅设置模式，
            // 首次播放时按该模式创建独占客户端；失败会在引擎内回退共享。
            let persisted_player_config = crate::player::PlayerConfig::load(&player_config_path);
            let persisted_output_mode = persisted_player_config.output_mode;
            let _ = engine_handle.set_output_mode(persisted_output_mode, 0);
            // DSD 输出模式只影响后续 DSD 起播：启动时把平台换算后的实际值下发引擎。
            engine_handle.set_dsd_mode(
                persisted_player_config
                    .dsd_mode
                    .effective(crate::player::platform_backend::dop_supported()),
            );

            let player_handle = Arc::new(Mutex::new(PlayerHandle::new(engine_handle.clone())));
            // 同步请求的输出模式到状态机（决定独占端自动连播是否提前换曲）。
            // 与上一行 engine_handle.set_output_mode 一致，重复设置是幂等的。
            let _ = player_handle
                .lock()
                .unwrap()
                .set_output_mode(persisted_output_mode);
            // 应用持久化输出设备（桌面）。启动期无曲目，重建流后首次播放复用同一设备。
            #[cfg(desktop)]
            if let Some(device) = config.audio.output_device.clone() {
                let _ = engine_handle.set_output_device(Some(device), 0);
            }
            // 独占输出随应用启动预热（暂停态、不出声）：首次播放直接接管已协商好的
            // WASAPI 客户端，消除「点播放后还要等设备初始化」的数秒无声间隙。
            // 必须放在 set_output_mode / set_output_device 之后：重建输出流会丢弃预热。
            if cfg!(windows) && persisted_output_mode.is_exclusive() {
                crate::player::exclusive_sink::prewarm_in_background(prewarm_rate);
            }
            // 退出标志：托盘"退出"置为 true，窗口 CloseRequested 据此区分"隐藏到托盘"与"真正退出"
            let should_quit = Arc::new(AtomicBool::new(false));
            // 加载上次会话的播放状态（断点 + 播放习惯），待 player_init 应用
            player_handle
                .lock()
                .unwrap()
                .set_persist_path(playback_path);

            // 从配置下发交叉淡化参数（引擎线程 + 状态机内部配置都要同步：
            // 状态机的 crossfade_enabled/ms 决定连播时是否提前换曲，
            // 只同步引擎会导致"配置已关、状态机仍按 1s 提前切走"的截断）
            {
                let cfg = &config;
                let mut player = player_handle.lock().unwrap_or_else(|e| e.into_inner());
                player
                    .set_crossfade(
                        cfg.crossfade.enabled,
                        cfg.crossfade.duration_ms,
                        cfg.crossfade.curve.code(),
                    )
                    .ok(); // 启动期同步失败不阻断（前端 restore 会再次下发）
            }
            // 从配置下发音量归一化开关与目标 LUFS
            {
                let cfg = &config;
                engine_handle.set_replaygain(cfg.replaygain.enabled, cfg.replaygain.target_lufs);
            }
            // 从配置下发实验室均衡器配置（默认关闭，频段增益均为 0）
            {
                let cfg = &config;
                engine_handle.set_eq(cfg.eq.clone());
            }
            // 从配置下发真峰值限制器（首次播放前即生效）
            {
                let cfg = &config;
                engine_handle.set_limiter(cfg.limiter.clone());
            }
            // 从配置下发生实验室·元数据增强开关（零成本原子读，供扫描解析使用）
            crate::library::scan::ENHANCED_METADATA.store(
                config.lab.is_enabled("enhanced-metadata"),
                std::sync::atomic::Ordering::SeqCst,
            );
            // 从配置下发生实验室·音频可视化开关（零成本原子读，供播放链分析器使用）
            crate::player::engine::AUDIO_VISUALIZER.store(
                config.lab.is_enabled("audio-visualizer"),
                std::sync::atomic::Ordering::SeqCst,
            );

            // 无网同步续播：设备身份与配对/会话管理器（随正式包编入，
            // 是否生效由 lab.features["sync-resume"] 运行时门控）
            let sync_manager = sync::SyncManager::new(
                &app_data_dir.join("sync_identity.json"),
                app_handle.clone(),
            )?;

            // 冷启动期的音量归一化兜底：用曲库已分析曲目的增益中位数作为
            // 「无响度数据曲目」的临时增益，避免绝大多数曲目尚未分析时整库
            // 打回 1.0 增益（车机上表现为部分曲目几乎无声、部分炸响）。
            crate::player::handle::refresh_loudness_fallback(&library);

            let state = AppState {
                player: player_handle.clone(),
                library: Mutex::new(library),
                config: Mutex::new(config),
                scan_cancel: Arc::new(AtomicBool::new(false)),
                config_path,
                player_config_path,
                library_path,
                lyrics_offsets_path,
                watch: watch::WatchManager::new(),
                sync: sync_manager,
                #[cfg(desktop)]
                converter: converter::ConverterState::new(),
                #[cfg(desktop)]
                deps_installing: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                app: app_handle.clone(),
                should_quit: should_quit.clone(),
            };

            app.manage(state);

            // 首次安装完成后自动打开官网一次（此后每次启动都不再自动弹出）。
            // 延迟 2s 再执行：让主窗口先呈现出来，避免浏览器窗口直接盖住应用。
            // 「至多一次」由应用数据目录下的标记文件保证（见 crate::website）；
            // 设 TPLAYER_SKIP_WELCOME=1 可跳过（开发 / 自动化环境自用）。
            // 移动端跳过首次打开官网线程：否则打开失败却已写入「已完成」标记，永不重试。
            #[cfg(not(mobile))]
            {
                let data_dir = app_data_dir.clone();
                std::thread::spawn(move || {
                    if std::env::var_os("TPLAYER_SKIP_WELCOME").is_some() {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2000));
                    let _ = crate::website::open_welcome_once(&data_dir);
                });
            }

            // R-08：清理历史版本遗留的旧封面缓存目录（cover-cache / cover-cache-v2，
            // 历史实测合计约 1 GB）。后台线程执行、幂等，失败只记日志不阻断启动；
            // 现役 cover-cache-v3 不在清理范围内。
            {
                let data_dir = app_data_dir.clone();
                std::thread::spawn(move || {
                    commands::library::cleanup_legacy_cover_caches(&data_dir);
                });
            }

            // 目录自动监控：按配置启动监听（默认开启，曲库目录白名单变化时增量同步）
            // 注意：config 两项必须先取出再调用（同一表达式里两次 lock 同一 Mutex
            // 会因临时 MutexGuard 存活到语句结束而自死锁，卡死主线程）
            // 目录自动监控：移动端不支持 inotify 监听（沙箱限制），仅桌面端启动。
            #[cfg(not(mobile))]
            {
                let state = app.state::<AppState>();
                let (dirs, watch_enabled) = {
                    let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
                    (config.library_dirs.clone(), config.watch.enabled)
                };
                state.watch.reconfigure(app_handle.clone(), &dirs, watch_enabled);
            }

            // 启动期 SACD 分轨时长校正（后台线程，不阻塞首屏）：
            // 权威时长来自 SACDTRL2 的 MM:SS:FF 时长码（纯 Rust 解析，与 Windows
            // sacd_extract -P 同源），Android 无外部工具同样可用。旧版本按 DST 压缩
            // 数据量推算入库的错值不会自行消失，这里启动后就地修正，无需手动重扫。
            // 探测在曲库锁外进行，只在收集/写回时短暂持锁，桌面与移动端一致。
            {
                let app_bg = app_handle.clone();
                std::thread::spawn(move || {
                    let state = app_bg.state::<AppState>();
                    let plan = {
                        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
                        library::scan::sacd_duration_plan(&library)
                    };
                    if plan.is_empty() {
                        return;
                    }
                    let fixes = library::scan::sacd_duration_fixes(&plan);
                    if fixes.is_empty() {
                        return;
                    }
                    let updated = state
                        .library
                        .lock()
                        .unwrap()
                        .update_durations(&fixes)
                        .unwrap_or(0);
                    if updated > 0 {
                        // 复用目录监控事件通知前端刷新曲库视图（时长列即时更新）
                        let _ = app_bg.emit(
                            "watcher://event",
                            serde_json::json!({ "changes": [], "reason": "sacd-duration" }),
                        );
                    }
                });
            }

            // 不再启动后常驻后台补解析：解析已在「扫描」那一次全量完成（scan_directory），
            // 启动即空转只会把界面卡成「未响应」。SACD 拆轨 / 精确时长等重活改按需（播放时）。

            // 显式给主窗口设置图标：Linux/X11·Wayland 下若不设置，窗口与任务栏
            // 会回退为系统默认（齿轮）图标；安装版另由 .desktop 提供图标。
            // 移动端无窗口装饰概念，跳过（Android / iOS 上设置窗口图标无意义）。
            #[cfg(not(mobile))]
            if let Some(window) = app.get_webview_window("main") {
                if let Ok(icon) =
                    tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))
                {
                    let _ = window.set_icon(icon);
                }
            }

            // ---- 系统托盘（仅桌面端；Android / iOS 无系统托盘概念）----
            #[cfg(not(mobile))]
            {
            // 托盘是增强能力：Linux 部分桌面（缺少 AppIndicator / StatusNotifier 宿主）
            // 创建会失败，但不应因此让整个应用无法启动。整个初始化包进闭包兜底，
            // 失败仅记录日志，由 TRAY_AVAILABLE 让关闭窗口退化为「直接退出」。
            let tray_setup = (|| -> tauri::Result<()> {
            // 菜单：播放/暂停、上一首、下一首 | 显示主窗口、退出
            let toggle_item = MenuItem::with_id(app, "tray_toggle", "播放", true, None::<&str>)?;
            let prev_item = MenuItem::with_id(app, "tray_prev", "上一首", true, None::<&str>)?;
            let next_item = MenuItem::with_id(app, "tray_next", "下一首", true, None::<&str>)?;
            let separator = PredefinedMenuItem::separator(app)?;
            let show_item =
                MenuItem::with_id(app, "tray_show", "显示主窗口", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "tray_quit", "退出", true, None::<&str>)?;
            let tray_menu = Menu::with_items(
                app,
                &[
                    &toggle_item,
                    &prev_item,
                    &next_item,
                    &separator,
                    &show_item,
                    &quit_item,
                ],
            )?;

            // 托盘图标直接使用应用自身的 32x32 PNG，避免任何情况下回退到系统默认图标。
            let tray_icon =
                tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))
                    .expect("加载托盘图标失败");

            let tray = TrayIconBuilder::with_id("main-tray")
                .icon(tray_icon)
                .menu(&tray_menu)
                .tooltip("TPlayer")
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| {
                    let id = event.id().as_ref().to_string();
                    if id == "tray_show" {
                        // 主窗口可能已被「释放内存」销毁：存在则唤起，否则重建
                        let app_clone = app.clone();
                        tauri::async_runtime::spawn(async move {
                            show_or_create_main(app_clone).await
                        });
                        return;
                    }
                    // 托盘菜单回调运行在 WebView 主线程。这里会取 player/library 锁，
                    // 还会调用 play()（等引擎 ack + 写状态文件）。若在主线程直接做，
                    // 后台续播/监控持锁时整个窗口和托盘一起冻结。统一改到阻塞池。
                    let app = app.clone();
                    tauri::async_runtime::spawn_blocking(move || {
                        let state = app.state::<AppState>().inner();
                        match id.as_str() {
                            "tray_toggle" => {
                                let mut player = state.player.lock().unwrap_or_else(|e| e.into_inner());
                                match player.snapshot.status {
                                    PlaybackStatus::Playing => {
                                        let _ = player.pause(&app);
                                    }
                                    PlaybackStatus::Paused => {
                                        let _ = player.resume(&app);
                                    }
                                    _ => {}
                                }
                            }
                            "tray_next" | "tray_prev" => {
                                let target_id = {
                                    let mut player = state.player.lock().unwrap_or_else(|e| e.into_inner());
                                    if id == "tray_next" { player.next() } else { player.previous() }
                                };
                                if let Some(track) = target_id.and_then(|tid| {
                                    state.library.lock().unwrap_or_else(|e| e.into_inner()).get_track(&tid)
                                }) {
                                    let _ = state
                                        .player
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .play(&track, None, &app);
                                }
                            }
                            "tray_quit" => {
                                if let Ok(mut player) = state.player.lock() {
                                    player.save_state();
                                }
                                state.should_quit.store(true, Ordering::SeqCst);
                                app.exit(0);
                            }
                            _ => {}
                        }
                    });
                })
                .on_tray_icon_event(|tray, event| {
                    // 左键单击：显示并聚焦主窗口
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        // 主窗口可能已被「释放内存」销毁：存在则唤起，否则重建
                        let app_clone = app.clone();
                        tauri::async_runtime::spawn(async move {
                            show_or_create_main(app_clone).await
                        });
                    }
                })
                .build(app)?;

            // 托盘状态同步：切歌时更新 tooltip（当前曲目名），播放状态变化时更新"播放/暂停"文案
            let tray_for_events = tray.clone();
            let toggle_for_events = toggle_item.clone();
            let app_for_events = app_handle.clone();
            #[cfg(windows)]
            let smtc_status = std::cell::RefCell::new(String::new());
            #[cfg(windows)]
            let smtc_track_id = std::cell::RefCell::new(String::new());
            app_handle.listen("playback://event", move |event| {
                // 托盘/SMTC 只关心 track 与 status 两类事件。progress 每秒 4 次，
                // 先做轻量前缀判断再决定是否完整反序列化，避免播放期间持续
                // 为会被直接丢弃的事件支付 JSON parse 成本。
                let raw = event.payload();
                if !raw.contains("\"type\":\"track\"") && !raw.contains("\"type\":\"status\"") {
                    return;
                }
                let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
                    return;
                };
                match value.get("type").and_then(|t| t.as_str()) {
                    Some("track") => {
                        let track_id = value
                            .get("payload")
                            .and_then(|p| p.get("trackId"))
                            .and_then(|t| t.as_str())
                            .unwrap_or_default()
                            .to_string();
                        let state = app_for_events.state::<AppState>();
                        let track = state.library.lock().unwrap_or_else(|e| e.into_inner()).get_track(&track_id);
                        let tooltip = match &track {
                            Some(t) => format!("TPlayer - {}", t.title),
                            None => "TPlayer".to_string(),
                        };
                        let _ = tray_for_events.set_tooltip(Some(&tooltip));
                        #[cfg(windows)]
                        {
                            *smtc_track_id.borrow_mut() = track_id;
                            if let Some(t) = track {
                                smtc::update_playback(
                                    &smtc_status.borrow(),
                                    &t.title,
                                    &t.artists.join(", "),
                                    &t.album,
                                );
                            }
                        }
                    }
                    Some("status") => {
                        let status = value
                            .get("payload")
                            .and_then(|p| p.get("status"))
                            .and_then(|s| s.as_str())
                            .unwrap_or("");
                        let text = if status == "playing" { "暂停" } else { "播放" };
                        let _ = toggle_for_events.set_text(text);
                        #[cfg(windows)]
                        {
                            *smtc_status.borrow_mut() = status.to_string();
                            let tid = smtc_track_id.borrow().clone();
                            if !tid.is_empty() {
                                if let Some(t) = app_for_events
                                    .state::<AppState>()
                                    .library
                                    .lock()
                                    .unwrap()
                                    .get_track(&tid)
                                {
                                    smtc::update_playback(
                                        status,
                                        &t.title,
                                        &t.artists.join(", "),
                                        &t.album,
                                    );
                                }
                            }
                        }
                    }
                    _ => {}
                }
            });
            TRAY_AVAILABLE.store(true, Ordering::Relaxed);
            Ok(())
            })();
            if let Err(err) = tray_setup {
                eprintln!("[tray] 系统托盘不可用，应用继续启动（关闭窗口将直接退出）: {err}");
            }
            } // #[cfg(not(mobile))] 系统托盘块结束

            // 主窗口关闭行为（隐藏到托盘驻留 / 释放内存销毁 / 直接退出）抽到独立函数，
            // 便于主窗口被「释放内存」销毁后重建时复用同一套逻辑。
            // 仅桌面端挂接（移动端窗口关闭即退出应用，无托盘驻留概念）。
            #[cfg(not(mobile))]
            if let Some(window) = app.get_webview_window("main") {
                attach_main_window_events(&app_handle, &window);
            }

            // 桌面端主窗口状态巡检：低频兜底「最小化」判定
            // （Tauri 无 Minimized 事件，焦点事件与最小化存在先后竞态）。
            #[cfg(not(mobile))]
            spawn_main_window_watcher(app_handle.clone());

            // Windows 系统媒体控制（任务栏/锁屏/耳机线控）
            #[cfg(windows)]
            smtc::init(app_handle.clone());

            // 启动播放卡死看门狗：与进度时钟独立线程，每 1s 检查 player 锁持有时长，
            // 超过 3s 持续写 [watchdog] 到 playback.log，定位"播放几首后未响应"的真正持锁点。
            crate::player::trace::spawn_watchdog();

            // 启动进度时钟
            spawn_progress_clock(player_handle, app_handle.clone());

            // 已开启 sync-resume 时静默拉起发现 / 监听 / 已配对重连，
            // 不必等用户进实验室点「开启发现」（详见 commands::sync::sync_autostart）。
            tauri::async_runtime::spawn(commands::sync::sync_autostart(app_handle.clone()));

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // 兼容层文件读取（路径白名单同 security::ensure_allowed）
            commands::compat_fs::compat_read_head,
            commands::compat_fs::compat_read_full,
            // 播放
            commands::player::player_set_app_backgrounded,
            commands::player::player_init,
            commands::player::player_context,
            commands::player::player_capabilities,
            commands::player::player_snapshot,
            commands::player::player_play,
            commands::player::player_pause,
            commands::player::player_resume,
            commands::player::player_stop,
            commands::player::player_next,
            commands::player::player_previous,
            commands::player::player_seek,
            commands::player::player_set_volume,
            commands::player::player_set_muted,
            commands::player::player_set_mode,
            commands::player::player_set_crossfade,
            commands::player::player_set_gapless,
            commands::player::player_set_replaygain,
            commands::player::player_set_rate,
            commands::player::player_set_ab_loop,
            commands::diagnostics::player_diagnostics,
            commands::player::player_set_eq,
            commands::player::player_get_eq,
            commands::player::player_set_auto_eq,
            commands::player::player_set_limiter,
            commands::player::player_get_limiter,
            commands::player::player_set_sleep_timer,
            commands::player::player_cancel_sleep_timer,
            commands::player::player_reopen_output,
            commands::player::player_sleep_timer_status,
            commands::player::player_remove_from_queue,
            commands::player::player_move_in_queue,
            // 音频输出模式（共享 / 独占）：独立配置文件 player_config.json，
            // 不受 settings_save 整体替换语义影响
            commands::player::player_get_output_mode,
            commands::player::player_set_output_mode,
            commands::player::player_get_output_status,
            commands::player::player_list_asio_drivers,
            commands::player::player_probe_exclusive_output,
            // DSD 输出模式（PCM 解码 / DoP 直通）：同样落 player_config.json，
            // 平台不能交付 DoP 时返回实际生效的 pcm，不再让前端撞「命令不存在」。
            commands::player::player_get_dsd_mode,
            commands::player::player_set_dsd_mode,
            commands::player::player_dispose,
            // 应用级（官网入口 / 文件关联启动参数）
            commands::app::open_external_url,
            commands::app::session_is_wayland,
            open_files_take,
            smtc_set_thumbnail,
            // 曲库
            commands::library::library_scan,
            commands::library::library_cancel_scan,
            commands::library::library_tracks,
            commands::library::library_search,
            commands::library::library_cover,
            commands::library::library_cover_full,
            commands::library::library_album_cover,
            commands::library::library_artist_cover,
            commands::library::library_aggregates,
            commands::library::library_favorite_ids,
            commands::library::library_set_favorite,
            commands::library::library_set_rating,
            commands::library::library_get_loudness,
            commands::library::library_analyze_loudness,
            commands::library::library_analyze_loudness_missing,
            commands::library::library_analyze_loudness_reanalyze,
            commands::library::library_loudness_coverage,
            commands::library::library_set_favorites,
            commands::library::library_recent,
            commands::library::library_record_played,
            commands::library::library_remove_tracks,
            commands::library::library_add_dir,
            commands::library::library_remove_dir,
            commands::library::library_import_files,
            commands::library::library_meta_verify_status,
            commands::library::library_meta_verify_retry_track,
            commands::library::library_meta_verify_log,
            commands::library::library_resolve_track,
            commands::library::library_resolve_tracks,
            commands::library::library_track_info,
            commands::library::library_list_playlists,
            commands::library::library_create_playlist,
            commands::library::library_create_smart_playlist,
            commands::library::library_set_playlist_rule,
            commands::library::library_rename_playlist,
            commands::library::library_delete_playlist,
            commands::library::library_set_playlist_tracks,
            commands::library::library_add_tracks_to_playlist,
            commands::library::library_remove_track_from_playlist,
            // 歌单导入导出（M3U/PLS）
            commands::library::library_import_playlist,
            commands::library::library_export_playlist,
            // 标签编辑器与批量重命名
            commands::tag_editor::library_update_tags,
            commands::tag_editor::library_reset_tags,
            commands::tag_editor::library_preview_rename,
            commands::tag_editor::library_apply_rename,
            // 音频输出设备枚举与切换（桌面）
            #[cfg(desktop)]
            commands::audio_device::audio_output_devices,
            #[cfg(desktop)]
            commands::audio_device::audio_set_output_device,
            // SACD ISO 导出 DSF/DFF
            commands::sacd_export::sacd_export_tracks,
            // 歌词
            commands::lyrics::lyrics_load,
            commands::lyrics::lyrics_save_offset,
            commands::lyrics::lyrics_clear_cache,
            commands::lyrics::lyrics_sidecar_metadata,
            // 设置
            commands::settings::settings_load,
            commands::settings::settings_save,
            // 实验室（功能开关，与主设置解耦）
            commands::lab::lab_get,
            commands::lab::lab_set_feature,
            commands::lab::lab_set_visualizer_suspended,
            // 实验室·窗口底纹（原生材质运行时切换，免重启）
            commands::lab::lab_window_set_effect,
            // 实验室·窗口底纹（自定义壁纸：导入 / 查询 / 移除）
            commands::lab::lab_import_wallpaper,
            commands::lab::lab_wallpaper_path,
            commands::lab::lab_remove_wallpaper,
            // 实验室·窗口底纹（每日壁纸：Bing 每日图像，与 Edge 同源）
            commands::lab::lab_fetch_daily_wallpaper,
            commands::lab::lab_clear_daily_wallpaper,
            // 实验室·无网同步续播（功能随正式包编入，运行时由 lab 开关门控）
            commands::sync::sync_identity,
            commands::sync::sync_local_ip,
            commands::sync::sync_discovery_start,
            commands::sync::sync_discovery_stop,
            commands::sync::sync_probe_peer,
            commands::sync::sync_peers,
            commands::sync::sync_known_peers,
            commands::sync::sync_connect,
            commands::sync::sync_pending_pairings,
            commands::sync::sync_pair_confirm,
            commands::sync::sync_pairings,
            commands::sync::sync_connections,
            commands::sync::sync_disconnect,
            commands::sync::sync_forget_pairing,
            commands::sync::sync_overview,
            commands::sync::sync_publish_playback_snapshot,
            commands::sync::sync_resume_accept,
            commands::sync::sync_resume_dismiss,
            commands::sync::sync_handoff_export,
            commands::sync::sync_handoff_import,
            commands::sync_resume::sync_resume_policy,
            commands::sync_resume::sync_resume_policy_save,
            commands::sync_resume::sync_resume_record_play,
            commands::sync_resume::sync_resume_prune,
            commands::sync_resume::sync_resume_track_status,
            // 目录监控
            commands::watch::watcher_status,
            // 音频转换 / 第三方解码包：仅桌面注册，Android 上这些命令根本不存在，
            // 前端亦无入口，避免对缺失后端发起无效 IPC。
            #[cfg(desktop)]
            commands::converter::converter_start,
            #[cfg(desktop)]
            commands::converter::converter_cancel,
            #[cfg(desktop)]
            commands::converter::converter_probe_files,
            // 自动更新：本机构建是否支持应用内更新（非 MSIX / 非 Store 版）
            updater_available,
            #[cfg(desktop)]
            commands::deps::deps_status,
            #[cfg(desktop)]
            commands::deps::deps_install,
            #[cfg(desktop)]
            commands::deps::deps_install_local,
            #[cfg(desktop)]
            commands::deps::deps_open_folder,
            #[cfg(desktop)]
            commands::deps::deps_remove,
            // 实验室·悬浮歌词：独立窗口（脱离主窗口）。移动端不支持独立窗口，仅桌面端提供命令。
            #[cfg(desktop)]
            commands::floating_lyrics::floating_lyrics_open,
            #[cfg(desktop)]
            commands::floating_lyrics::floating_lyrics_close,
            #[cfg(desktop)]
            commands::floating_lyrics::floating_lyrics_is_open,
            // 任务栏歌词：贴主屏工作区底边的精简单行窗口
            #[cfg(desktop)]
            commands::floating_lyrics::taskbar_lyrics_open,
            #[cfg(desktop)]
            commands::floating_lyrics::taskbar_lyrics_close,
            #[cfg(desktop)]
            commands::floating_lyrics::taskbar_lyrics_is_open,
            #[cfg(desktop)]
            commands::floating_lyrics::floating_lyrics_activate_main,
            // 模块化工作台：脱离主界面的独立桌面窗口 + 一键恢复原界面。
            #[cfg(desktop)]
            commands::workspace::workspace_window_open,
            #[cfg(desktop)]
            commands::workspace::workspace_window_close,
            #[cfg(desktop)]
            commands::workspace::workspace_window_restore_main,
            #[cfg(desktop)]
            commands::workspace::workspace_main_window_show,
            #[cfg(desktop)]
            commands::workspace::workspace_window_is_open,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_open,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_close,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_return,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_close_all,
            #[cfg(desktop)]
            commands::workspace::workspace_drop_overlay_open,
            #[cfg(desktop)]
            commands::workspace::workspace_drop_overlay_close,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_drop,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_show,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_hide,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_arrange,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_apply,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_rects,
            #[cfg(desktop)]
            commands::workspace::workspace_widget_sync_groups,
            // 桌面小组件布局持久化：appDataDir/layout.json
            #[cfg(desktop)]
            commands::workspace::save_layout,
            #[cfg(desktop)]
            commands::workspace::load_layout,
            // Android 媒体库目录：一次性全局授权后的系统目录选择器 / 目录浏览 / 清单同步 / 状态查询
            #[cfg(target_os = "android")]
            crate::library::saf::android_sync_library,
            #[cfg(target_os = "android")]
            crate::library::saf::android_release_library_tree,
            #[cfg(target_os = "android")]
            crate::library::saf::android_storage_access_info,
            #[cfg(target_os = "android")]
            crate::library::saf::android_list_storage_roots,
            #[cfg(target_os = "android")]
            crate::library::saf::android_list_child_dirs,
            #[cfg(target_os = "android")]
            crate::library::saf::android_request_all_files_access,
            #[cfg(target_os = "android")]
            crate::library::saf::android_import_local_dirs,
            #[cfg(target_os = "android")]
            crate::library::saf::android_system_picker_available,
            #[cfg(target_os = "android")]
            crate::library::saf::android_pick_library_tree,
            // Android 系统栏占位（状态栏 / 手势条避让）
            #[cfg(target_os = "android")]
            crate::library::insets::android_window_insets,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            // 仅剩托盘 / 悬浮歌词（无其它窗口）时保活：主窗口被「释放内存」销毁后若不想真正
            // 退出，拦截 ExitRequested；仅当 should_quit 置位（托盘退出 / 关闭即退出）才允许退出。
            if let RunEvent::ExitRequested { api: _api, .. } = event {
                // 仅桌面端在「无窗口且不应退出」时保活（托盘驻留）；移动端窗口关闭即退出。
                #[cfg(not(mobile))]
                if let Some(state) = app_handle.try_state::<AppState>() {
                    if !state.should_quit.load(Ordering::SeqCst) {
                        _api.prevent_exit();
                    }
                }
                return;
            }
            // 进程退出前的最后兜底：无论窗口关闭、托盘退出还是系统关机/注销
            // 走到运行循环收尾，都把播放状态（毫秒断点 + 队列 + 播放习惯）落盘。
            // 强杀（taskkill /F、断电）无法拦截，由播放中 5s 节流保存兜底。
            if let RunEvent::Exit = event {
                if let Some(state) = app_handle.try_state::<AppState>() {
                    if let Ok(mut player) = state.player.lock() {
                        player.save_state();
                    }
                    // 干净退出：清除曲库「运行中」标记，下次启动不做崩溃回退。
                    // 崩溃 / 强杀 / 卡死走不到这里，下次启动会按最后一次好状态还原。
                    if let Ok(library) = state.library.lock() {
                        library.mark_clean_shutdown();
                    }
                }
            }
        });
}

/// 是否运行在 Microsoft Store / MSIX 打包容器中。
///
/// Store 版必须走 Store 更新、不能用自带更新器（否则审核被拒）；此函数据此决定是否注册
/// updater 插件。原理：在非打包环境（普通 NSIS 安装、开发模式）下 `Package::Current()`
/// 会返回错误，只有打包进 MSIX 时才成功，故用 `is_ok()` 区分。
#[cfg(windows)]
fn is_packaged_msix() -> bool {
    use windows::ApplicationModel::Package;
    // Package::Current() 失败（非打包）或取其 Id 失败（理论上不会）都视为非 Store 版
    Package::Current().and_then(|p| p.Id()).is_ok()
}

// 桌面非 Windows 才需要该兜底；移动端既不注册 updater 也不查询 MSIX 状态。
#[cfg(all(not(windows), not(mobile)))]
fn is_packaged_msix() -> bool {
    false
}

/// 前端用于判断是否启用应用内更新。
///
/// 经 Microsoft Store 分发的 MSIX 版**不能**自带更新器（Store 政策要求更新只能走 Store），
/// `is_packaged_msix()` 为 true 时后端不会注册 updater 插件。此命令让前端据此跳过检查，
/// 避免对不存在的 updater 插件发起无效 IPC 与日志噪声。
#[tauri::command]
fn updater_available() -> bool {
    // 移动端从未注册 updater 插件（见 run()），必须显式返回 false，
    // 否则前端会对不存在的插件发起 IPC 并把「检查更新」入口暴露给用户。
    #[cfg(mobile)]
    {
        false
    }
    #[cfg(not(mobile))]
    {
        !is_packaged_msix()
    }
}

/// 一次性迁移旧版本（identifier = com.tplayer.next，数据目录 %APPDATA%\TPlayer Next）的数据到当前目录。
///
/// 触发条件：当前数据目录（%APPDATA%\com.tplayer）尚无 config.json 且旧目录存在。
/// 仅做增量拷贝（不删除旧目录、不覆盖新数据），失败仅记录日志、不影响启动。
fn migrate_legacy_app_data(current: &PathBuf) {
    let Some(parent) = current.parent() else {
        return;
    };
    let legacy = parent.join("TPlayer Next");
    if !legacy.exists() {
        return;
    }
    // 已持有配置则跳过，避免覆盖当前版本数据
    if current.join("config.json").exists() {
        return;
    }
    // 一次性迁移旧数据目录：失败不影响启动（用当前空配置继续），静默跳过
    if std::fs::create_dir_all(current).is_err() {
        return;
    }
    let _ = copy_dir_all(&legacy, current);
}

/// 递归拷贝目录（仅复制、不删除目标中已存在的其它文件）。
fn copy_dir_all(src: &PathBuf, dst: &PathBuf) -> std::io::Result<()> {
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            std::fs::create_dir_all(&target)?;
            copy_dir_all(&src_path, &target)?;
        } else {
            std::fs::copy(&src_path, &target)?;
        }
    }
    Ok(())
}

/// 主窗口恢复可见事件：前端收到后立即对齐一次播放状态（曲目 / 进度 / 队列）。
#[cfg(not(mobile))]
const MAIN_RESUMED_EVENT: &str = "main://resumed";

/// 主窗口可见性事件：后端是桌面端可见性的权威来源。
///
/// 为什么要由 Rust 主动下发：Windows 最小化 / 隐藏到托盘时，WebView2 不保证
/// 派发 `visibilitychange`，仅靠前端上报会漏掉「已经进后台」这一刻——
/// 前端界面继续渲染，后端也继续 4Hz 推送进度，正是本优化要消除的开销。
#[cfg(not(mobile))]
const MAIN_VISIBILITY_EVENT: &str = "main://visibility";

/// 主窗口当前是否不可见（隐藏到托盘）。
///
/// 静态而非闭包局部变量：主窗口被「释放内存」销毁后由托盘重建，
/// 隐藏状态需要在「关闭到托盘」与「托盘唤回」两个入口之间共享。
#[cfg(not(mobile))]
static MAIN_WINDOW_HIDDEN: AtomicBool = AtomicBool::new(false);

/// 系统托盘是否成功创建。
///
/// 部分 Linux 桌面缺少 AppIndicator / StatusNotifier 宿主，托盘创建可能失败；
/// 此时关闭主窗口不能再「隐藏到托盘」（用户无法唤回），必须改为直接退出。
#[cfg(not(mobile))]
static TRAY_AVAILABLE: AtomicBool = AtomicBool::new(false);

/// 主窗口当前是否最小化。
///
/// Tauri 2.12 的 `WindowEvent` 没有 Minimized 变体（只有 Focused / Resized / Moved …），
/// 且 Windows 上「最小化 → 失焦」存在先后竞态（焦点事件可能先于最小化样式到达），
/// 因此最小化状态由两条路径共同维护：
/// ① 焦点事件里即时查询一次 `is_minimized()`；② 低频巡检线程兜底轮询。
#[cfg(not(mobile))]
static MAIN_WINDOW_MINIMIZED: AtomicBool = AtomicBool::new(false);

/// 主窗口当前是否有焦点。
#[cfg(not(mobile))]
static MAIN_WINDOW_FOCUSED: AtomicBool = AtomicBool::new(true);

/// 已下发给前端的可见 / 焦点状态：仅在变化时广播，避免焦点抖动刷屏。
#[cfg(not(mobile))]
static MAIN_EMITTED_HIDDEN: AtomicBool = AtomicBool::new(false);
/// 已下发给前端的焦点状态（与可见性分开记账，便于判定「从后台回到前台」）。
#[cfg(not(mobile))]
static MAIN_EMITTED_FOCUSED: AtomicBool = AtomicBool::new(true);

/// 通知主窗口「已恢复可见」，前端据此重新读取可见性并拉一次播放快照。
#[cfg(not(mobile))]
fn emit_main_resumed(app: &AppHandle) {
    let _ = app.emit_to("main", MAIN_RESUMED_EVENT, serde_json::json!({}));
}

/// 通知主窗口当前的可见 / 焦点状态，前端据此决定是否继续绘制主界面。
#[cfg(not(mobile))]
fn emit_main_visibility(app: &AppHandle, hidden: bool, focused: bool) {
    let _ = app.emit_to(
        "main",
        MAIN_VISIBILITY_EVENT,
        serde_json::json!({ "hidden": hidden, "focused": focused }),
    );
}

/// 汇总主窗口的可见 / 焦点状态 → 后端节流 + 下发前端。
///
/// - 真正不可见（最小化 / 隐藏到托盘）：Progress 推送降到 1Hz 并挂起 FFT；
/// - 仅失焦但仍可见：只降频，频谱照常；
/// - 从不可见回到可见：额外广播 `main://resumed`，前端立即对齐播放状态。
#[cfg(not(mobile))]
fn apply_main_window_visibility(app: &AppHandle) {
    let is_hidden =
        MAIN_WINDOW_MINIMIZED.load(Ordering::Relaxed) || MAIN_WINDOW_HIDDEN.load(Ordering::Relaxed);
    let is_focused = MAIN_WINDOW_FOCUSED.load(Ordering::Relaxed);
    crate::player::handle::set_window_visibility(is_hidden, is_focused);
    let was_hidden = MAIN_EMITTED_HIDDEN.swap(is_hidden, Ordering::Relaxed);
    let was_focused = MAIN_EMITTED_FOCUSED.swap(is_focused, Ordering::Relaxed);
    if was_hidden != is_hidden || was_focused != is_focused {
        // WebView 在最小化 / 隐藏时可能不派发 DOM 事件，前端必须由后端驱动停绘。
        emit_main_visibility(app, is_hidden, is_focused);
        if was_hidden && !is_hidden {
            emit_main_resumed(app);
        }
    }
}

/// 主窗口状态巡检线程：低频查询主窗口的最小化状态。
///
/// 兜住事件路径漏判的情况（任务栏还原、「显示桌面」、最小化与失焦的先后竞态）。
/// 开销可忽略：一次窗口样式查询，不触碰 WebView 与渲染进程。
#[cfg(not(mobile))]
fn spawn_main_window_watcher(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let Some(window) = app.get_webview_window("main") else {
            continue;
        };
        let minimized = window.is_minimized().unwrap_or(false);
        if MAIN_WINDOW_MINIMIZED.swap(minimized, Ordering::Relaxed) != minimized {
            apply_main_window_visibility(&app);
        }
    });
}

/// 主窗口事件：关闭行为 + 前后台可见性。
///
/// 关闭行为：保存播放状态后，按配置决定「隐藏到托盘驻留」「销毁释放内存」还是「直接退出」。
/// 抽成独立函数，便于主窗口被「释放内存」销毁、由托盘「显示主窗口」重建后复用同一套逻辑。
///
/// 优先级：托盘/关闭即退出置位 → 真正退出；否则实验室·释放内存（独立功能，与悬浮歌词解耦）
/// 不拦截关闭、让 Tauri 默认销毁主窗口；悬浮歌词为独立窗口 `floating-lyrics`，无论是否启用
/// 都不受影响；否则默认「隐藏到托盘驻留」（既有行为）。
///
/// 可见性：最小化 / 隐藏到托盘 → 后端把应用标记为后台（Progress 推送降到 1Hz、挂起 FFT）；
/// 失焦但仍可见 → 只降频，频谱照常；恢复（聚焦 / 还原 / 托盘唤回）→ 恢复频率并广播
/// `main://resumed`，前端立即对齐一次播放状态。
///
/// 为什么必须后端自己判定：WebView 在最小化 / 隐藏时可能被系统节流甚至不派发 DOM 事件，
/// 只靠前端上报会漏掉「已经进后台」这一刻，后端会继续以 4Hz 推送进度。
#[cfg(not(mobile))]
fn attach_main_window_events(app: &AppHandle, window: &WebviewWindow) {
    let app_for_events = app.clone();
    let window_for_hide = window.clone();
    let window_for_state = window.clone();
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::CloseRequested { api, .. } => {
            if let Some(state) = app_for_events.try_state::<AppState>() {
                // 关闭时先落盘播放状态（断点 + 队列 + 播放习惯）
                if let Ok(mut player) = state.player.lock() {
                    player.save_state();
                }
                // 托盘"退出" / 关闭即退出 已置位：不拦截，让应用真正退出
                if state.should_quit.load(Ordering::SeqCst) {
                    return;
                }
                // 托盘未创建成功（如 Linux 桌面缺少 AppIndicator 宿主）：
                // 隐藏后用户无法再唤回窗口，这里直接退出，避免「窗口消失但进程仍在」。
                if !TRAY_AVAILABLE.load(Ordering::Relaxed) {
                    state.should_quit.store(true, Ordering::SeqCst);
                    app_for_events.exit(0);
                    return;
                }
                // 读取实时配置：关闭即退出 / 关闭到托盘释放内存
                let (quit_on_close, release_memory) = state
                    .config
                    .lock()
                    .map(|c| {
                        let quit = c.quit_on_close;
                        // 独立功能：仅由「关闭到托盘时释放主界面内存」开关决定，与悬浮歌词解耦
                        let release = c.lab.is_enabled("tray-release-memory");
                        (quit, release)
                    })
                    .unwrap_or((false, false));
                // 开启"关闭即退出"：置位退出标志后真正退出，不驻留托盘
                if quit_on_close {
                    state.should_quit.store(true, Ordering::SeqCst);
                    app_for_events.exit(0);
                    return;
                }
                // 实验室·关闭到托盘释放主界面内存：不拦截关闭，让 Tauri 默认销毁主窗口，
                // 释放其渲染进程内存（数百 MB 级）；悬浮歌词独立窗口不受影响。若销毁后仅剩
                // 托盘，由 RunEvent::ExitRequested 保活、不退出应用。
                if release_memory {
                    MAIN_WINDOW_HIDDEN.store(true, Ordering::Relaxed);
                    apply_main_window_visibility(&app_for_events);
                    return;
                }
                // 默认行为：隐藏到托盘驻留（既有行为）
                api.prevent_close();
                let _ = window_for_hide.hide();
                // 窗口已不可见：后端停止高频推送，等托盘唤回时再恢复
                MAIN_WINDOW_HIDDEN.store(true, Ordering::Relaxed);
                apply_main_window_visibility(&app_for_events);
            }
        }
        tauri::WindowEvent::Focused(value) => {
            MAIN_WINDOW_FOCUSED.store(*value, Ordering::Relaxed);
            // 最小化会同时夺走焦点：即时查询一次真实最小化状态，
            // 避免「已最小化」被当成「仅失焦」而继续 4Hz 推送。
            let minimized = window_for_state.is_minimized().unwrap_or(false);
            MAIN_WINDOW_MINIMIZED.store(minimized, Ordering::Relaxed);
            apply_main_window_visibility(&app_for_events);
        }
        _ => {}
    });
}

/// 从托盘「显示主窗口」：主窗口存在则唤起；若此前被「释放内存」销毁，则按 tauri.conf.json
/// 的 main 窗口参数重建，并重新挂接关闭行为。
/// 仅桌面端（托盘存在）调用，移动端无系统托盘概念。
#[cfg(not(mobile))]
pub(crate) async fn show_or_create_main(app: AppHandle) {
    // 托盘唤回 = 主窗口重新可见：先清掉「隐藏到托盘 / 最小化 / 失焦」标记，
    // 否则后续窗口事件仍会按「已隐藏」处理，前端与后端都无法恢复前台节奏。
    MAIN_WINDOW_HIDDEN.store(false, Ordering::Relaxed);
    MAIN_WINDOW_MINIMIZED.store(false, Ordering::Relaxed);
    MAIN_WINDOW_FOCUSED.store(true, Ordering::Relaxed);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        #[cfg(not(mobile))]
        let _ = window.unminimize();
        let _ = window.set_focus();
        // 托盘唤回不一定伴随 Focused(true)（窗口可能本来就持有焦点），
        // 这里直接下发一次权威可见性 + 恢复事件，让前端立即对齐状态。
        apply_main_window_visibility(&app);
        return;
    }
    let mut builder = tauri::WebviewWindowBuilder::new(
        &app,
        "main",
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("TPlayer")
    .inner_size(1200.0, 780.0)
    .min_inner_size(420.0, 620.0)
    .resizable(true)
    .transparent(true)
    .center();
    // 原生窗口装饰仅桌面端有意义（Android / iOS 无标题栏概念，且无此 API）
    #[cfg(not(mobile))]
    {
        builder = builder.decorations(false);
    }
    match builder.build() {
        Ok(win) => attach_main_window_events(&app, &win),
        Err(e) => eprintln!("[tray] 重建主窗口失败: {e}"),
    }
}
