# 开源化就绪：LICENSE + 公开路线图 + 崩溃/性能诊断页

> 用户需求：`加 LICENSE（GPL‑3 或 MIT）+ 公开路线图 + 崩溃/性能基准页`
> 已确认：许可证选择 **GPL-3.0-only**（用户通过选项确认）。
> 目标版本：2.0.6 之后的一个补丁版本（不擅自改版本号）。
> 约束：不提交 git；不伪造任何基准数据；Web 预览（非 Tauri）不得假装有真实数据。

## 1. 现状（已核实）

| 项 | 现状 |
|---|---|
| 许可证 | `package.json` 与 `src-tauri/Cargo.toml` 均为 `ISC`；根目录无 `LICENSE`；`README.md` §许可写「ISC（与旧版一致）」 |
| 文档 | `docs/ROADMAP.md` 为**内部**里程碑台账（引用 `PROJECT-STATUS.md`）；仓库根目录**没有** `ROADMAP.md`，但 `README.md` 的文档索引链接 `./ROADMAP.md`、`./ARCHITECTURE.md` 是坏链 |
| 诊断数据 | 后端已有 `player_diagnostics`（`src-tauri/src/commands/diagnostics.rs`），返回解码 / DSP / 输出 / 曲库 / 实时性能档位；前端已有 `src/features/diagnostics.ts`、`src/services/diagnostics.ts`（导出 txt）与 `SignalChainPanel` 里的弹层入口 |
| 崩溃信息 | `src-tauri/src/library/db.rs` 已有 `.run` 运行标记 + `.bak` 好状态快照 + 崩溃回退逻辑，但**未对外暴露**「上次是否异常退出 / 是否发生回退」 |
| 日志 | `src-tauri/src/paths.rs`：`log_dir()` = 应用缓存目录下 `TPlayer/`，仅写 `decode.log`；无读取 / 打开目录的命令 |
| 设置页 | `src/views/SettingsView.vue` 单文件 2770 行，页签由 `TAB_GROUPS` 驱动；`settings/:tab` 可直达；`tools` 受 `CONVERTER_UI_ENABLED` 控制 |

## 2. 交付物

### 2.1 LICENSE（GPL-3.0-only）

1. 新增 `/LICENSE`：**GNU GPL v3 官方全文**（从 `https://www.gnu.org/licenses/gpl-3.0.txt` 获取原始文本，禁止手写/删节）。
2. `package.json`：`"license": "ISC"` → `"license": "GPL-3.0-only"`。
3. `src-tauri/Cargo.toml`：`license = "ISC"` → `license = "GPL-3.0-only"`。
4. `README.md`：
   - 「## 许可」改为 GPL-3.0-only，链接 `./LICENSE`，一句话说明 copyleft 义务；
   - 顶部标题下方加一行许可徽章（纯 Markdown 文本，不引外部图片服务）。

> 注：`THIRD_PARTY_NOTICES` / `DENY.toml` / 依赖清单不改（只声明本项目自身许可）。第三方依赖仍各自遵循其原许可，需在 README 许可段一句话说明。

### 2.2 公开路线图

1. 新增根目录 `ROADMAP.md`（**公开对外版本**，不引用内部 `PROJECT-STATUS.md`）：
   - 状态图例（已完成 / 进行中 / 计划中 / 评估中）；
   - 「已发布」（2.0.x 能力概览：本地曲库、DSD/SACD/CUE、逐行歌词、独占输出、ASIO、DSD DoP 等）；
   - 「下一个版本」：ASIO 输出 + DSD DoP（本次已完成，待随版本发布）、诊断页；
   - 「近期」：SMTC 封面、在线能力收敛到单一受控出口、崩溃日志自助导出；
   - 「中期 / 长期」：跨设备播放接力（已有技术方案）、Linux/macOS 体验补齐、皮肤与插件生态；
   - 「如何参与」：Issue / PR 约定、许可说明；
   - 明确「路线图不构成发布承诺，按实际进度更新」。
