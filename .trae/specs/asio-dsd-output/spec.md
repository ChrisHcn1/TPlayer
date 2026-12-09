# P0：ASIO 输出 + DSD（DoP）支持

## 1. 背景与现状（已核对代码）

- 输出抽象：`src-tauri/src/player/exclusive_sink.rs` 的 `OutputSink` 只有两种形态：
  `Shared(rodio::Sink)` 与 `Exclusive(Arc<ExclusiveSink>)`。
- 输出模式：`src-tauri/src/player/output_mode.rs` 的 `OutputMode` 只有 `Shared` / `Exclusive`，
  持久化在 `player_config.json`（`src-tauri/src/player/mod.rs::PlayerConfig`）。
- Windows 独占实现：`wasapi_exclusive.rs` + `wasapi_format.rs` + `wasapi_device.rs`；
  数据路径为「Source 链 → 泵线程（重采样/音量，i16）→ `DecodedRing` → 渲染线程 → WASAPI」。
- 选择入口：`engine.rs::make_sink`（约 L1553）→ `ExclusiveSink::open(track_rate)`，失败回退共享并写
  `output_status`（约 L1573）。启动预热只服务 WASAPI 独占（`lib.rs` L213 / `commands/player.rs` L600）。
- 全仓库无 ASIO 代码；本机 `HKLM\SOFTWARE\ASIO` 为空、也没有 ASIO SDK。
  `asio-sys 0.2.1` 的 `build.rs` 在未设置 `CPAL_ASIO_DIR` 时直接跳过，**不具备开箱可构建性**，
  因此不能通过 cpal 的 `asio` feature 引入。
- DSD 现状：`.dsf/.dff` 在 `FFMPEG_EXT` 内（`engine.rs` L104），由 `FfmpegSource` 统一解码为
  44.1 kHz PCM（`ffmpeg_decoder.rs` L218-245，含 `DSD_LOWPASS_HZ`）；SACD ISO 先导出临时 DSF 再同样转 PCM。
  当前没有原生 DSD 直通 / DoP，也没有任何 DSD 输出标识。

## 2. 目标

1. Windows 新增真正的 ASIO 输出后端（不依赖 ASIO SDK / 不引入构建期网络下载），
   在实验室可选 `shared` / `exclusive` / `asio`，并显示实际生效驱动、采样率、位深。
2. ASIO 不可用（无 64 位驱动、初始化失败、驱动不支持）时**诚实回退** WASAPI 独占 → 共享，
   状态页给出可读原因，不出现「显示 ASIO 已生效但没有声音」。
3. 新增 DSD 原生输出（DoP）：`.dsf/.dff` 直接读取 1-bit 流，打包为 176.4/352.8/… kHz 24-bit DoP，
   经 WASAPI 独占或 ASIO 输出；无法 DoP 时回退现有 PCM 解码，并在状态中明确标注。
4. 所有新能力默认关闭 / 默认行为不变（`OutputMode` 默认 `shared`，`DsdMode` 默认 `Pcm`）。

## 3. 非目标

- 不做 ASIO 驱动控制面板（Control Panel）与多驱动手动选择（v1 使用第一个可加载的 64 位驱动，
  列表中展示全部驱动；多驱动选择留待后续）。
- 不支持多声道 DSD DoP（仅 2 声道）、不支持 DST 压缩的 DFF、不改动 SACD ISO 的 DoP（保持 PCM）。
- 不改动非 Windows 平台：`OutputMode::Asio` 在其它平台一律回退共享并说明原因。
- 不改动 CUE / SACD 分轨 / 转换器等既有功能；不做 git 提交。

## 4. 设计

### 4.1 输出模式（`output_mode.rs`）

- `OutputMode` 增加 `Asio`（serde `"asio"`）。
- `as_str()` → `"asio"`；`parse("asio")` → `Asio`；其余未知值仍回落 `Shared`。
- 新增 `pub fn is_asio(&self) -> bool`。
- 新增 `pub fn is_device_exclusive(&self) -> bool`（`Exclusive | Asio`）：
  语义是「同一时刻独占一个输出端，不能交叉淡化 / 不能预加载」，供引擎替换现有
  `output_mode.is_exclusive()` 的设备型判断（**保留** `is_exclusive()` 原语义给预热/持久化）。
