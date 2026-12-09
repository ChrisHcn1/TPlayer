# 启动期预热独占输出 + 首次起播淡入修正

## 1. 问题

用户已开启独占输出（`player_config.json` → `outputMode: "exclusive"`）。每次启动应用后按播放，要等约 3~5 秒才听到声音，表现为「应用启动后再启动独占输出导致无声间隙」。

现状事实（已核对代码）：

- 独占客户端只在首次播放时创建：
  - `src-tauri/src/player/engine.rs` `RodioEngine::make_sink`（约 L1545）：
    `if self.output_mode.is_exclusive() … ExclusiveSink::open(track_rate.unwrap_or(0))`；
  - `src-tauri/src/player/exclusive_sink.rs` `ExclusiveSink::open`（约 L239）：起渲染线程 →
    `wasapi_exclusive::exclusive_init`（COM 套间 / 设备枚举 / 格式协商 / `Initialize`）→ 回执。
  - 启动期 `lib.rs` 只做了 `engine_handle.set_output_mode(persisted_output_mode, 0)`，
    无曲目时 `reopen_stream` 不会创建任何输出端 → 首次播放才付这笔初始化时间。
- 另一半「无声」来自淡入：启动断点续播路径为
  `PlayerHandle::resume`（handle.rs 约 L1024）→ `engine.play_at` → `play`；
  `play` 末尾 `fade_in_started = Some(now)`，播放链 `fade_gain` 从 0 开始，
  而 `tick_fades` 的纯淡入分支使用 `fade_ms`（= 配置的交叉淡化时长，当前 3000ms），
  于是开播后约 3 秒增益才爬到 1 —— 与用户描述的 3~5 秒「无声间隙」吻合。
- 共享输出在 `RodioEngine::new()` 中已随启动打开；分析器、自适应规则等也已在 setup 初始化。
  也就是说，独占是唯一「起播才加载」的音频关键链路，不需要大面积重构其他功能。

## 2. 目标

1. 应用启动时，若持久化输出模式为独占，则在 setup 阶段**并行**预打开 WASAPI 独占客户端
   （暂停态、不写音频），首次播放直接接管，消除设备初始化等待。
2. 预热失败绝不影响启动与播放：首次播放仍按原逻辑打开独占，失败回退共享。
3. 首次起播（含断点续播）的淡入不再沿用跨曲交叉淡化时长，改为固定短淡入，消除「几秒才出声」。
4. 预热只在采样率匹配时复用，避免为了复用而静默重采样、破坏 bit-perfect 语义。

## 3. 非目标

- 不改动独占输出设备选择语义（当前独占始终使用系统默认渲染端点，本次保持）。
- 不改动交叉淡化（曲间 3s 重叠淡化）的既有行为，只缩短「无旧曲时的纯淡入」。
- 不改动其它平台（非 Windows 独占仍返回 Err，预热为 no-op）。
- 不重构其它启动加载项（已随启动加载）。
- 不做 git 提交（用户未要求）。

## 4. 设计

### 4.1 `src-tauri/src/player/exclusive_sink.rs`

1. `Shared::new()` → `Shared::new(paused: bool)`，`paused: AtomicBool::new(paused)`。
2. `ExclusiveSink::open(rate)` 保持不变，内部转 `open_with(rate, false)`；
   新增：
   - `#[cfg(windows)] pub fn open_paused(requested_rate: u32) -> Result<Self, String>`
     → `open_with(requested_rate, true)`：渲染线程创建后**保持暂停**，不 `Start`、不写设备，
     避免空闲期占用 WASAPI 缓冲/功耗。
   - `#[cfg(not(windows))] pub fn open_paused(_: u32) -> Result<Self, String>` 返回 Err。
3. 新增 `pub fn is_alive(&self) -> bool`：`render` JoinHandle 存在且 `!is_finished()`，
   且 `!shared.stop`。设备失效/被拔出时渲染线程退出 → 视为不可复用。
4. 新增启动预热槽（同文件）：
   ```rust
   struct Prewarmed { sink: Arc<ExclusiveSink>, rate: u32, at: Instant }
   static PREWARMED: Mutex<Option<Prewarmed>> = Mutex::new(None);
   const PREWARM_TTL: Duration = Duration::from_secs(30 * 60);

   pub fn prewarm_in_background(requested_rate: u32)
   pub fn take_prewarmed(track_rate: u32) -> Option<Arc<ExclusiveSink>>
   pub fn discard_prewarmed()
   fn prewarm_rate_matches(pre: u32, track: u32) -> bool  // 纯函数，可单测
   ```
   - `prewarm_in_background`：`#[cfg(not(windows))]` no-op；槽内已有同采样率的存活预热则直接返回；
     否则起命名线程 `exclusive-prewarm` → `ExclusiveSink::open_paused(rate)`：
     成功且槽仍为空才放入；失败仅 `eprintln!`（**不写** `LAST_ERROR`，避免设置页把预热失败误报为播放失败）。
   - `take_prewarmed`：取出槽值；若 `!is_alive()` 或超 `PREWARM_TTL` → 丢弃返回 None；
     若 `prewarm_rate_matches(pre, track)` 为真 → 返回；否则丢弃（`Drop`→`stop()`
     会清 `set_output_rate_override(None)`）返回 None。
   - `prewarm_rate_matches`：`track == 0 || pre == 0 || track == pre`
     （0 = 跟随设备原生采样率，与 `ExclusiveSink::open(0)` 语义一致）。
   - `discard_prewarmed`：`PREWARMED.lock().take()` 后 drop。
   - 补充单元测试（`#[cfg(test)]`）：`prewarm_rate_matches` 的 0 / 相等 / 不同三组。