2. `docs/ROADMAP.md` 顶部加一行指向根 `ROADMAP.md`（公开版），保持其内部台账定位。
3. `README.md`：
   - 「文档索引」修正为 `docs/ARCHITECTURE.md`、`docs/DESIGN.md`、`ROADMAP.md`（公开路线图）；
   - 目录速览中的 `ARCHITECTURE.md / ROADMAP.md` 行同步修正。

### 2.3 崩溃 / 性能基准页（设置 → 高级 → 诊断）

新增页签 `diagnostics`（标题「诊断与基准」，`/settings/diagnostics` 可直达），桌面与 Android 均可见。

页面分两卡：

**A. 崩溃与恢复（真实状态）**
- 上次是否正常退出（`crashedLastRun`）、是否触发过曲库回退（`libraryRestored`）；
- 日志目录绝对路径；
- 日志文件列表（名称 / 大小 / 修改时间，来自 `log_dir()` 真实枚举）；
- 最近日志预览（`decode.log` 末尾 ≤16 KB；无文件时显示「暂无日志」）；
- 按钮：`打开日志目录`（仅桌面；Android 隐藏）、`刷新`、`导出诊断报告`（复用 `exportDiagnostics`）。

**B. 实时性能基准（真实引擎计数）**
- 档位（critical/low/medium/high + 中文标签）、累计饥饿次数、距上次饥饿毫秒、窗口最大回调间隔（µs）、最低环形水位（样本）、已学习降级规则数；
- 说明文字：饥饿判定阈值 12 ms / 档位如何得出（对应 `player/performance.rs` 的真实实现）；
- 按钮：`重置统计`（后端 `performance::reset()`）、`刷新`；
- 页签打开期间每 5 s 自动刷新一次，离开即停止（`onMounted` / `onUnmounted` 清理定时器）。
- 非 Tauri（Web 预览）显示空态说明，不展示任何假数字。

#### 2.3.1 后端改动

`src-tauri/src/library/db.rs`
- 新增进程级静态：`LAST_RUN_UNCLEAN: AtomicBool`、`LAST_RUN_RESTORED: AtomicBool`；
- `pub fn open()`：打开前读取 `.run` 标记是否存在 → 写入 `LAST_RUN_UNCLEAN`；
- `recover_from_backup_if_needed()` 改为返回 `bool`（是否真正执行了还原），`open()` 写入 `LAST_RUN_RESTORED`；
- 新增只读 `pub fn last_run_unclean() -> bool`、`pub fn last_run_restored() -> bool`；
- 单元测试：标记存在 → unclean=true；干净退出路径（`mark_clean` 后重开）→ false。

`src-tauri/src/commands/diagnostics.rs`（沿用现有模块，不新建命令文件）
- 新增类型：
  - `LogFileInfo { name, size_bytes, modified_ms }`
  - `HealthReport { log_dir, files: Vec<LogFileInfo>, crashed_last_run, library_restored }`
- 新增命令：
  - `diagnostics_health() -> HealthReport`：枚举 `paths::log_dir()` 下 `*.log`，按修改时间倒序，最多 20 个；
  - `diagnostics_read_log(name: String, max_bytes: Option<u32>) -> String`：**安全校验**——仅允许 `log_dir` 下的 `[A-Za-z0-9._-]+.log`，拒绝路径分隔符 / `..` / 其他扩展名；只读文件末尾（默认 16 KB，上限 64 KB），非 UTF-8 用 lossy 解码；
  - `diagnostics_open_log_dir() -> ()`：桌面复用 `crate::tools::open_directory(paths::log_dir())`；Android 返回明确错误（`当前平台不支持打开目录`）；
  - `diagnostics_reset_perf() -> ()`：调用 `performance::reset()`。
- 单元测试：`sanitize_log_name` 拒绝 `../x.log`、`a/b.log`、`x.txt`，接受 `decode.log`；尾部读取按字节上限截断。