- 单测：serde 往返、`parse("asio")`、`is_device_exclusive()`、默认值仍为 `Shared`。

### 4.2 新模块 `src-tauri/src/player/asio.rs`（`#[cfg(windows)]`，非 Windows 提供空实现）

不引入任何新依赖；仅使用已启用的 `windows` crate + `ole32` 原始 `CoCreateInstance`。

**驱动枚举**
- 读取注册表 `HKLM\SOFTWARE\ASIO`（`KEY_READ | KEY_WOW64_64KEY`）与
  `KEY_READ | KEY_WOW64_32KEY`（32 位驱动标记为不可加载）。
- 每个子键：键名 = 驱动名，值 `CLSID`（REG_SZ `{...}`）→ `CLSIDFromString`。
- `pub struct AsioDriverInfo { name: String, clsid: String, bits: u32, loadable: bool }`；
  `pub fn list_drivers() -> Vec<AsioDriverInfo>`（任何注册表异常返回空 Vec，不 panic）。
- Cargo：为 `windows` 增加 feature `Win32_System_Registry`。

**IASIO 原始接口**（`#[repr(C)]` 函数指针表，顺序按 ASIO 2.3 SDK，稳定）：
`QueryInterface, AddRef, Release, init, getDriverName, getDriverVersion, getErrorMessage, start, stop,
getChannels, getLatencies, getBufferSize, canSampleRate, getSampleRate, setSampleRate, getClockSources,
setClockSource, getSamplePosition, getChannelInfo, createBuffers, disposeBuffers, controlPanel, future, outputReady`。
- 调用约定 `extern "system"`；`ASIOBool/ASIOError = i32`，`ASIOSampleRate = f64`。
- 结构体：`AsioBufferInfo { is_input: i32, channel_num: i32, buffers: [*mut c_void; 2] }`、
  `AsioChannelInfo { channel, is_input, is_active, channel_group, sample_type: i32, name: [c_char;32] }`、
  `AsioCallbacks { buffer_switch, sample_rate_did_change, asio_message, buffer_switch_time_info }`。
- 采样类型仅支持 LSB：`Int16LSB=16, Int24LSB=17, Int32LSB=18, Float32LSB=19, Float64LSB=20`；
  MSB 类型返回明确错误（Windows 驱动几乎不使用）。
- 加载：`CoInitializeEx(STA)` → `CoCreateInstance(clsid, null, CLSCTX_INPROC_SERVER, riid=clsid)` →
  `init(NULL)` 必须返回 true，否则报错并释放。
- 控制流全部在**同一条控制线程**内完成（init/createBuffers/start/stop/dispose/release/CoUninitialize），
  回调只读取共享状态，绝不 panic（回调内的所有分支都返回值，不 `unwrap`）。

**`AsioSink`（与 `ExclusiveSink` 同形的播放端）**
- 字段：`shared`（音量/暂停/停止/finished 原子量）、`format: SampleFormat`、`buffer_frames`、
  `ring_slot: Arc<Mutex<Option<Arc<DecodedRing>>>>`、`dop_slot: Arc<Mutex<Option<Arc<DopRing>>>>`、
  `pump/render(控制线程) JoinHandle`、`driver_name: String`、`sample_type: i32`。
- `open(requested_rate: u32) -> Result<Self, String>`：
  选第一个 `loadable` 驱动；`getChannels` 输出 ≥ 2；`getBufferSize` 取 preferred（clamp 64..=4096）；
  采样率：`canSampleRate(requested)==0` 时 `setSampleRate`，否则沿用 `getSampleRate()`（由泵重采样）；
  `getChannelInfo(输出 0)` 得到 `sample_type`，按 Int16LSB 优先，不支持时尝试 Int32LSB/Float32LSB；
  `createBuffers(2 输出, buffer_size, ASIOCallbacks)`；记录两通道两个 buffer 指针后 `start()`。
  成功回执实际 `SampleFormat { sample_rate, channels: 2, bits }`。
