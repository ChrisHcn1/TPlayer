# ASIO 输出 + DSD（DoP）实现任务

> 依赖顺序自上而下；每项完成后跑对应验证。遵循「不做假功能 / 失败必回退 / 不 panic」。

## T1 输出模式扩展

- [x] `src-tauri/src/player/output_mode.rs`
  - 新增 `OutputMode::Asio`、`as_str() -> "asio"`、`parse("asio")`、`is_asio()`、`is_device_exclusive()`。
  - 单测：serde 往返、parse、device 判定、默认 `Shared`。
- 验证：`cargo test --lib output_mode`。

## T2 ASIO FFI 与驱动枚举

- [x] `src-tauri/Cargo.toml`：`windows` features 增加 `Win32_System_Registry`。
- [x] 新建 `src-tauri/src/player/asio.rs`（`cfg(windows)`）：
  - `AsioDriverInfo` + `list_drivers()`（HKLM 64/32 位视图，CLSIDFromString，异常返回空）。
  - `#[repr(C)]` vtable / `AsioBufferInfo` / `AsioChannelInfo` / `AsioCallbacks` 常量。
  - `AsioShared`（原子量 + ring/dop 槽 + 两个 buffer 指针）+ `ACTIVE: AtomicPtr`。
  - `buffer_switch` / `buffer_switch_time_info` / `asio_message`（无 panic）。
  - 非 Windows 空实现 `list_drivers()`。
- 验证：`cargo check`；单测仅覆盖 CLSID 字符串解析（纯函数）。

## T3 AsioSink 播放端

- [x] `asio.rs`：`AsioSink::open(requested_rate)`（控制线程完成 COM/init/格式协商/createBuffers/start）；
  `append`（泵线程重采样 + 音量）、`request_seamless_swap`、`set_volume`、`set_paused`、
  `clear`、`stop`、`empty`、`is_alive`、`format`、`driver_name`。
- [x] 控制线程收尾：`stop → ACTIVE=null → disposeBuffers → Release → CoUninitialize`。
- 验证：`cargo check`；本机无驱动 → `open` 返回明确错误且不崩溃（可在单元测试中仅测错误路径）。

## T4 OutputSink 接入 ASIO

- [x] `src-tauri/src/player/exclusive_sink.rs`
  - `SinkKind::Asio(Arc<AsioSink>)`；`is_exclusive()` 改为设备级（Exclusive|Asio）、新增 `is_asio()`、
    `active_mode_str()`；所有方法补 ASIO 分支。
  - `src-tauri/src/player/mod.rs`：`pub mod asio;`。
- 验证：`cargo check` + 既有 `exclusive_sink` 单测。

## T5 引擎选择与状态（ASIO）

- [x] `engine.rs::make_sink`：`Asio` → ASIO → WASAPI 独占 → 共享，逐级记录原因。
- [x] `publish_output_status`：`active_mode = sink.active_mode_str()`，ASIO 时 `device = driver_name`。
- [x] `output_status.rs`：新增 `device: String`，`get()` 合并 ASIO 的 `frames_written/last_error`。
- [x] 设备型门控替换 `is_device_exclusive()`：engine.rs / `handle.rs` 交叉淡化与预加载门控；
  预热仍只对 `Exclusive`（lib.rs L213、commands/player.rs L600 不动）。
- [x] `commands/player.rs` + `lib.rs`：`player_list_asio_drivers`。
- 验证：`cargo check`；共享/独占回退路径单测不受影响。

## T6 DSD 解析与 DoP 打包

- [x] 新建 `src-tauri/src/player/dsd.rs`：`DsdInfo`、`probe`（DSF/DFF）、`DsdReader`（open/seek_ms/
  next_blocks/duration_ms）、DoP 打包纯函数、`DopRing`。
- [x] `src-tauri/src/player/mod.rs`：`pub mod dsd;`。
- 验证：`cargo test --lib dsd`（合成头、位反转、marker 交替/位置、seek 块对齐、DST→None）。

## T7 独占端 DoP

- [x] `exclusive_sink.rs`：`open_dop`、`start_dop`、DoP 槽与渲染分支
  （24-bit 直写 / 32-bit 左对齐扩展），DoP 路径跳过音量与淡化。
- 验证：`cargo check`；Render 逻辑的字节打包单测（纯函数）。

## T8 ASIO DoP

- [x] `asio.rs`：`dop_capable`（Int24LSB / Int32LSB）、`start_dop`、回调 DoP 分支
  （`try_pop_frame` 失败写静音）。
- 验证：`cargo check`。

## T9 引擎 DoP 播放路径

- [x] `mod.rs::PlayerConfig` 增加 `dsd_mode: DsdMode`（默认 `Pcm`），更新单测字面量。
- [x] `engine.rs`：`try_start_dop` 前置分支 + `Playback.dop` 字段；`seek()` 对 `dop` 走
  `restart_dop`（复用已打开设备）；DoP 状态发布（`dsd_rate`、`dop`、bit-perfect 说明）。
- [x] `OutputStatus` 增加 `dsd_rate/dop`；命令 `player_get_dsd_mode/player_set_dsd_mode` 并注册。
- [x] `src/services/player.ts`：类型与命令封装。
- 验证：`cargo check` + `npm run typecheck`。

## T10 实验室 UI 与 i18n

- [x] `src/views/LabView.vue`：三段输出模式（ASIO 无驱动时禁用）+ 状态行（驱动名/DoP/回退原因）
  + DSD DoP 开关。
- [x] `public/locales/zh-CN.json`、`public/locales/en.json`：新增 `settings.*` 键（两语言同步）。
- 验证：`npm run typecheck`；浏览器 `npm run dev` 目视检查（后端命令仅在 Tauri 生效）。

## T11 回归与交付说明

- [x] `cargo check`、`cargo test --lib`（独立 `CARGO_TARGET_DIR`，避免与 dev 进程争锁）。
- [x] `npm run typecheck`。
- [x] 输出验收说明：本机无 ASIO 驱动/DSD 文件 → 明确列出需用户在真机验证的项目。
- [x] 不提交 git。
