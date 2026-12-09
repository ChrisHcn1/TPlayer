# 任务分解：启动期预热独占输出 + 首次起播淡入修正

> 规格见 `spec.md`。按顺序执行，每步完成后跑对应的检查。

## T1 独占端支持「暂停态打开」与存活检测
文件：`src-tauri/src/player/exclusive_sink.rs`
- [x] `Shared::new(paused: bool)`，`paused: AtomicBool::new(paused)`。
- [x] `ExclusiveSink::open` → `open_with(rate, false)`；新增 `open_paused(rate)`（Windows 为暂停态打开，非 Windows 返回 Err）。
- [x] 新增 `pub fn is_alive(&self) -> bool`（渲染线程存活且未 stop）。

## T2 预热槽与复用规则
文件：`src-tauri/src/player/exclusive_sink.rs`
- [x] `struct Prewarmed { sink: Arc<ExclusiveSink>, rate: u32, at: Instant }` + `static PREWARMED: Mutex<Option<Prewarmed>>`。
- [x] `prewarm_in_background(rate)`：非 Windows no-op；已有同采样率存活预热则跳过；命名线程 `exclusive-prewarm` 调 `open_paused`，成功才填槽，失败仅 eprintln（含 `PREWARMING` 互斥与线程启动失败复位）。
- [x] `take_prewarmed(track_rate)`：存活/30min TTL 校验 + `prewarm_rate_matches`，不匹配则丢弃。
- [x] `discard_prewarmed()`。
- [x] `prewarm_rate_matches(pre, track)` 纯函数 + 3 组单测。

## T3 引擎接管预热、管理失效、缩短纯淡入
文件：`src-tauri/src/player/engine.rs`
- [x] `make_sink` 独占分支：先 `take_prewarmed`，命中则 `play()` 解除暂停并返回 `OutputSink::exclusive(pre)`。
- [x] `reopen_stream` 开头 `discard_prewarmed()`。
- [x] `set_output_mode`：切共享丢弃预热（运行时空闲切换的预热改由命令层在 `player_set_output_mode` 触发，避免启动期与 setup 的预热并发抢占设备）。
- [x] 新增 `FIRST_PLAY_FADE_IN_MS = 250`，`tick_fades` 纯淡入分支按 `fade_ms.min(FIRST_PLAY_FADE_IN_MS)` 计算；交叉淡化分支不变。

## T4 setup 启动预热
文件：`src-tauri/src/lib.rs`
- [x] 打开 library 后、移入 AppState 前，用 `persist::load(&playback_path)` + `library.get_track` 推导 `prewarm_rate`（SACD → 0）。
- [x] 在 `set_output_mode` / 桌面端 `set_output_device` 之后：`if cfg!(windows) && persisted_output_mode.is_exclusive() { prewarm_in_background(prewarm_rate); }`。
- [x] 命令层 `player_set_output_mode`：空闲切到独占后按当前曲目采样率后台预热。

## T5 验证
- [x] `src-tauri`：`$env:CARGO_TARGET_DIR="target-check-tmp"; cargo check --message-format short`（通过，无 error）
- [x] `src-tauri`：`cargo test --lib prewarm_`（3 passed）
- [x] 汇总需用户在 Windows 实听确认的项（立即出声、独占状态、空闲占用、共享切换、断点续播）。