### 4.2 `src-tauri/src/player/engine.rs`

1. `make_sink` 独占分支：在原有「释放共享流 + 80ms」之后、`ExclusiveSink::open` 之前插入：
   ```rust
   if let Some(pre) = super::exclusive_sink::take_prewarmed(track_rate.unwrap_or(0)) {
       pre.play();                      // 预热端创建时为暂停态，接管后解除暂停
       return Ok(OutputSink::exclusive(pre));
   }
   ```
   失败回退共享的原逻辑完全保留。
2. `reopen_stream`（约 L2254）开头调用 `super::exclusive_sink::discard_prewarmed()`：
   设备切换 / 输出重建可能换端点，旧预热客户端不再可靠。
3. `set_output_mode`（约 L1578）：切到共享时 `discard_prewarmed()`；
   切到独占且 `current_path.is_none()`（空闲、reopen 不会真正建链路）时，
   `prewarm_in_background(0)`，让「应用运行中才开启独占」也能在下次起播前完成预热。
4. 新增常量 `const FIRST_PLAY_FADE_IN_MS: u64 = 250;`（模块级）。
   `tick_fades` 的「无旧曲的纯淡入」分支改用
   `let fade_in_ms = fade_ms.min(FIRST_PLAY_FADE_IN_MS);`，`t` 按 `fade_in_ms` 计算；
   交叉淡化分支（`fading_out.is_some()`）保持原时长不变。

### 4.3 `src-tauri/src/lib.rs`（setup）

1. 在 `library` 打开后、移入 `AppState` 前，计算预热采样率：
   ```rust
   let pending = crate::player::persist::load(&playback_path);
   let prewarm_rate = pending
       .as_ref()
       .and_then(|p| p.track_id.as_deref())
       .and_then(|id| library.get_track(id))
       .map(|t| if t.is_sacd { 0 } else { t.sample_rate.unwrap_or(0) })
       .unwrap_or(0);
   ```
   （SACD 虚拟轨的 DSD 采样率不能作为 PCM 独占格式；`play` 对 SACD 也按设备原生协商。
   CUE 分轨的 `sample_rate` 与 `play` 时 lofty 读到的一致，可直接使用。）
2. 在 `engine_handle.set_output_mode(...)`、桌面端 `engine_handle.set_output_device(...)`
   **之后**（顺序很重要：`reopen_stream` 会丢弃预热）：
   ```rust
   if cfg!(windows) && persisted_output_mode.is_exclusive() {
       crate::player::exclusive_sink::prewarm_in_background(prewarm_rate);
   }
   ```

## 5. 行为与权衡（需确认）

- 预热客户端在启动成功后**一直持有独占端点**（暂停、不写音频）直到被首次播放接管、
  切换为共享输出或应用退出。按 WASAPI 独占语义，其他程序的共享输出在此期间可能被静音。
  这是「独占输出随应用启动加载」的必然结果，属于用户开启独占后的预期取舍；
  切回共享模式会立即 `discard_prewarmed` 释放。
- 采样率不匹配（如设备原生 48k、预热按 44.1k，用户播 96k 曲目）时丢弃预热、正常重开，
  无额外成本（最多一次 80ms 设备交还等待），不会重采样冒充 bit-perfect。
- 首次起播淡入上限 250ms 只作用于「无旧曲的纯淡入」（启动续播 / 手动首播 / seek 重建），
  曲间交叉淡化时长不变。
- 预热线程与渲染线程同名空间无冲突；预热失败只留日志，不影响任何播放行为。

## 6. 验证

1. Rust 编译：`src-tauri` 下
   `$env:CARGO_TARGET_DIR="target-check-tmp"; cargo check --message-format short`。
2. 单元测试：`cargo test --lib prewarm_rate_matches`（`src-tauri`，同上 target 目录）。
3. Windows 实听（需用户配合）：
   - 独占开启 → 重启应用 → 启动后播放：应立即出声（不再有 3~5 秒等待）；
   - 播放状态快照 / 实验室输出状态仍显示 `active_mode = exclusive`、无「回退共享」原因；
   - 空闲时用其它程序放音，确认是否被独占占用（预期会被占用，属已声明取舍）；
   - 实验室切回共享 → 其它程序恢复声音；再切独占且不播放 → 预热生效。
4. 断点续播：上次播放到中途退出 → 重启 → 自动续播应立即出声且位置正确。

## 7. 变更文件清单

- `src-tauri/src/player/exclusive_sink.rs`（预热槽、`open_paused`、`is_alive`、单测）
- `src-tauri/src/player/engine.rs`（`make_sink` 接管预热、`reopen_stream`/`set_output_mode` 预热管理、纯淡入时长上限）
- `src-tauri/src/lib.rs`（setup 启动预热与采样率推导）

## 8. 审批

以上设计（尤其是第 5 节的「空闲期持有独占端点」取舍）需用户确认后再进入实现。