- 回调 `buffer_switch(index, _direct)`：从 `ACTIVE: AtomicPtr<AsioShared>` 取共享状态；
  `paused` / 无环 → 写静音；有 `DopRing` → 写 DoP 帧；否则从 `DecodedRing` 弹出 i16 并按
  `sample_type` 写入（16：i16；24：`i16 << 8` 3 字节；32：`i16 << 16`；float：`/32768.0`）。
  环形空且已完成 → `finished = true`。`buffer_switch_time_info` 复用同一填充逻辑；
  `asio_message`：`kAsioSelectorSupported` 返回 1（EngineVersion/Reset/BufferSize/Resync/Latencies/TimeInfo），
  `kAsioEngineVersion` 返回 2，`kAsioSupportsTimeInfo` 返回 1，其余 0。
- 生命周期：`stop()` → 置停止位 → 控制线程 `stop() → ACTIVE=null → disposeBuffers() → Release()`；
  回调中 `try_lock` 失败按静音处理，不阻塞驱动线程。
- `append / request_seamless_swap / set_volume / set_paused / clear / empty / is_alive / format /
  driver_name`：逻辑与 `ExclusiveSink` 一致（泵线程 `StereoResampler` + 4096 样本批 + 音量），
  无缝换源同样通过环形原子替换实现。
- 诊断：`frames_written()`（复用 `exclusive_sink` 的全局计数器或本模块独立原子量）、
  `last_error()` 供 `output_status::get()` 合并展示。

### 4.3 `OutputSink` 扩展（`exclusive_sink.rs`）

- `SinkKind` 增加 `Asio(Arc<AsioSink>)`（`#[cfg(windows)]`）。
- `is_exclusive()` 语义调整为「设备级独占」（`Exclusive | Asio` 为 true），
  新增 `is_asio()`；新增 `active_mode_str() -> &'static str`（`shared`/`exclusive`/`asio`）。
- `exclusive_format()`：ASIO 同样返回 `Some(format)`。
- 所有方法（append/set_volume/pause/play/stop/clear/empty/try_seek）补 ASIO 分支。
- 新增 `start_dop(path, info, start_ms)` / `restart_dop(...)`（见 4.5），仅 `Exclusive | Asio` 支持，
  共享端返回 `Err`。

### 4.4 新模块 `src-tauri/src/player/dsd.rs`（全平台纯 Rust）

- `pub struct DsdInfo { kind: Dsf|Dff, dsd_rate: u32, channels: u16, block_size: u32,
  data_offset: u64, data_len: u64, msb_first: bool }`。
- `pub fn probe(path: &Path) -> Option<DsdInfo>`：
  - DSF：校验 `DSD ` / `fmt ` / `data` chunk（LE），读取采样频率、声道数、每声道块大小（默认 4096）。
  - DFF：校验 `FRM8`+`DSD `，遍历 chunk（BE 长度），解析 `PROP/SND /FS  /CHNL/CMPR`；
    `CMPR` 非 `DSD `（即 DST）→ 返回 None（保持 PCM）。
- `pub struct DsdReader`：`open(path) -> io::Result<Self>`、`duration_ms()`、
  `seek_ms(ms)`（按块对齐）、`next_blocks(&mut self, buf: &mut Vec<u8>) -> io::Result<bool>`：
  每次返回一个「每声道 block_size 字节」的交织块组；文件尾不足块时补 0x00 并标记结束。
- DoP 打包（纯函数，可单测）：
  - 输入：交织块组 + `msb_first`；输出：6 字节/帧 `[b1_ch0, b0_ch0, marker, b1_ch1, b0_ch1, marker]`。
  - 每帧携带每声道 16 个 DSD bit（2 字节）；32-bit 容器中 marker 位于 bit31-24。
  - DSF（LSB-first）逐字节位反转后再打包；DFF（MSB-first）直接打包。
  - marker 每帧交替 `0x05` / `0xFA`，左右声道同帧使用相同 marker。
- `pub struct DopRing`：字节环形（`Mutex<VecDeque<u8>> + Condvar`，容量按帧数），
  `push_frames(&[u8])`（满则等待）、`pop_frame() -> Option<[u8;6]>`、`try_pop_frame()`（ASIO 回调用）、
  `set_done()/abort()/is_finished()`。
- 单测：合成 DSF/DFF 头解析；位反转；marker 交替与位置（每 3 字节第 3 个字节为 marker）；
  块边界 seek；DST 返回 None。