`src-tauri/src/lib.rs`
- 在 `generate_handler!` 中 `commands::diagnostics::*` 已有 `player_diagnostics` 的位置补注册 4 个新命令。

#### 2.3.2 前端改动

`src/features/diagnostics.ts`
- 新增 `LogFileInfo`、`HealthReport` 接口；
- 新增 `refreshHealth()`（`callCommand<HealthReport>('diagnostics_health')`）、`readLog(name, maxBytes?)`、`resetPerf()`、`openLogDir()`，均遵守 `isTauriRuntime()` 降级约定。

`src/services/diagnostics.ts`
- `formatDiagnostics()` 补一行 `lastStarvationAgoMs`（字段已存在但未导出）。

`src/views/DiagnosticsView.vue`（新增，约 200 行）
- 接收/自带 `useDiagnosticsState()`；两卡片布局复用 `SettingsView.vue` 的 `setting-card / setting-row / panel__actions` 既有样式类；
- 挂载即拉取 `refreshHealth()` + `refreshDiagnostics()`；5 s 定时刷新仅在 `document.visibilityState === 'visible'` 时执行；
- 卸载清理定时器；
- 所有文案走 `t('diagnostics.*')`。

`src/views/SettingsView.vue`
- `SettingsTab` 联合类型加 `'diagnostics'`；
- `TAB_GROUPS` 的 `advanced` 分组在 `lab` 之后加 `{ key: 'diagnostics', labelKey: 'settings.diagnostics', icon: 'activity' }`；
- 内容区在 `lab` 分支后加 `<div v-else-if="activeTab === 'diagnostics'" class="panel"><DiagnosticsView /></div>`；
- 顶部注释中的 tab 取值列表与 `src/router/index.ts` 第 175 行注释同步加 `diagnostics`。

`src/components/common/icons.ts`
- 新增 `'activity'` 图标：`g('<path d="M22 12h-4l-3 9L9 3l-3 9H2"/>')`。

`public/locales/zh-CN.json` / `public/locales/en.json`
- `settings.diagnostics`：`诊断与基准` / `Diagnostics`
- 新增顶层 `diagnostics` 命名空间：标题、说明、崩溃卡（正常退出 / 上次异常退出 / 已回退曲库 / 日志目录 / 文件列表表头 / 暂无日志 / 打开目录 / 刷新 / 导出报告 / 仅桌面可用）、性能卡（各项指标名、重置、说明）、Web 空态。

## 3. 不做的事

- 不引入任何崩溃上报 / 遥测 SDK，不上传用户数据（与项目隐私硬约束一致）；
- 不改 `docs/PROJECT-STATUS.md`、不改版本号、不改发布脚本；
- 不做网站（`website/`）页面改造，本次「公开」以仓库内文档为准；
- 不提交 git。

## 4. 验证

1. `npm run typecheck`（前端类型 + `.vue` 模板）。
2. `src-tauri` 下：`$env:CARGO_TARGET_DIR="target-check-tmp"; cargo check --message-format short`（避免与后台 `tauri dev` 的 `target/` 锁冲突）。
3. `src-tauri` 下：`$env:CARGO_TARGET_DIR="target-check-tmp"; cargo test --lib diagnostics` 与 `cargo test --lib db::`（新增用例）。
4. 手工核对：`grep -rn "ISC" package.json src-tauri/Cargo.toml README.md` 无残留；`README.md` 文档索引链接目标均存在。
5. （可选）启动应用进入 设置 → 诊断，确认两卡数据与日志预览来自真实文件；Web 预览显示空态。

## 5. 风险与回滚

- `db.rs` 改动只增加只读观测静态，不改变恢复行为；回滚仅删静态与 getter。
- `diagnostics_read_log` 是唯一新增的文件读取入口，必须保留白名单校验，禁止拼接未校验路径。
- 新增页签若在 `TAB_GROUPS` 中遗漏，`/settings/diagnostics` 会被 `isSettingsTab` 判为非法并回落默认页；实现后需验证直达路由。