### 4.5 DSD 播放路径

**`ExclusiveSink`**
- `open_dop(requested_rate) -> Result<Self, String>`：位深**只用 24 或 32**（失败再换另一个），
  其余同 `open`；记录 `dop_capable = bits ∈ {24,32}`。
- `start_dop(path, info, start_ms)`：创建 `DopRing`，起 DoP 泵线程（`DsdReader` + 打包 + 背压），
  原子替换 `dop_slot` 并清空 `ring_slot`；渲染线程优先消费 `dop_slot`：
  24-bit 直接写 6 字节帧；32-bit 每声道写 4 字节 `[0, b1, b0, marker]`（左对齐）。
  DoP 路径**不做**音量、淡变、交叉淡化。
- `restart_dop(...)`：中止旧 `DopRing`，按新偏移重建，设备不重开。

**`AsioSink`**
- 仅当 `sample_type ∈ {Int24LSB, Int32LSB}` 时 `dop_capable = true`，回调按同样规则写 DoP 帧；
  其它类型 DoP 打开失败并回退 PCM。

**引擎（`engine.rs`）**
- `make_sink(track_rate)`：
  - `OutputMode::Asio`：`AsioSink::open` → 失败记录原因并尝试 `ExclusiveSink::open` → 仍失败回退共享。
  - `OutputMode::Exclusive`：保持现状（ASIO 预热槽不参与）。
- 新增 `fn try_start_dop(&mut self, path, start_ms, gain_scale) -> Option<AppResult<()>>`，
  在 `play()` 创建普通 sink **之前**调用，仅当全部条件满足才接管：
  1. `self.dsd_mode == DsdMode::Dop`；
  2. 扩展名 `.dsf/.dff` 且 `dsd::probe` 成功、`channels == 2`、`data_len > 0`；
  3. `output_mode.is_device_exclusive()`（Exclusive 或 Asio）；
  4. `(self.rate - 1.0).abs() < EPS`、`!self.muted`、`(self.volume - 1.0).abs() < 1e-6`、
     `(gain_scale - 1.0).abs() < 1e-6`；
  5. `!dsp_eq_active && !dsp_crossfeed_active`；
     **实现修订**：限制器默认开启且属于保护性处理，DoP 路径直接绕过限制器（不阻断 DoP），
     因为 DoP 是 1-bit 位流无法做任何采样级处理；EQ / 交叉馈送会改变听感，仍然阻断；
  6. 非 SACD 虚拟轨（`sacd_track_index.is_none()`）。
  满足则：按 `target_rate = dsd_rate / 16` 打开 DoP sink（Exclusive → `open_dop` / Asio → `open`），
  `start_dop(path, info, start_ms)`，`fade_gain = 1.0`，写 DSD 状态快照，构造 `Playback { dop: true, ... }`。
  失败：记录原因到状态（`DSD → PCM 转码：<原因>`），返回 `None` 继续原 PCM 分支。
- `make_sink` 的普通分支与 `append_gain` 判断：`sink.is_exclusive()` 已包含 ASIO（4.3），无需再改。
- `preload` / 交叉淡化 / 复用设备的门控：把 `self.output_mode.is_exclusive()` 替换为
  `is_device_exclusive()`（engine.rs L1723、L1970、L2206、L2300 及 `handle.rs` L1455）。
- `Playback` 增加 `dop: bool`（默认 false）；`seek()` 中若 `p.dop` → 调
  `p.sink.restart_dop(current_path, position_ms)` 并保留暂停态，不走无缝换源 / 不重开设备。
- `publish_output_status`：`active_mode = sink.active_mode_str()`；DoP 播放时
  `bits_per_sample = 24/32`、`sample_rate = dsd_rate/16`、`bit_perfect = true`、`reason` 说明
  「DSD64 → DoP 176.4 kHz」；重采样到设备原生率时不得宣称 bit-perfect。
- **禁止**在 DoP 生效时套用 `LoudnessGain` / EQ / 淡变（DoP 是位流，任何 DSP 都会破坏标记）。

### 4.6 配置、状态与命令

- `PlayerConfig` 增加 `dsd_mode: DsdMode`（`mod.rs`，默认 `Pcm`，`serde(default)`）；
  更新现有单测的构造字面量。
- `DsdMode` 定义在 `mod.rs` 或 `dsd.rs`：`Pcm` / `Dop`（serde camelCase `"pcm"` / `"dop"`）。
- `OutputStatus` 增加：`device: String`（ASIO 驱动名或 WASAPI 端点名，未知为空）、
  `dsd_rate: u32`（原始 DSD 率，0 表示 PCM）、`dop: bool`。
  `output_status::get()` 在 `active_mode == "asio"` 时合并 ASIO 的帧数/错误。
- 命令（`commands/player.rs` + `lib.rs` 注册）：
  - `player_list_asio_drivers() -> Vec<AsioDriverInfo>`（非 Windows 返回空）。
  - `player_get_dsd_mode() -> DsdMode`、`player_set_dsd_mode(dsd_mode) -> DsdMode`（落盘 + 广播
    `player://output-mode-changed` 同款事件可复用；切换后按当前曲目重载）。
- 前端 `src/services/player.ts`：`OutputMode` 联合类型加 `'asio'`；`OutputStatus` 增加
  `device/dsdRate/dop`；新增 `listAsioDrivers/getDsdMode/setDsdMode`。

### 4.7 前端（`src/views/LabView.vue` + i18n）

- 输出模式由布尔开关改为三段选择：`共享` / `WASAPI 独占` / `ASIO`（仅 Windows 显示 ASIO 项）；
  ASIO 项在无驱动时禁用并显示「未检测到 64 位 ASIO 驱动」。
- 状态行在现有「采样率/位深/声道 · Bit-Perfect · 帧数」基础上追加：
  - ASIO 生效时显示驱动名；
  - DoP 生效时显示 `DSD64 → DoP 176.4 kHz`；PCM 回退时显示原因。
- 新增 DSD 开关：`DSD 原生输出 (DoP)`，说明「仅 .dsf/.dff，立体声，需独占/ASIO 且无 DSP」。
- i18n：在 `public/locales/zh-CN.json` 与 `en.json` 的 `settings` 节点新增
  `outputModeShared/Exclusive/Asio/AsioUnavailable/AsioExperimental/Driver`、
  `dsdModeTitle/Desc/Dop/Pcm/DopActive/Fallback` 等键（两语言同步）。

## 5. 风险与诚实声明

- 本机无 ASIO 驱动/硬件，**ASIO 实际出声无法在本机验证**；实现按 ASIO 2.3 公开接口编写，
  并在 UI 标注「实验性」。回调跨 FFI 边界，所有分支不允许 panic。
- 无真实 DSD 文件可用于听感验收；DoP 正确性以单元测试（头解析、位序、marker、seek）保证，
  真机 DAC 锁码（显示 DSD/DoP）需用户设备验证。
- 32 位 ASIO 驱动无法被 64 位进程加载，列表中明确标注不可用，而不是静默失败。

## 6. 验证

1. `cd src-tauri; $env:CARGO_TARGET_DIR="target-check-tmp"; cargo check --message-format short`。
2. `cargo test --lib`（或在独立 target 下）覆盖：`output_mode`、`dsd`、`mod.rs` 配置、`exclusive_sink` 既有测试。
3. `npm run typecheck`（vue-tsc）通过。
4. 手工（本机可做的部分）：
   - 无 ASIO 驱动时选择 ASIO → 自动回退，状态显示原因；不崩溃。
   - 播放普通 FLAC 在 shared/exclusive 下行为与改动前一致。
   - 选择 DSD DoP 播放 PCM 文件 → 不受影响；播放 .dsf（若有）→ 状态显示 DoP 或回退原因。
5. 明确列出无法本机验证项：ASIO 真机出声、DAC DoP 锁码、ASIO 驱动兼容性矩阵。

## 7. 验收标准

- 三种输出模式可持久化并在状态页显示**实际生效**模式；ASIO 失败链路逐级回退且原因可读。
- DoP 条件不满足时 100% 回退 PCM，不出现静音/白噪/崩溃；条件满足时输出 24-bit DoP 帧。
- 不新增构建期网络/SDK 依赖；Linux/macOS/Android 编译与既有行为不变。
- 单元测试与类型检查全部通过。
