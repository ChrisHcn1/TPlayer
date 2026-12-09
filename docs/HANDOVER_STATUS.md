# TPlayerNext 工作交接状态

> **文档维护机制（必须严格执行）**
> 1. 每启动一项新工作：立即在「进行中」分类新增条目，记录初始状态与代码位置。
> 2. 每完成一项工作：立即将条目从「进行中」迁移至「已完成」，补充完成时间与验证结果。
> 3. 任何时刻本文档必须与实际工作状态一致，禁止出现状态滞后或超前。
> 4. 条目要素：工作内容描述、当前进度、关键节点说明、注意事项、相关代码模块位置。
>
> **最新：2026-12-08（播放次数续播阶段 1 数据层 #32 已交付：`track_playback_stats` 建表 + 四元组读写 + 6 纯函数单测 + 1 落库闭环测试，四项全绿（cargo test --lib 330 passed / vitest 241 passed）。阶段 2/3（shuffle/handle 接入 + 同步四元组）未开工，见「进行中」。驾驶模式 #31、同步连接 #25 同日交付）**
>
> **前次：2026-12-08（驾驶模式后台标签补全 + 功能细节 #31 已交付：`lab.feature.carUi` 显示名 6 份语言包核对完整、驾驶态不落盘、模式切换 toast、退出异常提示）**
>
> **前次：2026-12-08（X-04 分平台更新清单管道已交付，见已完成 #30：endpoint 改 latest-{{target}}.json 优先 + latest.json 回退（旧客户端不受影响）、官网同步脚本产出 latest-windows.json 并补 UTF-8 BOM、M-03 评估不开 mac/Linux 能力（Linux 需 AppImage 通道、macOS 需 darwin 清单+真机）。同日 Android 构建 exit 0：**#27/#28/#29 的全部 Kotlin 改动（MainActivity 看门狗、SafPlugin、MediaBrowserController 白名单、A-09 Media3 删除）编译验证通过**，APK 52.2 MB（减 0.6 MB）、apksigner v2 Verifies、清单确认无 Media3）**
>
> **前次：2026-12-08（全平台修复清单报告 P2 批次已交付，见已完成 #29：W-05 封面解析 singleflight 去重、W-06 播放进度 5s 定时落盘+pagehide 收口（稳定 event_id 幂等更新）、A-06 查实已按需申请、A-09 Media3 残留整套删除（用户拍板）、X-07 用户批准后清理 13 个日志/nul 文件、X-08 核验 todo!() 0 命中。验证：`cargo check` exit 0、`cargo test --lib` 323 passed/0 failed/2 ignored、`vue-tsc` 0、`vitest` 237/29 files。A-09 Kotlin/manifest/gradle 改动待下次 Android 构建验证）**
>
> **前次：2026-12-08（全平台修复清单报告 P1 批次已交付，见已完成 #28：W-02 托盘释放内存改默认关闭+说明、W-03 垃圾目录过滤下沉+启动巡检清死曲目、W-04 核验已由另一会话覆盖、L-04 垃圾剪除收进发现阶段、L-05 Wayland 会话 systemShortcuts 能力+设置页说明、A-03 Saf 目录保留/不误删/并集、A-07 浏览服务调用方白名单（用户拍板）、A-04 能力表显式无独占/DoP、A-build minSdk 对齐 28（x86_64 暂缓）、X-03 resources 迁 tauri.windows.conf.json、X-06 scope 补 /storage/**。验证：`cargo check` exit 0、`cargo test --lib` 323 passed/0 failed/2 ignored、`vue-tsc` 0、`vitest` 236/29 files。Kotlin 与 scan_linux 改动待 Android 构建 / Linux CI 编译验证）**
>
> **前次：2026-12-08（同步连接自动化与发现可靠性 #25 已交付：热点/移动共享同网段发现、接管后按对端静默 30 分钟至下次连接、启动自动回连、简化发现免手动开启。验证：`cargo check` exit 0、`cargo test --lib` 318 passed/0 failed/2 ignored、`sync::` 15 passed、`vue-tsc` exit 0。真机双机实测仍待办。另：`npm run tauri dev` 的 `MODULE_NOT_FOUND` 已通过 `npm install` 修复；白屏疑为前端运行时问题待查）**
>
> **历史：2026-12-07 12:50（Linux「切换 DSD 输出失败」已按路线 A 修复，见已完成 #18：根因是 `player_get/set_dsd_mode` 两条命令从未注册 + DoP 链路（`player/dsd.rs`/`asio.rs`）根本没在 `player/mod.rs` 声明、不参与编译；现补齐命令与 `PlayerConfig.dsd_mode` 持久化，新增 `platform_backend::dop_supported()` 能力接口与 `OutputStatus.dsdSupported`，命令一律返回**实际生效值**（不支持 DoP 时回 pcm）且绝不报错，设置页把开关禁用并说明原因、`loadOutputMode` 拆成三段独立降级，i18n 六份资源加 `settings.dsdModeUnsupported`。Linux 独占 DSD 的**真做**（路线 B：ALSA 独占 + DoP 帧填充）仍未开工，见「进行中」）**

---

## 一、已完成的工作项

### 1. 同步模块完整接入应用（sync-resume 核心工程）
- **工作内容**：将此前"写完但未集成"的多设备无网同步续播模块完整接入应用：模块声明、AppState 注入、25 个 Tauri 命令注册、存储层/播放器层接口补齐、依赖补齐。
- **完成时间**：2026-12-06
- **验证结果**：
  - `cargo check` 0 错误；
  - `cargo test --lib` 299 passed / 0 failed；
  - `npx vue-tsc --noEmit` 通过；
  - `npx vitest run` 224 passed / 27 files。
- **关键节点**：
  - 运行时门控：`config.lab.features["sync-resume"]`（LAB_ID），关闭时零网络流量、行为与历史版本一致；
  - 分层链路：UDP 发现 → 6 位 SAS 配对 → X25519/HKDF/AES-GCM 加密 TCP → 播放快照/交接窗口/续播接管；
  - 新增依赖：`base64`、`ring`、`if-addrs`，tokio 补 `macros` feature（[Cargo.toml](file:///e:/TPlayerNext/src-tauri/Cargo.toml)）；
  - 新表随 `init_schema` 创建（`CREATE TABLE IF NOT EXISTS`，不递增 SCHEMA_VERSION）。
- **注意事项**：整个 `src-tauri/src/sync/`、`commands/sync*.rs` 及前端同步文件已于 2026-12-07 随全量快照提交入库（本地 `62838a0`、Gitee `6079f10`，见第 24 条与通用注意事项第 1 条）。
- **代码模块**：
  - `src-tauri/src/sync/`（mod/peer/session/discovery/crypto/identity/protocol 共 7 文件）
  - `src-tauri/src/commands/sync.rs`、`sync_resume.rs`、`sync_resume_tests.rs`
  - `src-tauri/src/lib.rs`（L43 `pub mod sync`、L269 SyncManager 注入、L718-742 命令注册）
  - `src-tauri/src/library/{identity,history,duplicates}.rs`、`player/{context_stack,shuffle,trace}.rs`
  - 前端：`src/utils/syncResume.ts`、`src/services/sync.test.ts`、`src/views/LabView.vue`（配对/连接 UI）、`src/App.vue`（事件监听与启动恢复）

### 2. 同步续播策略与冷却系统接入
- **工作内容**：`sync-resume` 的冷却策略（自适应天数/作用域/有效收听时长）落库、计算并注入播放器；随机播放冷却延后；上下文栈切歌恢复。
- **完成时间**：2026-12-06
- **验证结果**：`sync_resume` 链路测试 34 passed（含冷却、bypass、作用域隔离、裁剪、上下文栈恢复）。
- **关键节点**：
  - 策略持久化于 `config.lab.settings["sync-resume"]`（`LabConfig.settings` 字段本轮新增）；
  - 启动时若开关已开启，前端调用 `syncResumePolicy()` 注入冷却标记（`src/App.vue` L1084-1090），否则首次进实验室页前随机播放不生效；
  - `prune_play_events` 同时清理超期的已收口与未收口（悬挂）事件。
- **注意事项**：`lab_set_feature` 切换开关后由前端 LabView 负责调用 `refresh_policy`，新增实验功能开关时勿遗漏该链路。
- **代码模块**：`commands/sync_resume.rs`、`library/history.rs`、`library/store.rs`（play_events 读写/裁剪）、`player/handle.rs`（set_cooldown_marks/context_stack）、`player/shuffle.rs`（deferred 排列）、`src/App.vue`、`src/stores/player.ts`（reportSyncResumePlay 上报）

### 3. 交接匹配与防乒乓机制
- **工作内容**：跨设备续播接管的多策略匹配、交接窗口、防来回弹窗。
- **完成时间**：2026-12-06（代码随模块接入一并编译验证）
- **验证结果**：随 `cargo test --lib` 全量通过。
- **关键节点**：
  - 匹配顺序：canonical_id 精确 → 多策略身份键 → 当前曲目元数据模糊匹配（`duplicates::similarity` 已改 `pub`）→ 按窗口顺序接管 → 全无则放弃；
  - `remote_only` 占位跨作用域传递已修复（`commands/sync.rs` apply_handoff）；
  - 防乒乓：接管后 10 分钟抑制对端同曲目提议（`HANDOFF_SUPPRESS_MS`）；启动后 120 秒窗口内才弹"是否续播"（`STARTUP_PROMPT_WINDOW_MS`），运行期间对端切歌只静默停播。
- **注意事项**：**绝不使用对端文件路径**（跨平台盘符/编码必然不同），只用 canonical_id + 展示信息。
- **代码模块**：`commands/sync.rs`（apply_handoff/best_metadata_match）、`sync/peer.rs`（L107-164 抑制与启动窗口）、`library/identity.rs`（身份键/回填）

### 4. 曲目身份与指纹存储层
- **工作内容**：`track_identity` / `track_fingerprint` 表及 `LibraryStore` 读写方法、`tracks_missing_identity` 回填查询。
- **完成时间**：2026-12-06
- **验证结果**：随 `cargo test --lib` 全量通过（建表在 init_schema，测试库同样生效）。
- **关键节点**：身份回填（`identity::spawn_backfill`）仅在 `sync-resume` 开启时触发，关闭状态零解码零写入。
- **注意事项**：`spawn_backfill` 尚无业务调用点（按需接入扫描完成后触发）；`is_network_uri` 仅识别 `smb/webdav/upnp://`，UNC `\\` 由调用方另行判断。
- **代码模块**：`library/db.rs`（L616-640 建表）、`library/store.rs`（L550-609）、`library/scan.rs`（is_network_uri）、`library/identity.rs`

### 5. typecheck 全量修复（vue-tsc 0 错误）
- **工作内容**：修复阻塞 `npm run build` 的全部前端类型错误。
- **完成时间**：2026-12-06
- **验证结果**：`npx vue-tsc --noEmit` 通过（exit 0）。
- **关键节点**：
  - Node 类型：`i18n/index.test.ts`、`utils/slashCommands.test.ts` 文件头加 `/// <reference types="node" />`（tsconfig `types` 不含 node，不能全局加）；
  - 字符串 ref 误报：4 个网格视图 `ref="sentinel"` 被 vue-tsc 3 判为未使用 → 解构后加 `void sentinel` 显式引用（**勿改成 `:ref="sentinel"`，会触发 TS2322 null 无法赋值 VNodeRef）**；
  - `lab/workspace/windowLayout.ts` 移除未使用的 `buildDesiredWindows` 导入（独立窗口模式后不再合并贴合组）。
- **代码模块**：`src/views/{Albums,Artists,CueAlbums,Playlists}View.vue`、`src/composables/useGridPaging.ts`、`src/lab/workspace/windowLayout.ts`

### 6. 打包 2.0.6 Android Release APK（含同步模块）
- **工作内容**：以生产签名打包 arm64-v8a Release APK，首次包含同步模块（sync-resume）与 Kotlin 新增文件（Media3LibraryService、桌面卡片 Widget）。
- **完成时间**：2026-12-06 22:26
- **验证结果**：
  - `apksigner verify`：Verifies，v2 签名方案，Signer `CN=TPlayer, OU=Release, O=TPlayer`（生产证书）；
  - `aapt dump badging`：`com.tplayer` / versionName `2.0.6` / versionCode `2000006` / native-code `arm64-v8a`；
  - 产物：`src-tauri/gen/android/app/build/outputs/apk/universal/release/TPlayer.apk`，52.8 MB（55,374,446 字节）；
  - 构建日志：`build-apk-20261206.log`（第一轮）、`build-apk-20261206-r2.log`（成功轮）。
- **关键节点**：
  - 第一轮失败于 Kotlin 阶段 9 处可见性/字段错误（Rust 与前端均已通过）：`MediaBrowserController.PAGE_SIZE/PAGE_SUFFIX`、`MediaSessionController.lastPlaying/webView/positionMs/durationMs` 由 private 改 `internal`（保留 `private set`）；`TPlayerWidgetProvider` 误引不存在的 `widgetPositionMs/widgetDurationMs`，改用实际字段 `positionMs/durationMs`；
  - 第二轮 Rust 增量缓存命中，Gradle 打包签名一次通过。
- **注意事项**：
  - `-SkipSiteSync` 跳过了网站发布清单同步，**正式分发前需去掉该开关重跑**（把清单写入 website/downloads）；
  - 包体积从历史 38.2MB 增至 52.8MB，主因 Media3/Widget 等新增 Kotlin 资源与同步模块，后续可关注。
- **代码模块**：`scripts/build-android.ps1`、`scripts/sync-android-sources.ps1`、`src-tauri/android/{media,widget}/`（本轮修改的 Kotlin 源）

### 7. 打包 2.0.6 Windows EXE 安装包（含同步模块）
- **工作内容**：以 `scripts/build-win.ps1 -SkipInstall -Target nsis` 打包 NSIS 安装包（首次包含 sync-resume 同步模块），并同步网站发布清单。
- **完成时间**：2026-12-07 01:29
- **验证结果**：
  - 产物：`src-tauri/target/release/bundle/nsis/TPlayer_2.0.6_x64-setup.exe`，6.63 MiB（6,948,936 字节）；
  - 构建全通过：vue-tsc + vite（466 modules）→ Rust release 编译（5m09s，仅警告无错误）→ NSIS 打包；
  - 网站清单已同步：`website/downloads/releases.json`（8 个版本）、`SHA256SUMS.txt` 已含 `33254f85…  TPlayer_2.0.6_x64-setup.exe`；
  - 构建日志：`build-win-20261207.log`。
- **关键节点**：
  - 本次 `createUpdaterArtifacts=false`，**未生成 `.sig` 升级签名**（脚本日志明示「跳过升级签名」）——若要发布自动升级，需开启 updater artifacts 重打；
  - 脚本默认行为已把 latest.json 资产清单写入 website/downloads（本次未加跳过开关，与 APK 那次不同）；
  - 安装器含旧版自动卸载 hook（`src-tauri/nsis/hooks.nsh`）。
- **注意事项**：正式分发前建议校验 `SHA256SUMS.txt` 并把 setup.exe 上传官网 `/downloads/`；产物文件名是 `TPlayer_2.0.6_x64-setup.exe`（无 `.Next` 段）。
- **代码模块**：`scripts/build-win.ps1`、`src-tauri/nsis/hooks.nsh`、`src-tauri/tauri.conf.json`（bundle 配置）

### 8. 桌面端性能优化 · 批次一（watcher 增量同步 + 前端刷新合帧）
- **工作内容**：针对「目录 watcher 批量拷入时曲库 UI 卡顿」的两处已确认热路径做优化。
  - 后端 `watch.rs::flush_batch` 删除「载入整库 `tracks()` + 逐条 lower 建全量 HashMap（长持库锁）」，改为两趟：先展开本批次目录 / 筛受支持扩展名收集候选路径，再只查这些路径 → id。配套 `store.rs` 新增 `track_ids_by_file_paths(&[String])`（分块 900 的 `COLLATE NOCASE IN` 查询，命中 `idx_tracks_file_path_nocase`，db.rs:534）。语义等价（文件复用已有 id 覆盖重命名/修改、消失则移除；目录仅补库中不存在的音频）。
  - 前端 `library.ts::refreshTracksOnly`（唯一调用方 `App.vue:1177` 的 `subscribeWatcher`）加「尾沿去抖 700ms + 单飞 + 期间补刷」，对齐既有 `scanInFlight` 范式，避免多个 `watcher://event` 反复触发全量 `tracks()` 导致 `tracks/tracksById/tracksByAlbumId/tracksByArtistName` 等派生 computed 全量重建。
- **完成时间**：2026-12-07
- **验证结果**：`cargo check`（桌面目标）exit 0；`npx vue-tsc --noEmit` 0 错误；`npx vitest run` 223/224 passed。
  - 唯一失败 `settings.test.ts`（恢复出厂设置里 `settings_clear_library_dirs` 调用顺序断言）与本次无关：该命令在 `settings.ts:64`、`lib.rs:791` 均存在，属工作树既有 WIP 漂移，非本次引入。
- **注意事项**：本批次未触碰任何 Windows 打包相关文件，符合共享盘隔离约束（见通用注意事项）。遗留优化路线见「二、进行中的工作项 · 桌面端性能优化 · 后续批次」。
- **代码模块**：`src-tauri/src/watch.rs`（flush_batch）、`src-tauri/src/library/store.rs`（track_ids_by_file_paths）、`src/stores/library.ts`（refreshTracksOnly）

### 9. Android 真机测试 APK「安装包不完整/损坏」修复（Linux debug 包）
- **工作内容**：诊断并修复上一轮 Linux 打包的 arm64 **debug 真机测试包**安装报「不完整」的问题。
- **完成时间**：2026-12-07
- **根因**：tauri 包 `android:extractNativeLibs="false"`，要求 `lib/**/*.so` 与 `resources.arsc` 必须 **STORED（不压缩）+ 页对齐** 存放，系统才能直接 mmap。此前手工 `llvm-strip` 后那步重打包用默认 `zip`（Deflate）把库全压了 → 安装器判定包不完整。（**非签名问题**：`apksigner verify` 显示 v3 一直验签通过；此前脚本因 `java` 不在 PATH 误判为无签名。）
- **修复**：`.so` + `resources.arsc` 改 STORED、其余仍 Deflate 重打包 → `zipalign -f -P 16 4`（16KB 页对齐，务必先对齐后签名）→ `apksigner` v3 重签。
- **验证结果**：全部 `.so`/`resources.arsc` = `Stored`；`zipalign -c -P 16 4` OK；`apksigner verify --verbose` Verifies（v3 true）；`unzip -t` 完整；badging `com.tplayer` / 2.0.6 / minSdk28 / target36 / arm64-v8a。
- **注意事项**：
  - 全程仅操作 `/home/chris`，未碰共享盘与 Windows 环境。
  - 本项是 **Linux debug 真机测试包**（129.4MB），与第 6 项 **Windows 正式签名 Release 包**（v2、52.8MB、`src-tauri/gen/.../universal/release/TPlayer.apk`）是两条不同产物，勿混淆。
  - 待用户真机验证；若仍装不上按序排查：同包名旧签名冲突需先 `adb uninstall com.tplayer`、MIUI/鸿蒙纯净模式风险弹窗、测试机须 64 位 ARM。
- **代码模块**：`/home/chris/tools/shrink-apk-linux.sh`（本机可复用瘦身脚本，避免再犯）、成品 `/home/chris/tools/TPlayer-arm64-test.apk`、坏包备份 `/home/chris/tools/TPlayer-arm64-test.broken-44M.apk`

### 10. 移动端 4 问题修复（驾驶退出 / 按钮变形 / 琥珀金主页挤压 / 同步发现）
- **工作内容**：修复用户真机反馈的 4 个移动端问题，覆盖前端 CSS、Rust 发现逻辑、原生 Kotlin 三层。
  1. 驾驶模式有时无法退出；2. 驾驶模式按钮变形；3. 琥珀金主题主页顶部按钮过多挤压播放列表；4. 同步无法自动发现设备、同网输入 IP 有时也连不上。
- **完成时间**：2026-12-07
- **实现（按根因逐条）**：
  - **前端 `TouchHomeAmber.vue`（问题 3）**：主页顶部多行 4 列卡片网格 → **单行横向滚动条**（`display:flex; flex-wrap:nowrap; overflow-x:auto; scroll-snap`，卡片 `flex:0 0 auto; width:80px; min-height:64px`），纵向固定占一行，不再挤压下方 `SongsView` 播放列表。
  - **前端 `TouchDrivingMode.vue`（问题 1、2）**：控制排 5 钮 + 顶部关闭/首页钮全部改为**等宽高 `min(vw,vh,cap)` 正方形**（圆不被裁成半圆），`.drive__controls` 用 `space-evenly` 且不换行；整排总宽恒 `< 100vw`；侧边距 + 安全区随视口收窄；新增 `@media (max-height:520px)` 短横屏块收紧封面/间距，保证退出按钮始终可点。
  - **Rust `sync/discovery.rs`（问题 4）**：`probe_peer` 由「发一个包 + 等 3s」改为**每 500ms 重发 announce、5s 总超时、并接受对端的 announce/ack（只要非本机）**；`start()` 增加**冷启动 3 连发 announce 突发**，不必等第一个 3s tick。
  - **原生 Kotlin `MainActivity.kt`（问题 4 根因 + 问题 1）**：新增 `WifiManager.MulticastLock`（`onCreate` 非引用计数持有、`onDestroy` 释放），Android WiFi 省电下不再丢弃局域网 UDP 广播——这是「自动发现失效」的主因；`dispatchBack` 连按由 `if(backInFlight) return` 硬丢弃改为**记录 `backQueued` 并在回调完成后补发一次**，多层浮层逐次退出。
- **验证结果**：
  - `cargo check --lib`（Linux env）exit 0（`discovery.rs` 全量类型检查通过；本机 `cargo test --lib` 因仓库 FFmpeg 是 Windows 产物无法链接，属既有限制，非本次代码问题）；
  - `npx vue-tsc --noEmit` exit 0；
  - `npx vitest run` **224/224 passed**；
  - `npm run build` exit 0（vite 打包成功）。
- **注意事项 / 遗留**：
  - Kotlin 改动本机无法编译验证，**需重跑 `build-android-linux.sh` + `shrink-apk-linux.sh` 出包并真机回归**（驾驶退出、组播锁下自动发现、手动 IP 探测）。
  - 原计划的「**IPv4 组播作为广播次级信道**」本轮**未做**（需引入 socket2 组播 join + 组播地址约定，且本机无法验证网络行为，避免过度设计）；MulticastLock + 单播重发已覆盖主要失败场景，若真机仍有个别网络发现不到再补组播信道。
  - 改动均为正常源码，不受「不影响 Windows 打包环境」约束（那条只针对 node_modules/gen 绝对路径/打包配置）。本次 `npm install --no-save` 仅新增 `node_modules/.package-lock.json`（今天时间戳），tracked `package.json`/`package-lock.json` 的 diff 是昨日既有未提交改动，非本次引入。
- **代码模块**：`src/components/touch/TouchHomeAmber.vue`、`src/components/touch/TouchDrivingMode.vue`、`src-tauri/src/sync/discovery.rs`（`probe_peer`/`start`）、`src-tauri/android/MainActivity.kt`（MulticastLock + `dispatchBack`）

### 11. CD 封面流（Cover Flow）：共享组件 + 驾驶模式 + 桌面封面播放页实验室主题
- **工作内容**：把「CD 盒 Cover Flow」封面呈现（正在播放一盒正对观众、光盘从右侧微微抽出；两侧各 2 盒斜放露**竖排书脊（曲名 + 艺术家）**；切歌整排平移 + 按距离缩放淡出）落成一个可复用组件，并同时挂到两处：
  - 驾驶模式 `TouchDrivingMode.vue`（Android / 车机，沿用上一轮实现）；
  - 桌面「封面播放页」`NowPlayingOverlay.vue`——新增实验室开关 `cd-coverflow`，开启后封面页中部出现一条可点封面流。
    起因：驾驶模式仅在 `desktopLayout=false` 的外壳挂载，本机（Linux）无法原生运行 Tauri（第三方 FFmpeg 为 Windows 构建，`cargo test --lib` 链接失败），故用桌面封面页 + `npm run dev` 浏览器预览作为可视化测试入口。
- **完成时间**：2026-12-07
- **实现要点**：
  - 组件 `src/components/player/CdCoverFlow.vue` 纯呈现：props `trackIds` / `activeIndex` / `fallbackTrackId` / `neighbors`，事件 `select(index)`；内部自取 `libraryStore.getTrack` 元数据、`loadTrackCover` 预取封面（`reactive(Map)` 镜像窗口，`size>24` 清滑出项），不碰播放逻辑，宿主各自决定切歌语义。
  - 尺寸基准 `--cd-size`（可用父级 `--cd-flow-size` 覆写）→ `--cd-gap` / `--cd-thick` 全部据此推导；倾角集中在 `--cd-tilt`，`cdStyle()` 与书脊样式共用。
  - 实验室登记：`lab/registry.ts` 新增 `cd-coverflow` 元数据 + `lab/mount.ts` 新增 `{ gate: lab-switch, host: component }`（`mount.test.ts` 校验两处 id 集合一致）；文案 `lab.feature.cdCoverflow.*` 同步 zh-CN / zh-TW / en / ja / ko + 历史残本 `src/i18n/legacy/en-US.json`（`i18n/index.test.ts` 与 `slashCommands.test.ts` 都做全量键奇偶校验）。
  - **真机渲染暴露的几何错误（已修）**：原实现两侧统一 `rotateY(-34°)` 且书脊在**左棱**折进 Z 面——投影后书脊被中心盒压住、透视下压成一条线，竖排文字完全读不出。现改为左右镜像倾斜（±58°，外侧棱转向观众）+ 书脊**反向转平**（`rotateY(calc(var(--cd-tilt) * -1))`，与盒体倾角抵消，正对观众），书脊宽度提到 `0.34 × --cd-size`（下限 30px）、字号提到 `clamp(12px, 2.2vh, 18px)`；中心盒不渲染书脊。
  - 每盒改为真正的 `<button>`（`aria-label="曲名 — 艺术家"`、`aria-current`、focus-visible 描边），键盘可达且桌面可点。
  - **尺寸与书脊排版调优（2026-12-07 追加，用户反馈「CD 再大一倍、曲名和艺术家一行、字体要看得清」）**：`--cd-size` 默认基准 `min(23vh, 40vw, 188px)` → `min(42vh, 46vw, 360px)`（约 1.9×），书脊厚 `clamp(40px, 0.26×size, 92px)`；`--cd-gap` 系数 0.6 → **0.46**（盒体加倍后若沿用 0.56，最外侧两盒的书脊会被推出视口，实测收紧后 5 盒整排 ≈ 2.8×盒宽，常规窗口内全部可见）。书脊由「曲名一列 + 艺术家一列」改为**同一列 `曲名 · 艺术家`**（`.cd__spine-line` 内 inline 流式，曲名粗白、艺术家品牌色），字号 `clamp(17px, 2.8vh, 34px)`；≤380px 窄屏仍只留曲名。宿主覆盖同步上调：桌面封面页 `--cd-flow-size: clamp(240px, 40vh, 400px)`、流带 `top:36% / height:min(58vh,540px)`（避开底部歌词坞）；驾驶模式矮窗口 `min(44vh, 240px)`、组件 `max-height:520px` 分支 `min(46vh, 260px)`。
- **验证结果**：`npx vue-tsc --noEmit` exit 0；`npx vitest run` **224/224**；`npm run build` exit 0。**已在 Linux `npm run dev`（http://localhost:3101/）浏览器预览中目检**：实验室卡片出现且可开、封面流渲染正确（中心正脸 + 光盘、两侧斜盒带书脊）、点侧盒切歌并重新居中（`远雷 → 海平面的光`，标题与 `aria-current` 同步）。尺寸/书脊调优后再次目检（中心盒 350~393px、5 盒整排）：左右书脊 `港口的风 · 林墨` / `无名灯塔 · 林墨` 单列清晰可读，最外侧盒未被推出视口，中心盒下缘不压底部歌词。
- **注意事项 / 遗留**：
  - 测试入口：设置 → 实验室 → 「CD 封面流」开启 → 播放条「放大封面」。浏览器预览用 `services/web/dataset` 的确定性 mock 曲库（封面是占位字母、无真实图），只验证几何与交互，不代表真封面观感。
  - 驾驶模式与桌面共用同一组件，本次几何修正**同样作用于 Android**，但真机 WebView 仍未回归；`--cd-tilt` / `--cd-gap` / `--cd-thick` 是唯一调优面，勿在宿主里另写覆盖（`--cd-size` 用 `--cd-flow-size` 传）。
  - 封面流按**播放队列顺序**（`context.trackIds`）展示，随机播放下"下一首"未必等于右侧邻盒；侧盒语义是"跳到该曲"。
  - 关闭实验室开关后封面页回到原样式（仅 `v-if` 少一条流带），零残留。
- **代码模块**：`src/components/player/CdCoverFlow.vue`（新增，唯一实现）；`src/components/touch/TouchDrivingMode.vue`（改为使用组件，删除本地 flow/封面/3D 样式）；`src/components/player/NowPlayingOverlay.vue`（`isFeatureEnabled('cd-coverflow')` 门控的 `.now-overlay__flow` 流带）；`src/lab/registry.ts`、`src/lab/mount.ts`；`public/locales/*.json` + `src/i18n/legacy/en-US.json`

### 12. 打包 2.0.6 Linux DEB（Ubuntu 本机原生 dpkg-deb）
- **工作内容**：按用户「打包 linux 版本」要求，在本机 Ubuntu 26.10（amd64）用仓库自带脚本产出 Debian 原生安装包，验证 Linux 端可从源码完整构建（此前只跑过浏览器预览，未做过原生链接）。
- **完成时间**：2026-12-07
- **产物**：
  - `/run/media/chris/Files/TPlayerNext/dist/linux/tplayer_2.0.6_amd64.deb`（14.8 MB，安装后 24.9 MiB / 15 个文件）
  - `/run/media/chris/Files/TPlayerNext/dist/linux/SHA256SUMS` → `db954841a40a9a58badfbae4b1bec80ba93d48d0f8b5de9185d5415f6e9d253b`
  - 包内：`/usr/bin/tplayer` + hicolor 图标 5 尺寸 + 4 个 `.desktop`（含 NoDisplay 辅助 WM_CLASS 变体）+ metainfo + MIME + man 页 + copyright/changelog；**不含** ffmpeg/ffprobe/sacd_extract 任何二进制。
- **构建配方（本机可复现，避开 CI 的 FFmpeg 源码自编译）**：
  1. 进程内解码复用仓库已有的 Linux 静态库 `build/ffmpeg-linux-dist`（7 个 `lib*.a`，x86-64，2026-11-12 产物）——`scripts/build-deb.sh` 在该目录存在且 `FFMPEG_LIB_DIR` 未显式置空时自动启用 `ffmpeg-the-third/static`。
  2. 原生编译（隔离到本机 ext4，不落共享盘）：
     `CARGO_TARGET_DIR=/home/chris/tplayer-linux-target FFMPEG_DIR=<repo>/build/ffmpeg-linux-dist LIBCLANG_PATH=/usr/lib/x86_64-linux-gnu BINDGEN_EXTRA_CLANG_ARGS="-isystem /usr/lib/gcc/x86_64-linux-gnu/15/include" cargo build --profile release --target x86_64-unknown-linux-gnu --features "tauri/custom-protocol,ffmpeg-the-third/static" --manifest-path src-tauri/Cargo.toml`
     （3m57s，产物 25 MB stripped PIE）
  3. 把二进制放到脚本查找路径 `src-tauri/target/x86_64-unknown-linux-gnu/release/tplayer-next`，再 `SKIP_FRONTEND=1 SKIP_BUILD=1 RUN_LINTIAN=0 bash scripts/build-deb.sh`（前端沿用当天 `npm run build` 的 `dist/`）。
  4. 收尾删除暂存：`src-tauri/target/x86_64-unknown-linux-gnu/`、`build/deb-stage`（已完成，共享盘仅剩 `dist/linux/` 产物）。
- **验证结果**：
  - 版本三处同步校验通过（package.json / tauri.conf.json / Cargo.toml = 2.0.6）；
  - `ldd` 无 `libav*/libsw*` → FFmpeg 静态链接成立；`file` 确认 x86-64 ELF；
  - 脚本 6 步全绿：图标安装 5 尺寸、control 字段齐全、包内条目 15 == md5sums 15、关键路径存在、解包后 md5 校验通过、包内无外部解码工具；
  - 冒烟运行：直接执行 release 二进制存活 12s 无 panic，托盘（libayatana-appindicator）加载、静态前端已内嵌（未回退 localhost devUrl）、扫描中对 mp3 走进程内探测。
- **注意事项 / 遗留**：
  - **未安装到本机** `/usr`（需 `sudo ./scripts/install-deb.sh`）；`.cargo/config.toml`、`tauri.conf.json`、`package-lock.json`、`node_modules` 一律未改，Windows 打包环境按约束保持不变。
  - 本机缺 `patchelf` / `nasm` / `lintian` / ImageMagick：本路线全不需要（nasm 仅 CI 源码自编译 FFmpeg 需要，lintian 已 `RUN_LINTIAN=0`，ImageMagick 只影响 48x48 等缺省尺寸图标插值）。若日后要走 `scripts/build-linux.sh` 的 `ffmpeg-the-third/build` 路线才需补 nasm + FFmpeg 源码。
  - 仅出 amd64；arm64 需对应架构静态库或 `CARGO_WRAPPER=cross`。
  - Linux 桌面**全流程 UI 回归（曲库扫描/播放/独占输出/同步）**未做，本次只验证可构建 + 可启动。
- **代码模块**：`scripts/build-deb.sh`、`scripts/build-linux.sh`（CI 路线）、`packaging/deb/`（control/desktop/metainfo/mime/man/maintainer scripts 模板）、`scripts/install-deb.sh`、`src-tauri/Cargo.toml`（`ffmpeg-decode` 默认特性 + `vendor/ffmpeg-sys-the-third` patch）、`build/ffmpeg-linux-dist`

### 13. 桌面端两项优化（无封面占位图 + 窗口化圆角）
- **工作内容**：用户提出「桌面端优化：没有封面的时候，采用 web 页面预览的封面；产品边缘四个角在非全屏模式下采用矩形圆角」。
- **完成时间**：2026-12-07
- **① 无封面占位图**：
  - 把原先私有在 web 预览 mock 里的确定性渐变封面抽成共享 util `src/utils/placeholderCover.ts`（`syntheticCover(seed, labelSource)`，顺手补了 SVG 文本转义，标题首字母为 `&` 不再损坏整张图），`src/services/web/library.ts` 改为引用它，预览观感零变化。
  - `src/composables/useTrackCover.ts`：`loadCover` 拆成「`requestCover` 走缓存/去重 + 无封面时补占位图」，占位图**不写进 LRU**——缓存里仍存真实的 `null`，因此 5 秒负缓存 TTL 到点后会重试，封面文件稍后落盘/在线抓取成功仍能顶替占位图（新增单测专门锁这条）。
  - seed 取法与预览一致：单曲用 `track.album || track.title`、大字取标题首字；专辑用 `albumById(id).name`；艺术家用名字。同专辑的单曲与专辑卡片因此同色系。元数据尚未就绪（取不到曲目）时仍返回 `null`，由调用方默认图标兜底。
  - 消费端无需改动：14 处 `coverUrl ?? defaultCover` 与 `MediaCard/DetailHero` 的 `v-if="coverUrl"` 分支自动改走封面图。
- **② 窗口化圆角**：
  - 状态源：`src/services/window.ts` 新增 `readWindowShape()` / `watchWindowShape()`（`isFullscreen()` 优先于 `isMaximized()`，非 Tauri 环境一律 `normal`；resize 合并 120ms 防抖，避免拖拽窗口时 IPC 风暴）；`src/composables/useWindowShape.ts` 把结果写进 `<html data-window-shape>`，首帧先乐观写 `normal`。
  - 样式：新增 `src/assets/styles/window-radius.css`（在 `main.ts` 中置于 `lab-backdrop.css` 之后），仅 `data-window-shape="normal"` 命中：body 置透明（否则 body 背景传播到 canvas，四角仍是主题色）+ 给 `.app-shell / .app-backdrop / .drag-overlay / .now-overlay / .penpot-lyrics / .penpot-queue / .modal-overlay / .palette-overlay` 统一 `border-radius: var(--radius-lg)`（12px）与 `overflow: hidden`。
  - **为什么逐层加圆角**：`position: fixed` 的表层按视口定位，不受 `.app-shell` 的 overflow 裁剪；teleport 到 body 的弹层更在 `#app` 之外——只裁外壳会四角漏白。移动端/车机与最大化/全屏都不写该属性 → 像素级零变化。
  - 权限：`src-tauri/capabilities/default.json` 增加 `core:window:allow-is-maximized` / `allow-is-fullscreen`（两个标识符均取自 `gen/schemas/desktop-schema.json`，Linux release 编译校验通过；仅新增只读权限，不动 Windows 打包配置）。
- **验证结果**：
  - `npx vue-tsc --noEmit` 0 错误；`npx vitest run` **230 passed / 28 files**（新增 `src/composables/useTrackCover.test.ts` 6 例：真封面不替换、占位确定性、专辑与单曲同色系、占位不入缓存 + TTL 后真封面顶替、艺术家占位、元数据缺失返回 null）；`npm run build` 通过；Linux release 二进制增量编译通过。
  - 浏览器预览目检：`data-window-shape="normal"`、`.app-shell`/`.now-overlay` 计算样式 `border-radius: 12px`、body 背景透明；用临时底色探针 + 像素取样确认四角（0,0)/(0,900)/(1082,0)/(1082,900) 均落在圆角外（半径与 12px 几何一致），放大层（CD 封面流）与艺术家网格观感正常。探针样式已清除。
- **注意事项 / 遗留**：
  - 本机无 `grim/gnome-screenshot/import` 等截图工具，**原生窗口的圆角与占位图尚未做真机目检**（CSS 裁剪链路与透明窗口已在底纹皮肤中长期使用，风险低）；请在 Windows/Linux 桌面跑一次：窗口化应圆角、最大化/全屏应直角、无封面曲目应显示渐变首字母图。
  - web 预览的专辑卡片仍显示灰色唱片图标：mock 数据集的专辑 id 是裸 `album-N`，与 Rust 的 `album:<专辑名>:<主艺术家>` 约定不同，属**预览保真度**问题（真实后端不受影响），本次未动。
  - 预览浏览器 profile 的 `localStorage['tplayer-next.settings']` 被写入 `libraryDirs=['/mock/music']`（此前曲库目录为空，歌曲列表整页空白），仅为让预览可看，非工程改动。
- **代码模块**：`src/utils/placeholderCover.ts`、`src/composables/useTrackCover.ts`(+`.test.ts`)、`src/services/web/library.ts`、`src/services/window.ts`、`src/composables/useWindowShape.ts`、`src/assets/styles/window-radius.css`、`src/main.ts`、`src/App.vue`、`src-tauri/capabilities/default.json`

### 14. 复打 2.0.6 Linux DEB + Android 真机测试 APK（含 #13 两项桌面优化）
- **工作内容**：用户「打包 linux、apk 文件」——把今天两项桌面优化带进两个平台的可安装包。
- **完成时间**：2026-12-07
- **产物**：
  - Linux：`dist/linux/tplayer_2.0.6_amd64.deb`（14,805,436 B，装后 24,928 KiB / 15 文件，sha256 `070882eecca18459f80dbe99146f7dd314bb21a851c0ce7fe8aa6ac12ee151a3`），**同份备份到 `dist/` 之外**：`/home/chris/tools/tplayer_2.0.6_amd64.deb`。
  - Android：`/home/chris/tools/TPlayer-arm64-test-2026-12-07.apk`（120,200,345 B ≈115 MB，sha256 `79e05db4b5af208e9086691dca310a39e0b10d75c9747723f05091c37adf5530`）；原始未瘦身包 420 MB 仍在 `src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-universal-debug.apk`。
- **验证结果**：
  - deb：`build-deb.sh` 6 步全绿，ELF x86-64 stripped PIE、`libav*` 静态链接（无运行时共享库依赖）、包内条目 15 == md5sums 15、无外部解码工具；
  - apk：`.so` 与 `resources.arsc` 全部 **Stored**、`zipalign -c -P 16` OK、`apksigner verify` v3 = true（即此前"安装包不完整"的修复路线保持不变）；
  - 构建后复跑 `npx vitest run` 230 passed / 28 files，共享 `node_modules` 的 Linux rollup 补包未被 `npm ci` 抹掉。
- **注意事项 / 坑（本次新增，务必记住）**：
  1. **`npm run build`（vite）会清空整个 `dist/`，连带删掉 `dist/linux/` 里已打好的 deb**——本次 Android 打包链路里 `tauri android build` 自动跑了一次 vite build，把早上那份 deb 抹了（也解释了上一次 deb "消失"）。故 deb 产出后**立即拷到 `dist/` 之外**，或把 deb 步骤放在最后。
  2. **只改前端 / capabilities 时 Linux 增量 `cargo build` 会整场 no-op**（tauri build script 不把 `dist/` 与 `capabilities/*.json` 列为 rerun-if-changed），产物内嵌的还是旧前端；本次靠 `touch src-tauri/src/lib.rs` 强制重编（2m59s）才把新 dist 嵌进去。
  3. 顺序：Linux（cargo → 拷二进制到 `src-tauri/target/x86_64-unknown-linux-gnu/release/` → `SKIP_FRONTEND=1 SKIP_BUILD=1 RUN_LINTIAN=0 bash scripts/build-deb.sh`）与 Android（`bash /home/chris/tools/build-android-linux.sh` → `shrink-apk-linux.sh`，**必须传绝对路径**，脚本内部会 `cd` 到临时目录）**必须串行**：两者并发会争抢 cargo 包缓存锁，且 Android 侧的 vite build 会改写 Linux 侧正要嵌入的 `dist/`。
  4. Windows 隔离：`build-android-linux.sh` 收尾已把 `gen/android/{tauri.settings.gradle,local.properties}` 还原为 Windows 原始字节（脚本自检 md5 一致）、arm64 jniLibs 的 rust `.so` 软链重指回 Windows 目标；本次另建的 `src-tauri/target/x86_64-unknown-linux-gnu/` 已删除，`tauri.conf.json` / `package-lock.json` / `.cargo/config.toml` 零改动。
  5. 本机 `/usr/bin/tplayer`（旧 2.0.6，PID 39767）仍在运行，**未安装新包**（需 `sudo ./scripts/install-deb.sh`，等用户确认）；APK 未做真机安装回归（含 #10 驾驶模式、#11 CD 封面流与本次占位封面/圆角）。
- **代码模块**：`scripts/build-deb.sh`、`scripts/install-deb.sh`、`/home/chris/tools/build-android-linux.sh`、`/home/chris/tools/shrink-apk-linux.sh`、`/home/chris/tools/tauri-android-nodll.json`、`build/ffmpeg-linux-dist`、`/home/chris/tplayer-linux-target`（本机 ext4 独立 cargo target）

### 15. 同步可用性修复（传输栈自动拉起）+ 同步弹窗可读性改造
- **工作内容**：用户「继续优化各端同步问题，并优化弹窗，同步弹出窗更易读」。分两层：
  - **可用性**：修掉「重启后同步完全不工作」的根因——此前发现循环、TCP 监听、已配对重连**只在用户进实验室点「开启发现」时才启动**，重启后两端都不广播，于是①发现不到彼此，②手填 IP 探测也收不到 ack（ack 由发现循环回应），③已配对设备永不重连；
  - **弹窗**：`sync://resume-offer` / `sync://pairing-request` 原先走 `dialogStore.confirm`（只有「标题 + 一句话」），且模态询问只在**启动后 120 秒窗口内、且只弹一次**（`startup_prompt_until = 0`），窗口外对端快照会**静默暂停本机播放却无任何出口**，用户只看到「音乐停了 / 同步没反应」。
- **完成时间**：2026-12-07
- **实现（Rust 侧）**：
  - `sync/peer.rs`：新增纯函数 `decide_offer_prompt(&OfferPromptFlags) -> OfferPrompt{Modal,Quiet,Silent}` 把原先散在 if 里的判定集中成可测决策表——抑制/回声/对端未播放 → Silent；启动窗口内且非重复 → Modal；否则（60s 冷却外）→ Quiet。新增事件 `RESUME_QUIET_EVENT = "sync://resume-quiet"`、常量 `OFFER_QUIET_COOLDOWN_MS = 60_000`、`SyncInner.last_quiet: HashMap<(pairing→(canonical,ts))>`、只读访问器 `pending_offers()`（按 `sent_at` 倒序）；
  - `commands/sync.rs`：抽出 `start_stack()`（`restore_pairings` + `start_discovery` + `start_listener`）供 `sync_discovery_start` 与新命令 `sync_autostart(app)` 共用；`sync_autostart` 仅在 `lab.is_enabled("sync-resume")` 时执行，失败只 `eprintln!`（端口占用/无可用网卡不得阻断启动）；`SyncOverviewDto` 增 `offers: Vec<ResumeOfferDto>`，由 `overview()` 填 `state.sync.pending_offers()`；
  - `commands/lab.rs`：`lab_set_feature` 命中 `sync-resume` 时——开启 → `spawn(sync_autostart(app))`；关闭 → `stop_discovery()` + `stop_listener()`（保持「关闭时零网络流量」承诺不变）；
  - `lib.rs` setup 末尾（`spawn_progress_clock` 之后）`tauri::async_runtime::spawn(commands::sync::sync_autostart(app_handle.clone()))`。
  - **刻意未做**：peer 地址落库 / schema 变更（自动拉起的发现循环会重新填 peers）；IPv4 组播次级信道（仍按 #10 的结论 parked）。
  - 本轮前已在 `src/App.vue` 启动链路里加过 `syncDiscoveryStart()`（本会话早前的未提交改动），现由 Rust 侧 autostart 取代并**删除该前端调用**——`start_discovery/start_listener` 本身幂等（已在跑直接 `Ok(())`），重复调用只是白跑一次 IPC；改由 setup 阶段拉起可覆盖「渲染层尚未初始化」的窗口。
- **实现（前端侧）**：
  - 新增 `src/stores/syncPrompt.ts`：同步弹窗唯一状态源（`offer`/`pairing`/`busy`），把接管结果的四种反馈（缺曲 warning / 命中当前曲 success / 从下一首接续 info / 失败 error）与配对确认收在一处，不再依赖通用确认框；
  - 新增 `src/components/sync/SyncPromptHost.vue`：续播弹窗＝设备名小字前缀 + 84px 封面（`useCover('album:<专辑>:<主艺术家>')`，无封面自动落 #13 的确定性渐变占位图）+ 曲名/艺术家·专辑 + 进度条 + `已播/总时长` + 对端播放模式 chip + 交接窗口剩余曲数 + 「接管后对方会自动暂停」说明；配对弹窗＝6 位码**分格大字**（tabular-nums）+「两端数字一致才确认」的防中间人说明；
  - `src/App.vue`：删掉 `formatResumePosition` 与两处 `dialogStore.confirm` 逻辑，改为 `setupSyncPrompts()` 统一注册三个事件（`resume-offer → showOffer`、`resume-quiet → notifyQuiet`（轻提示带「接管」动作，12s）、`pairing-request → showPairing`），unlisten 收进 `syncUnlisten[]` 统一在 `onUnmounted` 释放，模板 `<DialogHost />` 后挂 `<SyncPromptHost />`；
  - `src/services/lab.ts`：`SyncOverview` 增 `offers: SyncResumeOffer[]`；
  - `src/views/LabView.vue`：连接列表下方新增「可接管的播放」区块（轻提示 12s 消失后仍有常驻接管入口，点击复用同一个弹窗）；轮询条件补 `offers.length > 0`（否则关掉发现后提议永不刷新）；`onMounted` 里既有的「discoveryRunning 则恢复轮询」分支正好覆盖新的自动拉起场景；
  - i18n 六份资源（`public/locales/{zh-CN,zh-TW,en,ja,ko}.json` + `src/i18n/legacy/en-US.json`）同步改写 `sync.resume`（新增 `playingOn`/`stay`/`upcomingCount`/`exclusiveNote`，`title`/`continue` 重述）、`sync.pairing`（新增 `desc`/`codeLabel`/`verifyHint`）、新增 `sync.quiet.action` 与 `lab.syncResume.{offers,takeover}`；**删除** `sync.resume.message`/`sync.resume.skip`/`sync.pairing.message`（全仓已无引用）。
- **验证结果**：
  - `cargo check --lib --features ffmpeg-the-third/static` exit 0（9.3s，无新增警告）；
  - `cargo test --lib sync::` **15 passed / 0 failed**，含三个新决策用例：`startup_window_prompts_modally_once`、`outside_startup_window_still_offers_takeover`、`ping_pong_and_paused_peer_never_prompt`；
  - `npx vue-tsc --noEmit` exit 0；
  - `npx vitest run` **234 passed / 29 files**（新增 `src/stores/syncPrompt.test.ts` 4 例：轻提示双出口、四路反馈、busy 去重 + dismiss 通知后端、配对码原样带回）；两个 i18n 全量键奇偶校验（`i18n/index.test.ts`、`slashCommands.test.ts`）通过；
  - `npm run build` exit 0。
- **注意事项 / 遗留**：
  - 防乒乓语义**未削弱**：接管后 10 分钟抑制（`HANDOFF_SUPPRESS_MS`）、同曲目回声不弹、5 分钟模态去重（`OFFER_EMIT_DEDUP_MS`）都在决策表里，仅新增「窗口外走轻提示」这一档；改判定请同步维护 `OfferPromptFlags` 与那三个单测。
  - 弹窗样式令牌（`--color-cover-placeholder`、`--shadow-elevation-1`、`--font-size-2xl` 等）均取自 `theme.css` 既有变量，未新增令牌；Android/车机上的 `size="md"` 宽度与分格码换行**尚未真机目检**。
  - 自动拉起只依赖 `lab.features["sync-resume"]`，前端事件监听同样有 `isEnabled` 门控；关闭开关后两条循环都会停。
  - 双机真机实测（含重启后自动重连、窗口外轻提示接管）仍未做，见「三、未开始的待办 · 1」；本轮代码已随 #16 的两个安装包一起复打完毕。
- **代码模块**：`src-tauri/src/sync/peer.rs`、`src-tauri/src/commands/{sync,lab}.rs`、`src-tauri/src/lib.rs`、`src/stores/syncPrompt.ts`(+`.test.ts`)、`src/components/sync/SyncPromptHost.vue`、`src/App.vue`、`src/services/lab.ts`、`src/views/LabView.vue`、六份语言资源

### 16. 复打 2.0.6 Linux DEB + Android 真机测试 APK（含 #15 同步与弹窗改造）
- **工作内容**：用户「打包apk，linux端」——把本轮同步可用性 + 弹窗改动带进两个平台的可安装包。
- **完成时间**：2026-12-07 12:05
- **产物**（**唯一权威位置在 `dist/` 之外**，原因见注意事项 1）：
  - Linux：`/home/chris/tools/tplayer_2.0.6_amd64.deb`（14,810,894 B，装后 24,944 KiB / 15 文件，sha256 `9a03af8e6d1c80946c9d40e3a0213a5f2e631d72f98637df2b49b44e567523a7`），同份另存 `tplayer_2.0.6_amd64-2026-12-07-sync.deb`。
  - Android：`/home/chris/tools/TPlayer-arm64-test-2026-12-07-sync.apk`（120,454,297 B ≈115 MB，sha256 `12e81a036aee8f33d1cb2170ceca9426f3ad7a126555dc617ad2e5dc72f920ed`）；原始未瘦身包 421 MB 在 `src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-universal-debug.apk`。
- **构建顺序（本次实际执行，可直接复用）**：
  1. `npm run build` → 新 `dist/`（主块 `main-XZarUDnU.js`）；
  2. `touch src-tauri/src/lib.rs` 强制重编（避免 #14 记的 no-op 坑）→ Linux release 2m26s（env 同 #12 配方）；
  3. 拷二进制到 `src-tauri/target/x86_64-unknown-linux-gnu/release/tplayer-next` → `SKIP_FRONTEND=1 SKIP_BUILD=1 RUN_LINTIAN=0 bash scripts/build-deb.sh` → **立即**把 deb 拷到 `/home/chris/tools`；
  4. `bash /home/chris/tools/build-android-linux.sh`（≈8 min）→ `bash /home/chris/tools/shrink-apk-linux.sh <绝对路径 in.apk> <绝对路径 out.apk>`。
- **验证结果**：
  - deb：`build-deb.sh` 6 步全绿；ELF x86-64 stripped PIE、`libav*` 静态链接、包内 15 条目 == md5sums 15、无外部解码工具；**内嵌本轮前端已实证**——二进制里能 grep 到本次 dist 的 `main-XZarUDnU.js` 资源名与 Rust 新事件串 `sync://resume-quiet`；
  - apk：`lib/**/*.so` 与 `resources.arsc` 全部 **Stored**、`zipalign -c -P 16` OK、`apksigner verify` v3 = true、`unzip -t` 完整；解包 `libtplayer_next_lib.so` 内含 `main-XZarUDnU.js` 与 `sync://resume-quiet`（即 Android 侧同样带上自动拉起与轻提示）；badging `com.tplayer` / 2.0.6 / versionCode 2000006 / minSdk 28 / target 36 / arm64-v8a；
  - Windows 隔离：脚本收尾自检「Windows gen files byte-identical to original (OK)」「rust lib symlink re-pointed to Windows target」；本次另建的 `src-tauri/target/x86_64-unknown-linux-gnu/`、`build/deb-stage` 已删除，`tauri.conf.json` / `package-lock.json` / `.cargo/config.toml` 零改动。
- **注意事项 / 遗留**：
  1. **`dist/linux/` 又没了**——第 4 步 `tauri android build` 自带的 vite build 清空整个 `dist/`（#14 坑 1 复现）。deb 只保留在 `/home/chris/tools`，勿再去 `dist/linux` 找。
  2. 本机 `/usr/bin/tplayer` 仍是旧 2.0.6 且**在运行**，新 deb 未安装（`sudo ./scripts/install-deb.sh`，等用户确认）；
  3. 真机回归全部未做：同步双机（重启后自动发现/重连、窗口外轻提示接管、实验室接管行）、#10 驾驶模式、#11 CD 封面流、#13 占位封面与窗口圆角，以及本轮**新弹窗在 Android/车机上的宽度与分格配对码换行**。
- **代码模块**：`scripts/build-deb.sh`、`scripts/install-deb.sh`、`/home/chris/tools/build-android-linux.sh`、`/home/chris/tools/shrink-apk-linux.sh`、`/home/chris/tools/tauri-android-nodll.json`、`build/ffmpeg-linux-dist`、`/home/chris/tplayer-linux-target`

### 17. Linux 打包三问题修复（覆盖安装 / 卸载 / Dock 齿轮图标）
- **工作内容**：用户「linux 下无法覆盖安装，无法卸载，任务栏还是无图标只有齿轮」。
- **完成时间**：2026-12-07 12:20
- **根因（四条，均已实证）**：
  1. **覆盖安装/卸载失败**：包与 dpkg 数据库都是健康的（`dpkg -l tplayer` = `ii 2.0.6`，`/var/log/dpkg.log` 无错误行，最后一次 configure 成功），而 `/var/log/apt/history.log` 里**只有 10:56 那一次** `apt-get install -y /tmp/tplayer-apt-*.deb`——新 deb 从未到达 dpkg。`pgrep -af tplayer` 抓到 `/snap/snap-store/1447/bin/snap-store /run/user/1000/doc/…/tplayer_2.0.6_amd64-2026-12-07-sync.deb`：双击 .deb 走的是 **Ubuntu 软件（snap-store）**，它不能安装 dpkg 自建包，于是报「无法安装/无法卸载」。`apt-get install -s <绝对路径 deb>` 现模拟为 `Inst tplayer [2.0.6] (2.0.6 local-deb)` → 同版本本地包**可以正常覆盖安装**；`apt-get remove -s tplayer` → `Remv tplayer [2.0.6]` 同样正常。
  2. **Dock 齿轮**：`WAYLAND_DEBUG=1` 抓 `xdg_toplevel.set_app_id` 实测 = **`"tplayer"`**（可执行文件名；`enableGTKAppId` 只决定 D-Bus 名，GTK3 的 Wayland app_id 取 GDK program class）。GNOME 关联 Wayland 窗口比的是「app_id ↔ desktop 文件名（ID）」，`StartupWMClass` 只对 X11 生效，而系统里**只有 `com.tplayer.desktop` 可见、没有 `tplayer.desktop`** → 匹配不上 → 通用齿轮。图标 PNG 本身没问题（已核对包内 `256x256/apps/tplayer.png` 就是项目 Logo，且与已安装文件 md5 相同）。
  3. **用户级残留覆盖**：`~/.local/share/applications/com.tplayer.desktop`（2026-10-25 的调试遗留）按 ID 遮蔽系统级入口，且 `Exec`/`TryExec` 指向**已不存在**的 `src-tauri/target/debug/tplayer-next`。已改名 `com.tplayer.desktop.stale-2026-12-07.bak`（可逆，未删除）。
  4. **`scripts/uninstall-deb.sh` 是仓内唯一 CRLF 的 .sh**（HEAD 即如此），在 Linux 上第一行就炸：`行 22: $'\r': 未找到命令` → `第 23 行： set: pipefail: 无效的选项名`，脚本根本没机会执行——这是「无法卸载」的第二条真实原因（与 snap-store 那条并存）。已 `sed -i 's/\r$//'` 转为 LF（`.sh` 只被 Linux 使用，Windows 侧走 .ps1，不受影响；原文件备份在 `/tmp/uninstall-deb.sh.crlf.bak`）。
- **改动**：
  - 新增 `packaging/deb/tplayer.desktop`（可见主入口，文件名 = app_id；含完整 Wayland 匹配说明注释）；`packaging/deb/com.tplayer.desktop` 加 **`NoDisplay=true`**（继续承担 MIME/AppStream identifier 对齐，应用网格不出现第二个入口）；`com.tplayer.metainfo.xml` 的 launchable 改为 `tplayer.desktop` 在前、`com.tplayer.desktop` 在后；
  - `scripts/build-deb.sh`：render + 安装 `tplayer.desktop`，并加入「校验 3：关键路径在包内」清单；
  - `scripts/install-deb.sh`：包查找扩展为 `dist/linux` → `build/deb-out`（`tauri android build` 的 vite 会清空整个 `dist/`，此前 deb 反复消失），找不到时报错提示传绝对路径；桌面入口验证改为遍历 `tplayer.desktop` + `com.tplayer.desktop` 并各自跑 `desktop-file-validate`；
  - `scripts/uninstall-deb.sh`：残留检查同样覆盖两个 desktop ID；并把整份文件从 CRLF 转为 LF（见根因 4）；
  - `scripts/build-deb.sh` 末尾新增 **产物镜像** `build/deb-out/`（含 SHA256SUMS），从此 deb 不再受 `dist/` 清空影响；
  - `packaging/deb/{postinst,postrm}`：`update-man-db`（**该命令不存在**，恒为 no-op）→ `mandb -q`；`update-mime-database` 参数由 `…/share/mime/packages` 修正为 `…/share/mime`；postinst 头注释改指 `tplayer.desktop`。
- **验证结果**：
  - 重打 deb 全绿：16 文件 == md5sums 16、ELF x86-64 stripped、`libav*` 静态链接、包内 5 个 desktop 入口**全部通过 `desktop-file-validate`（无告警）**、占位符已渲染（`Exec=tplayer %U` / `Icon=/usr/…/tplayer.png` / `StartupWMClass=tplayer`）、`com.tplayer.desktop` 确认 `NoDisplay=true`；
  - 产物：`/home/chris/tools/tplayer_2.0.6_amd64-2026-12-07-dock.deb`（14,811,646 B，sha256 `da84abeb7d99dc16fc216105302ac5f1ab9b1993f724bb6516f76f17638dc8b5`），同名覆盖 `/home/chris/tools/tplayer_2.0.6_amd64.deb`，仓库内镜像 `build/deb-out/`；内嵌前端指纹仍是 `main-XZarUDnU.js`（本轮无前端改动）；
  - 基线：`npx vue-tsc --noEmit` exit 0；`npx vitest run` **234 passed / 29 files**；`cargo test --lib sync::` **15 passed / 0 failed**；`cargo test --lib` 全量 **304 passed / 3 failed / 2 ignored**——3 个失败是 **Linux 侧既有问题、与本轮无关**（`scan.rs` 两个用例断言 Windows 反斜杠路径 `Y:\#recycle\…`，Linux 下 `\` 不是分隔符；`scan_linux.rs::summary_none_when_no_errors` 断言摘要含路径，而 `scan_error_summary` 只输出 `[原因]` 不输出路径），已记入待办 5；
  - Windows 隔离：`grep -rn "packaging/deb" --include=*.ps1` **零命中**，Windows 工具链完全不读这些文件；`tauri.conf.json` 未改。
- **注意事项 / 遗留**：
  0. **看 diff 注意**：`scripts/uninstall-deb.sh` 的 diff 是 413 行，但其中绝大多数只是 CRLF→LF 换行符；真实逻辑改动只有桌面入口残留检查那一处（`git diff --ignore-all-space -- scripts/uninstall-deb.sh` = 8 insertions / 3 deletions）。
  1. **本机未安装**（无免密 sudo，`sudo -n true` 需交互），故 Dock 图标**尚未真机目检**。给用户的命令：
     - 覆盖安装：`sudo apt install /home/chris/tools/tplayer_2.0.6_amd64-2026-12-07-dock.deb`（或 `sudo ./scripts/install-deb.sh`）；
     - 卸载：`sudo apt remove tplayer`（或 `sudo ./scripts/uninstall-deb.sh`，加 `--purge-data` 连数据清除）；
     - **不要双击 deb**（会进 Ubuntu 软件而失败），必要时 `xdg-open` 换成上面的命令行路径；
     - 装完需完全退出 TPlayer 再启动（prerm 会 `pkill -x tplayer`）；若 Dock 仍显旧图标，注销一次会话刷新桌面入口缓存。本机 `favorite-apps` 未固定 TPlayer，无需重新固定。
  2. 免 sudo 的预验证办法：把 `packaging/deb/tplayer.desktop`（手工把 `@BIN_NAME@`→`tplayer`、`@WM_CLASS@`→`tplayer`、`@PREFIX@`→`/usr`，或直接取 `dpkg-deb -x` 出来的那份）放进 `~/.local/share/applications/`，重启 TPlayer 后看 Dock——命中即证明匹配逻辑，与是否重装无关。
  3. 包内 `Version` 仍是 2.0.6（未加 Debian revision），同版本覆盖安装经 apt/dpkg 验证可行；若希望「软件中心式」的版本递增，需另行讨论是否引入 `2.0.6+build` 形式（会牵动 build-deb.sh 的版本一致性校验）。
- **代码模块**：`packaging/deb/{tplayer.desktop,com.tplayer.desktop,com.tplayer.metainfo.xml,postinst,postrm}`、`scripts/{build-deb.sh,install-deb.sh,uninstall-deb.sh}`、`build/deb-out/`

### 18. Linux「切换 DSD 输出失败」修复（路线 A：补齐命令 + 诚实能力降级）
- **工作内容**：用户「继续 Linux 独占输出提示「DSD 输出失败」修复」。原状态是**三层叠加**：①`player_get_dsd_mode` / `player_set_dsd_mode` 两个命令**从未注册**（连 `lib.rs` 的 invoke handler 都没有）→ 任何平台点开关必抛错 → `toastStore.error(t('settings.dsdModeFailed'))`；②Linux 独占后端 `alsa_exclusive.rs` 是 19 行占位；③DoP 通路 `player/dsd.rs` + `player/asio.rs`（约 62KB）**根本没在 `player/mod.rs` 里声明 `pub mod`**，即两文件不参与编译，全仓无人调用 `start_dop`/`dop_capable`。
- **完成时间**：2026-12-07 12:45
- **路线选择**：按 (A) 诚实降级开工——理由是前端 `src/services/player.ts:218` 的注释与 `settings.dsdModeHint` 的文案**早就写明了这个契约**（「条件不满足时后端回退 PCM 并在状态里说明」），只是 Rust 侧从未实现；且 (B) 真做 ALSA 独占 + DoP 工作量差一个量级、需单独批准。(A) 是 (B) 的前置：命令层、持久化、能力查询都已就位，日后接通 DoP 只改 `dop_supported()` 的判定即可。
- **实现（Rust 侧）**：
  - `player/output_mode.rs`：`DsdMode`（`Pcm`/`Dop`）落进**已编译模块**，与 `OutputMode` 同处；`as_str`/`parse`（未知值回落 PCM，绝不 panic）/`is_dop`，并新增换算函数 **`effective(dop_supported)`**——把「用户请求」换成「实际生效」，平台不支持时强制 `Pcm`；
  - `player/dsd.rs`：删除重复的 `DsdMode` 定义，改为 `pub use super::output_mode::DsdMode;`（该文件仍未编译，但保留再导出，避免日后接通 DoP 时出现两份枚举）；
  - 三个平台后端各加 **`dop_supported() -> bool`**，与 `exclusive_init` / `is_sample_rate_supported` 并列为 `platform_backend` 的统一接口（`player/mod.rs` 注释已更新）：`alsa_exclusive` = `false`（ALSA 独占未实现，走 Pulse/PipeWire 会破坏 DoP 标记字节）、`coreaudio_hog` = `false`、`wasapi_exclusive` = `false`（WASAPI 独占虽有，但 DoP 帧填充未接入）；每个都写了「接通什么之后改这里」；
  - `PlayerConfig` 增 `dsd_mode: DsdMode`（`serde(default)`，旧 `player_config.json` 缺字段可平滑加载）；
  - `OutputStatus` 增 **`dsd_supported: bool`**（`Default` 与引擎两处字面量都填 `platform_backend::dop_supported()`），设置页轮询即可拿到；
  - `commands/player.rs`：新增 `player_get_dsd_mode` / `player_set_dsd_mode(dsd_mode)`——请求值**照旧落盘**（日后支持了不必重设），返回值一律是 `effective()` 换算后的实际生效值，**绝不返回 Err**；`lib.rs` 注册两条命令（紧跟 `player_probe_exclusive_output`）。
- **实现（前端侧）**：
  - `src/services/player.ts`：`OutputStatus` 接口补 `dsdSupported: boolean`；
  - `src/views/LabView.vue`：新增 `dsdSupported` computed；`loadOutputMode()` 拆成**三段各自 try/catch**（此前一个失败会连带跳过 DSD 读取与 ASIO 枚举），末尾补 `refreshOutputStatus()` 保证挂载即有能力值；`onToggleDsd` 用「请求值 vs 生效值」判定——不相等时 `toastStore.warning(dsdModeUnsupported)`，不再误报成功也不再报失败；开关 `:disabled="dsdBusy || !dsdSupported"`，说明文案在不支持时换成 `dsdModeUnsupported`；
  - i18n 六份资源新增 `settings.dsdModeUnsupported`（插在 `dsdModeFailed` 之后）：zh-CN/zh-TW/en/ja/ko + `src/i18n/legacy/en-US.json`（en 复用），LF + 2 空格缩进 + 末尾换行保持。
- **验证结果**：
  - `cargo check --lib --features ffmpeg-the-third/static` exit 0（仅既有告警）；
  - `cargo test --lib` 全量 **307 passed / 3 failed / 2 ignored**（304→307 是本轮新增 3 例：`dsd_default_is_pcm_and_parses_leniently`、`dsd_effective_forces_pcm_when_platform_cannot_do_p`、`load_legacy_config_without_dsd_mode`）；3 个失败仍是待办 5 的既有 Linux 用例，与本轮无关；
  - `npx vue-tsc --noEmit` exit 0；`npx vitest run` **234 passed / 29 files**（两份 i18n 全量键奇偶校验通过）。
- **注意事项 / 遗留**：
  1. **Linux 的 DSD 听感未变**：`.dsf/.dff` 仍由进程内 FFmpeg 解码为 PCM 播放（`engine.rs` 的 `FFMPEG_EXT` 路由），本轮只消除报错并把开关如实禁用；
  2. `OutputStatus` 的 `device` / `dsdRate` / `dop` 三个字段前端模板已在读、Rust 仍未提供（`undefined` 走 falsy 分支，显示层无害）——留给路线 B 一并补齐；
  3. `player_list_asio_drivers` 同样未注册（Windows 侧 ASIO 选项靠异常回落成「不可用」），本轮只在 `loadOutputMode` 里给它独立 try/catch，未改 Windows 行为；
  4. 未重打 deb/APK：本轮改动尚未进入任何安装包。
- **代码模块**：`src-tauri/src/player/{output_mode,dsd,alsa_exclusive,coreaudio_hog,wasapi_exclusive,mod,output_status,engine}.rs`、`src-tauri/src/commands/player.rs`、`src-tauri/src/lib.rs`、`src/services/player.ts`、`src/views/LabView.vue`、六份语言资源

### 20. `played` 填充与 apply_handoff 交集过滤（同步续播合并队列下一步）
- **工作内容**：把本机播放历史填入快照/提议的 `played` 字段，接管时按 `对端 played ∩ 本机 played` 交集过滤窗口候选，避免接管到本机已听完的曲目；对端当前曲目（索引 0）不受交集过滤，窗口候选（索引>0）若在交集里则排除并记录到 `PlayContext.played`。
- **完成时间**：2026-12-07
- **验证结果**：
  - `cargo check` exit 0（0 错误，仅 warnings）；
  - `cargo test --lib` 全量 305 passed / 0 failed / 2 ignored；
  - `cargo test --lib sync::` 15 passed / 0 failed；
  - `npx vue-tsc --noEmit` exit 0；
  - `npx vitest run` 因环境缺 `@rollup/rollup-win32-x64-msvc` 无法启动（**预存在环境问题，非代码回退**）。
- **关键节点**：
  - `library/store.rs` 新增 `played_track_canonical_ids(retention_days)`：查 `play_events` 已收口事件，关联 `track_identity` 取 canonical_id，去重；
  - `commands/sync.rs` 新增 `PLAYED_RETENTION_DAYS = 30` 常量；
  - `sync_publish_playback_snapshot` / `sync_handoff_export`：库锁块内获取 played，填入 DTO；
  - `apply_handoff`：`input.played ∩ local_played` 得到 `mutually_played`；窗口候选（index>0）在交集里则排除并记入 `played_excluded` → `PlayContext.played`；当前曲目（index=0）不受过滤；
  - `HandoffInput` 新增 `played: Vec<String>` 字段，`from_offer`/`from_package` 均填充。
- **注意事项**：`played` 字段存 canonical_id（跨设备可识别），而非本地 track_id。前端尚未接入 `PlayContext.played` 的可视化标记（待办项可单独开工）。
- **代码模块**：`src-tauri/src/library/store.rs`、`src-tauri/src/commands/sync.rs`、`src-tauri/src/sync/session.rs`（`played` 字段已在先前轮次加入）

### 21. CD 封面流专项优化（滑动浏览 + 点击确认 + 陈列流扩容）
- **工作内容**：1) 中心播放 CD 居中，左右各 3 盒相邻 CD 预加载陈列（实体 CD 架连续感，`windowIds` 外扩 1 盒预取封面）；2) **滑动只做封面切换动画（`viewOffset` 浏览态，绝不切歌），点击确认选中后才抛 `select` 切换播放源**；3) 封面尺寸调大（组件基准 44vh/50vw/420px，桌面宿主 clamp(260px, 42vh, 440px)，矮屏 46vh/280px）；4) 选中带品牌色光环脉冲反馈、播放中曲目侧面带角标，动画仅 transform/opacity 保流畅。
- **完成时间**：2026-12-07
- **验证结果**：`npx vue-tsc --noEmit` exit 0；`npx vitest run` 29 files / 234 tests passed / 0 failed。
- **关键节点**：
  - `CdCoverFlow.vue`：`viewOffset` + `centerIndex`（滑动只改视图中心）；window 级 `pointermove/up/cancel` 手势跟踪（不用 setPointerCapture，避免子按钮收不到 click）；`suppressClick` 抑制滑动后的合成 click；`onSlotClick` 点击确认（点播放中那张只回中不重播）；`touch-action: pan-y` 交还纵向滚动；
  - 两处宿主注释同步更新为「滑动只平移浏览，点击才确认切歌」（NowPlayingOverlay / TouchDrivingMode），尺寸覆写同步调大；
  - 本次未新增 i18n 文案（无 parity 影响）。
- **注意事项**：组件保持纯呈现（不碰播放逻辑），`select` 仅点击确认时抛出；动画只用 transform/opacity 保合成器流畅；后续若新增文案需同步 `public/locales/zh-CN.json` 与 `en.json`（parity 测试）。
- **代码模块**：`src/components/player/CdCoverFlow.vue`、`src/components/player/NowPlayingOverlay.vue`、`src/components/touch/TouchDrivingMode.vue`

### 22. 同步连接问题修复与简化（用户实测反馈 5 项）
- **工作内容**：修复同步连接实测 5 问题：
  1. 手机热点/移动数据共享下双机视为同网段自主连接；
  2. 接管后对端切歌，原设备不再弹续播提示——只有下次连接后才提示（后台快照照常静默同步，实验室面板可手动接管）；
  3. 应用重启后默认自动重连已记忆设备（类蓝牙体验）；
  4. 实现真正的设备发现（已知地址主动单播探测，不再依赖广播可达 / 手填 IP）；
  5. 接续播放后播几首曲目再续播出现小范围循环（队列回绕错误）。
- **完成时间**：2026-12-07
- **验证结果**：
  - `cargo check` exit 0（0 错误，仅既有 warnings）；
  - `cargo test --lib` 305 passed / 0 failed / 2 ignored；
  - `npx vue-tsc --noEmit` exit 0；
  - `npx vitest run` 29 files / 234 tests passed / 0 failed；
  - 双机实测（热点同网段、重启回连、接管静默）留待真机回归，见「未开始 · 同步模块双机实测验证」。
- **关键节点**：
  - 问题5：`player/handle.rs::next_index` 对 `PlayContextSource::Custom` 窗口 RepeatAll/Shuffle 到尾即停，不再回绕小循环；
  - 问题1：`discovery.rs::is_virtual_iface` 白名单 `wi-fi direct`/`hosted network`（热点网卡不再被 "virtual" 关键词误杀）；`sync_peers` 表加 `address` 列（`db.rs` SCHEMA + 幂等 ALTER、`store.rs` 读写、空地址不覆盖旧值）；
  - 问题3：`peer.rs::connect_peer` 发现列表无新鲜条目时回退 `persisted_peer`（按 `sync_peers.address` 直连，6s 超时）；`run_session` 建立时 `persist_session_address` 持久化可达 IP；启动重连循环（`spawn_reconnect`）+ 记忆地址使「退出再启动默认回连」闭环；
  - 问题4：`discovery::start` 新增 `known` 参数，启动突发与每 3 秒 tick 对记忆地址 ∪ 发现表地址主动单播 announce（`unicast_targets`，端口统一修正为 47892），对端回 ack 即完成发现；
  - 问题2：`SyncInner` 新增 `yield_hold`（对端级提示抑制集合）——本机让位（`pause_local_for_peer` 返回是否真的让位）或 `note_handoff_accepted` 时插入，`run_session` 提示决策 `held` 直接 Silent（提议仍无条件更新），**新 run_session 建立时清空**（= 下次连接恢复提示），`forget_pairing` 同步清理；防乒乓 `handoff_suppress`（同曲目 +10min）与冷却语义保持不变。
- **注意事项**：受 `lab.features["sync-resume"]` 门控；锁次序统一「先释放 inner 再取 library」（`persisted_peer`/`persist_session_address`/`start_discovery` 均遵守，防与命令层交叉死锁）；`sync_connect` 的 `SyncPeerRecord` 已补 `address` 字段（此前缺字段会编译失败）。真机双机回归未做。
- **代码模块**：`src-tauri/src/sync/{discovery,peer}.rs`、`src-tauri/src/commands/sync.rs`、`src-tauri/src/player/handle.rs`、`src-tauri/src/library/{db,store}.rs`

### 23. 打包 2.0.6 APK + EXE 分发包（含 CD 封面流优化 + 同步 5 问题修复）
- **工作内容**：以生产签名复打 Android Release APK（arm64-v8a）与 Windows NSIS 安装包，纳入本轮「CD 封面流专项优化」+「同步 5 问题修复」；正式分发口径（不加 `-SkipSiteSync`，同步网站发布清单）。
- **完成时间**：2026-12-07 18:49
- **验证结果**：
  - EXE：`src-tauri/target/release/bundle/nsis/TPlayer_2.0.6_x64-setup.exe`，6,964,297 字节（6.64 MiB）；构建链 vue-tsc + vite（477 modules）→ Rust release 6m51s → NSIS；SHA256 `9f99dfdd…8deaa0` 与 `website/downloads/SHA256SUMS.txt` 登记一致；
  - APK：`src-tauri/gen/android/app/build/outputs/apk/universal/release/TPlayer.apk`，55,431,790 字节（52.9 MB）；`apksigner` 签发者 `CN=TPlayer, OU=Release, O=TPlayer`（生产证书）；`aapt`：`com.tplayer` / versionName `2.0.6` / versionCode `2000006` / native-code `arm64-v8a`；SHA256 `df25a2ca…98c74` 与 SHA256SUMS.txt 一致；
  - 网站清单：`website/downloads/releases.json`（8 个版本）+ `SHA256SUMS.txt` 已同步；日志 `build-win-20261207-r2.log`、`build-apk-20261207.log`。
- **关键节点**：
  - 首次 EXE 构建失败：在**同一 PowerShell 作用域**用 `2>&1 | Tee` 跑脚本，脚本内 `$ErrorActionPreference='Stop'` 把 tauri CLI 输出到 stderr 的 Info 行（"Looking up installed tauri packages"）判成终止性 `NativeCommandError`；改为**子 powershell 进程**调用（`powershell -NoProfile -ExecutionPolicy Bypass -File ... 2>&1 | Tee`，外层 EAP=Continue）后与 1:29 成功构建同构，一次通过；
  - 两构建严格串行（共享 `dist/` 与 `tauri.conf.json`——Android 脚本会临时移除 `bundle.resources` 并在 finally 恢复）。
- **注意事项**：
  - `createUpdaterArtifacts=false`，**未生成 `.sig` 升级签名**——发布应用内自动升级需开启后重打；
  - MSIX 未重打，网站清单沿用旧 `TPlayer_2.0.6.0_x64.msix`；
  - 下一步分发：把 setup.exe / TPlayer.apk 上传官网 `/downloads/`（清单已就位）；
  - **PS5.1 教训**：跑带 `EAP=Stop` 的构建脚本时禁止在同作用域 `2>&1` 重定向，用子进程隔离。
- **代码模块**：`scripts/build-win.ps1`、`scripts/build-android.ps1`、`scripts/sign-android-apk.ps1`、`scripts/sync-website-releases.mjs`

### 24. Gitee 全量同步（本地提交 + 快照推送，2026-12-07）
- **工作内容**：按用户要求将 11-28 以来全部工作区改动本地提交，并以快照方式推送到 `gitee.com/chrishcn/tplayer` main 分支（本地历史与 Gitee 单根历史不兼容、origin 为 `blob:none` 部分克隆不可直推，沿用既定快照法）。
- **完成时间**：2026-12-07
- **验证结果**：
  - 本地提交 `62838a0`（258 文件，+47041/-1820），提交后工作区 0 残留；
  - Gitee 快照提交 `6079f10`，`a727fc4..6079f10 main -> main` 快进推送成功，`git ls-remote gitee main` 确认远端 `6079f10`；
  - 推送前核对：暂存无垃圾文件（构建日志 / 临时目录 / FFmpeg DLL / website 二进制均被 .gitignore 拦截）、无 >10MB 文件；SSH 直连（`git@gitee.com`）可用。
- **关键节点**：
  - `.gitignore` 增补：`_gitee_push*/`、`target-check-tmp/`（根）、`nul`、`build-log/nsis-*/release-*/windows-lab-*.txt`、`src-tauri/*.dll`、`.trae-html-share-packages/`；
  - 快照导出用 `git archive --format=zip` + `Expand-Archive`（PS5.1 字节安全；`cmd /c "git archive | tar"` 被工具安全层拦截，弃用）。
- **注意事项**：
  - 本地 main 与 gitee/main 历史**永久不同构**（快照法既定事实，后续同步重复本流程即可）；
  - `_gitee_push/`（旧，数 GB 临时副本）与 `_gitee_push2/`（本次，源码树副本）均已 gitignore，可随时手动清理；
  - 本次同步包含同步模块入库，通用注意事项第 1 条状态已同步更新。
- **代码模块**：`.gitignore`、临时目录 `_gitee_push2/`（不入库）

### 31. 驾驶模式后台标签补全 + 功能细节完善（移动端）
- **工作内容**：后台（实验室）里驾驶模式卡片显示原始 `name`/`description` 键名；完善驾驶模式的模式切换逻辑、状态提示与异常处理。
- **完成时间**：2026-12-08
- **验证结果**：6 份语言包驾驶模式全部键（含 feature name/description + 新增 3 键）完整；`vue-tsc` exit 0；`vitest run` 30 files / 241 passed（含 i18n index.test 5 passed）。
- **关键节点**：
  - 显示名根因：`lab.feature.carUi` 缺 name/description → i18n 回退显示键名。工作区 zh-CN/en 等 5 份已补齐（截图为旧 APK）；本轮核对 6 份（含 legacy en-US）全部完整，无技术键名残留。
  - `CarShell.vue`：`driving` 状态不再写 localStorage（设计文档 A-02：异常退出后重进卡在驾驶态），改为默认停车态；模式切换加 toast 状态提示（新键 `switchedToDriving`/`switchedToParking`）；`exitCarShell` 加 try/catch，关闭开关失败提示 `exitFailed` 而非静默卡死。
  - 新增 3 个 i18n 键同步到 zh-CN/en/zh-TW/ja/ko + legacy en-US 共 6 份。
- **注意事项**：`driving` 现在是纯内存态，应用重启后一律停车页（符合 A-02）；主题色 `tplayer.car-ui.theme` 仍落盘（属用户偏好，与驾驶态无关，保留）。车机常亮走持有者机制不受影响。
- **代码模块**：`src/components/car/CarShell.vue`、`public/locales/{zh-CN,en,zh-TW,ja,ko}.json`、`src/i18n/legacy/en-US.json`

### 32. 播放次数驱动的多端续播 · 阶段 1（数据层，设计文档第四部分）
- **工作内容**：`track_playback_stats` 建表 + played_count/skip_count 四元组读写 + 六个纯函数单测。只做数据层，不碰 shuffle/handle/同步（阶段 2/3 另行开工）。
- **完成时间**：2026-12-08
- **验证结果**：四项全绿——`cargo check` exit 0、`cargo test --lib` 330 passed / 0 failed / 2 ignored（含 6 个纯函数 + 1 个数据层闭环测试）、`vue-tsc` exit 0、`vitest run` 30 files / 241 passed。
- **关键节点**：
  - `db.rs`：新增 `track_playback_stats(canonical_id PK, played_count, skip_count, updated_at)`，`CREATE TABLE IF NOT EXISTS` + `idx_playback_stats_updated`，**不占 SCHEMA_VERSION**（沿用惯例）。
  - 新建 `library/playback_stats.rs` 纯函数模块：`PlaybackStats` 四元组 DTO；`merge_stats`（同曲目取 `updated_at` 较新者**整组覆盖**，时间相同本地优先，取 max 会丢较新 skip）；`stable_hash`（FNV-1a，禁用 rand/DefaultHasher，保证两端 tie-break 一致）；`sort_key`（played 主序 / skip×0.5 次序 / hash 抖动）；`fallback_oldest`（全库>0 时按 updated_at 最旧优先）；`all_played`。
  - 六个单测：同曲目取较新整组覆盖 / 0 优于 1 / skip 权重 0.5 且次序 / 确定性 tie-break / 全库>0 回落 / 空表与部分池回落。
  - `store.rs`：新增 `playback_stats` / `all_playback_stats` / `save_playback_stats` / `merge_playback_stats`（用纯函数合并）+ 1 个落库/覆盖/合并闭环测试。
- **注意事项**：阶段 2（shuffle.rs 接排序键 + handle.rs 两个累加入口）与阶段 3（Snapshot/Offer/Package DTO 加四元组 + 接收端合并）**未开工**——文档明确警告此处是全项目最易改崩点（deferred 排列 + 自定义窗口到尾即停 + play_events 收口 + track_identity 交汇），必须先本阶段单测锁住语义再接。绝不读对端文件路径，一律 canonical_id 对齐。
- **代码模块**：`src-tauri/src/library/{db,mod,store,playback_stats}.rs`

### 33. N-01 多端续播图标（IconSyncResume，设计文档第五部分）
- **工作内容**：按定稿 SVG 在集中图标注册表 `src/components/common/icons.ts` 新增 `sync-resume`（上弧线 + 中央直线 + 下弧线汇入实心箭头，描边继承 `currentColor`）；`Icon.vue` 新增 `state` prop（`default` / `active` / `resuming`，`active` 用 `--color-brand`，`resuming` 仅箭头尖轻微 pulse，`prefers-reduced-motion` 下禁用）；挂到 LabView 设备行（已配对显示图标 + `t('lab.syncResume.paired')`）与 QueuePanel 续播角标（`offer.canonicalId` 命中当前队列行时显示）；i18n 六份资源（`public/locales/{zh-CN,zh-TW,en,ja,ko}.json` + `src/i18n/legacy/en-US.json`）补齐 `lab.syncResume.iconLabel/deviceBadge/queueBadge`，所有可见文案走 `t()`。
- **完成时间**：2026-12-08
- **验证结果**：六份语言包 JSON 解析通过；`npm run typecheck` 通过；`npx vitest run --pool=vmThreads` 30 files / 241 passed；`cargo test --lib` 335 passed / 0 failed / 2 ignored（共用统计模块）。
- **关键节点**：未新建 `src/components/icons/`，遵循现有集中注册表惯例；`resuming` 动画尊重 `prefers-reduced-motion`。
- **代码模块**：`src/components/common/icons.ts`、`src/components/common/Icon.vue`、`src/views/LabView.vue`、`src/components/panel/QueuePanel.vue`、`public/locales/{zh-CN,zh-TW,en,ja,ko}.json`、`src/i18n/legacy/en-US.json`

### 34. 稳态三区布局 + 窗口宽度分档自适应（设计文档第二部分 2.2/2.3）
- **工作内容**：单窗口骨架固化「标题栏 + 侧栏 + 主内容 + 右面板 + 底部播放栏」，播放栏不随路由替换；右面板列宽按档位决定（标准按需开合、宽常驻、窄不占列宽）；窄档右面板改为覆盖式抽屉（`v-show`，不重建实例，不丢滚动位置）；队列/歌词/曲目信息留在右面板页签，EQ 仍是浮层；新增 `narrow (<760) / regular (760–1400) / wide (>1400)` 三档，由根容器 `ResizeObserver` 驱动（±8px 迟滞，无 `ResizeObserver` 退回 `window.resize`）；`theme.css` 新增三档 token 覆写（置于视口 `@media` 之后，标准档不强制覆盖侧栏/播放条尺寸）；`TrackList.vue` 补 `container-type: inline-size` 使已有 `@container` 收列规则生效；`tauri.conf.json` / `lib.rs` 窗口最小宽度 960 → 420。
- **完成时间**：2026-12-08
- **验证结果**：`npm run typecheck` 通过；`npx vitest run --pool=vmThreads` 30 files / 241 passed；`cargo check` 通过。
- **代码模块**：`src/composables/useLayout.ts`、`src/App.vue`、`src/assets/styles/theme.css`、`src/components/library/TrackList.vue`、`src-tauri/tauri.conf.json`、`src-tauri/src/lib.rs`

### 35. 格式补齐（仅补当前 FFmpeg 确实可解的后缀）
- **工作内容**：当前自编译 FFmpeg 已启用 AIFF demuxer、AU demuxer、PCM_S16BE/LE decoder、Opus decoder；WMA 全系、AMR-NB/WB、ASF demuxer 未启用，故不动白名单避免「收进列表却放不了」。新增可解码后缀 `aifc`、`au`/`snd`，同步 Rust `formats.rs` `INDEX_EXT`、`models.rs` 映射 pcm、`player/engine.rs` `FFMPEG_EXT`、`player/handle.rs` 能力表、`android/saf/SafPlugin.kt` SAF 白名单；前端 `constants.ts`、`services/dialog.ts` 清单同步（顺手补齐缺失的 `wave/caf/thd/mlp`）；`compat/types.ts` + `compat/magic.ts` 新增 AU/.snd 魔数识别，`magic.test.ts` 补断言。
- **完成时间**：2026-12-08
- **验证结果**：`cargo check` 通过；`cargo test --lib` 335 passed / 0 failed / 2 ignored；`npm run typecheck` 通过；`npx vitest run --pool=vmThreads` 30 files / 241 passed；`git diff --check` 通过。
- **未验证**：`aifc`/`au`/`snd` 真实音频样本「扫描→播放→无白噪」链路；WMA/AMR 需先重编 FFmpeg。
- **代码模块**：`src-tauri/src/library/{formats,models}.rs`、`src-tauri/src/player/{engine,handle}.rs`、`src-tauri/android/saf/SafPlugin.kt`、`src/constants.ts`、`src/services/dialog.ts`、`src/services/compat/{types,magic,magic.test}.ts`

### 36. 桌面端性能批次二·已完成两项（设计文档附录 C）
- **工作内容**：桌面端性能优化批次二中两项低风险、高收益的改动均已落地：
  1. **search `LIKE`（<3 字符）结果 memoize**：`src/stores/library.ts` `filterTracks()` 新增 `shortSearchCache`（`WeakMap<Track[], Map<string, Track[]>>`），仅对 <3 字符短关键词缓存匹配结果。短关键词命中面广、每次按键重扫全库，收益最高；长关键词匹配集小、遍历快，不缓存。`WeakMap` 持 list 引用，列表被整体替换时旧引用自动 GC，缓存随之失效，无需手动清理。
  2. **封面缓存加 LRU 上限 + 磁盘增量失效**：`src-tauri/src/commands/library.rs` 新增 `LruMap<K,V>`（HashMap + VecDeque，超限 FIFO 淘汰最旧），`cover_cache()`（单曲，上限 1500）与 `group_cover_cache()`（专辑/艺术家，上限 300）由 `HashMap` 改为 `LruMap`；新增 `prune_disk_cache()`，写入新缓存后按文件修改时间淘汰最旧文件，使 `cover-cache-v3` 目录条目不超过 2000，避免磁盘无限增长。
- **完成时间**：2026-12-08
- **验证结果**：`cargo check` 通过；`cargo test --lib` 335 passed / 0 failed / 2 ignored；`npm run typecheck` 通过；`npx vitest run --pool=vmThreads` 30 files / 241 passed。
- **代码模块**：`src/stores/library.ts`、`src-tauri/src/commands/library.rs`

### 25. 同步连接自动化与发现可靠性（用户 4 条需求）
- **工作内容**：按用户 4 条需求改进同步：(1) 移动数据共享/热点同网段自主发现；(2) 接管后按对端全面静默提示（切歌也不提示），直到下次连接才恢复；(3) 应用启动自动重连已配对设备、记住地址（类蓝牙回连）；(4) 简化发现，不再依赖手动点「开启发现」。
- **完成时间**：2026-12-07
- **验证结果**：`cargo check` exit 0；`cargo test --lib` 318 passed / 0 failed / 2 ignored；`cargo test --lib sync::` 15 passed / 0 failed；`npx vue-tsc --noEmit` exit 0。真机双机实测未完成（见待办 1）。
- **关键节点**：
  - 需求1：`discovery.rs::broadcast_targets` 去掉虚拟网卡名过滤（热点网卡名含 virtual/hosted 此前被排除，导致热点网段定向广播漏发，同网段却发现不了）；广播发向所有可用 IPv4 网卡的子网定向地址——多发包无副作用，漏发才致命。
  - 需求2：`peer.rs` `HANDOFF_SUPPRESS_MS` 10→30 分钟；`handoff_suppress`/`last_sent` 由 `HashMap<String,(canonical_id,时刻)>` 改为 `HashMap<String,时刻>`，即按**对端**全面抑制而非按单曲（接管后对端切歌也不打扰）；`run_session` 建链时清除 `yield_hold`/`handoff_suppress`/`last_sent`（下次连接立即恢复提示，30 分钟仅为长连接兜底）。
  - 需求3：`start_stack` 从 `sync_peers` 记忆地址并发单播探测（`probe_peer`）+ `spawn_reconnect` 对已配对未连接设备并发直连（此前串行，单个 6s 超时阻塞整批）；`CONNECT_TIMEOUT_SECS` 6→3；`sync_autostart` lib.rs:603 启动时已调用。
  - 需求4：`sync_autostart` 启动即拉起发现+监听+探测，无需用户进实验室手动开启；`lab.rs:69` 开关切换时也拉起。
- **注意事项**：`note_handoff_accepted` 签名由 `(peer_id, canonical_id)` 改为 `(peer_id)`，命令层 `sync_resume_accept` 调用点已同步。锁次序仍遵守「先释放 inner 再取 library」。`is_virtual_iface` 现在仅用于 `local_ipv4()` 展示首选 IP，不再参与广播目标过滤。
- **代码模块**：`src-tauri/src/sync/{discovery,peer}.rs`、`src-tauri/src/commands/sync.rs`（`start_stack`）、`src-tauri/src/lib.rs:603`

### 19. 历史已完成项（日期见 git 提交记录）
- **Android 歌单列对齐、2.0.6 正式签名 APK 构建**：荣耀平台个人开发者上架通道已确认关闭，APK 已就绪待投其他市场。
- **网络文件 inaccessible 路径 skip**：修复引擎线程死锁/阻塞。
- **琥珀金播放控制两行布局、重复内容项修复**。
- **桌面组件独立窗口模式**：贴合组不再合并（避免内容被吞），见 `windowLayout.ts` 注释。
- **PlayContext 扩展 `remote_only`/`played` 字段；同步协议 Snapshot/Offer/Package 携带 `played`**（注意：字段已就位但尚未填充，见待办 2）。
- **前端同步页面本机 IP 始终显示（无值显示 "—"）；后端 `local_ipv4()` 虚拟网卡过滤 + 兜底**。
- **隐私政策上线**：https://tplayer.gleckes.cn/privacy.html

---

### 26. 曲库扫描漏 PCM 与驾驶模式退出/队列修复（用户 3 任务）
- **工作内容**（用户原文要点）：
  - 任务 1（P0）：扫描只收录 DSD 漏 PCM——「可入库格式」与「可播放格式」抽成同一份常量、补格式白名单、去列表页叠加筛选、排查存储权限；
  - 任务 2（P0）：驾驶模式无法退出——返回键/屏幕退出按钮/系统手势三路可退出，回曲库保滚动，≥48dp 常驻退出按钮，标志位不得卡死；
  - 任务 3（P1）：驾驶模式看不到曲目列表——提供队列入口/大按钮，大触控区，读播放服务数据源。
- **完成时间**：2026-12-08
- **验证结果**：四项基线全绿——`cargo check` 0 错误；`cargo test --lib` **321 passed / 0 failed**（含新增 formats 防错位测试 3 项）；`npx vue-tsc --noEmit` 0 错误；`npx vitest run` **236 passed / 29 files**（五语言 + legacy 全量键 parity 修复后）。
- **排查结论（重要，供真机复测参照）**：
  - 任务 1 静态排查**未找到「只收 DSD」的代码级根因**：`SUPPORTED_EXT` 本含全部 PCM（mp3/flac/wav/ogg/opus/aac/m4a/aif/caf…）；AndroidManifest 已声明 READ_MEDIA_AUDIO/READ_EXTERNAL_STORAGE(maxSdk32)/MANAGE_EXTERNAL_STORAGE 且 MainActivity 运行时申请；SongsView formatFilter 默认 `all`（URL 同步、非持久）；另一会话的 `net_guard::filter_reachable_roots` 对本地根原样放行。真机现象最可能是 ①扫描根只授权了 DSD 所在目录（SAF 按目录授权，`syncLibraryTrees` 只同步已授权树）或 ②codec 历史 NULL 导致格式列/筛选空白（另一会话 `codec_from_format` 兜底已在工作区修复）——**新增 `[scan] 格式分布:` 日志**可一条 logcat 直接区分两类情况；
  - 任务 2 根因 = **CarShell（lab `car-ui`）零退出路径**：无退出按钮、未注册 androidBack、`tplayer.car-ui.driving` 持久化标志可永久卡在 true；TouchShell 的 TouchDrivingMode 静态核验本就完整（home/close 按钮 48-56px、back 优先级 94、车机自动进入有 `carDriveOffered` 单次防打扰）。
- **落地改动**：
  - 任务 1：新增 `library/formats.rs` 唯一权威（`INDEX_EXT`/`PLAYABLE_EXT` + 3 个防错位测试：播放⊆索引、无重复、核心 PCM 双清单在列）；`scan::SUPPORTED_EXT` 与 `builtin::BUILTIN_EXT` 改引用别名（调用点零改动）；`scan_directory` 解析前输出格式分布日志；
  - 任务 2：CarShell 头部 56px 常驻 `×` 退出按钮（复位 driving + `lab.setEnabled('car-ui', false)` 回原外壳曲库）；`BACK_PRIORITY.carShell=40` 分层返回（队列 → 驾驶回停车 → 停车退出回曲库）；androidBack 新增 `drivingQueue=95`；
  - 任务 3：新建共享 `QueuePickOverlay.vue`（60px 大行、当前行高亮、`--qp-*` CSS 变量换肤、z 430、`player.queue/queueEmpty` 文案），TouchDrivingMode 头部队列按钮 + CarShell 驾驶页队列大按钮，点行切歌并自动收回；
  - i18n：`lab.carUi.exit` 同步 5 语言 + legacy en-US（parity 测试要求全量键一致）。
- **注意事项**：真机复测三项——①logcat 过滤 `[scan] 格式分布` 对比文件管理器计数；②车机壳三路退出（返回键分层/×按钮/手势=返回）；③两壳驾驶模式点队列→选曲→切歌；工作区仍含另一会话 31 个未提交文件（同步自动化 + codec 兜底 + net_guard），本轮改动与其同树共存、四项基线为共同验证结果；用户任务文本中的 Room/Fragment/MediaStore 白名单等原生 Android 假设在本栈不存在，按功能目标映射执行。
- **代码模块**：`src-tauri/src/library/{formats,scan,mod}.rs`、`src-tauri/src/player/builtin.rs`、`src/services/androidBack.ts`、`src/components/player/QueuePickOverlay.vue`（新）、`src/components/touch/TouchDrivingMode.vue`、`src/components/car/CarShell.vue`、`public/locales/*.json`、`src/i18n/legacy/en-US.json`

### 27. 全平台修复清单（Marvis 报告）P0 代码项施工——方案 A
- **工作内容**：执行用户上传的《TPlayer-2.0.6 全平台代码级分析与修复清单》方案 A——A-01 DSD query 残留、A-02 剩余（返回看门狗）、W-01/L-03 复核修正。
- **完成时间**：2026-12-08
- **验证结果**：`cargo test --lib` **321 passed / 0 failed**；`npx vue-tsc --noEmit` 0 错误；`npx vitest run` **236 passed / 29 files**；Kotlin 改动（MainActivity 看门狗）已于 2026-12-08 Android 构建编译验证通过（见 #30）。
- **落地明细**：
  - **A-01（DSD 筛选粘住，疑为用户「只显示 DSD」真根因）**：根因链 = `/dsd` 精选 redirect 产生 `/songs?format=dsd` → query 长期挂在 URL → 历史回退/再次进入反复触发同步。修复：`SongsView.syncFormatFromQuery` 改为**一次性消费**（应用筛选后立即 `router.replace` 抹除 format 参数，历史项永远干净）+ `onActivated` 非首激活时无参数即复位全库（首激活跳过，避免清掉刚应用的深链筛选）；`TouchShell.goHome` 的 isHome 分支补清 format 残留。`App.vue.handleRouteBack` 无需改动——源头 URL 已净，历史项不再携带残留。
  - **A-02（返回键卡死）**：`MainActivity` 新增 `backWatchdog`（postDelayed 800ms / 回调与 onFailure 均 removeCallbacks）——JS 崩溃/卡死导致 evaluateJavascript 永不回调时复位 in-flight，按键不再被永久吞掉；**dispatchBack 逐层 try/catch 经查已存在**（报告只看了 App.vue 注册处，误判为缺失）；CarShell 退出部分见 #26。
  - **W-01（网络根阻塞扫描）复核**：另一会话 `net_guard` 已完整实现报告处方（700ms TCP 连接超时 + 1600ms 探测总超时 + 10 分钟黑名单 + preprobe 预热 + 扫描入口根级整根跳过，探测在专用线程不阻塞 UI）——判定**已修复**；残余：不可达根无自动后台补扫，恢复后需手动重扫。
  - **L-03（Linux 红测试）**：`without_junk_retains_normal_paths` 补 `MAIN_SEPARATOR` 分隔符适配（`junk_directories_are_excluded` 已由另一会话修复，见 #25 前置改动）。
- **未做（按用户指令暂缓 / 需密钥）**：A-05 合规改造——**用户 2026-12-08 拍板「先不动」**，维持 `MANAGE_EXTERNAL_STORAGE` 现状；M-01 macOS 签名/公证（需 `APPLE_TEAM_ID/APPLE_ID/APPLE_PASSWORD` 环境变量与账号）；X-07 磁盘 `website.zip` 清理（用户文件，未动）。
- **注意事项**：报告基于已提交代码走查，A-02 的 CarShell 部分、W-04 codec NULL、X-07 gitignore 三项已被本轮/另一会话未提交改动覆盖（见 #25/#26），勿重复施工；报告的 P1/P2 批次未启动。
- **代码模块**：`src/views/SongsView.vue`、`src/components/touch/TouchShell.vue`、`src-tauri/android/MainActivity.kt`、`src-tauri/src/library/scan.rs`

### 28. 全平台修复清单（Marvis 报告）P1 批次施工——11 项代码落地
- **工作内容**：执行报告 §9 P1 表中可代码落地项：W-02、W-03、W-04（核验）、L-04、L-05、A-03、A-04、A-07、A-build（minSdk 部分）、X-03、X-06。
- **完成时间**：2026-12-08
- **验证结果**：`cargo check --lib` exit 0；`cargo test --lib` **323 passed / 0 failed / 2 ignored**（含新增 `prune_junk_tracks_removes_recycle_bin_rows`、`upsert_track_rejects_junk_path` 2 测）；`npx vue-tsc --noEmit` 0 错误；`npx vitest run` **236 passed / 29 files**；`tauri.conf.json` / `tauri.windows.conf.json` JSON 解析通过。**A-03/A-07 Kotlin 改动已于 2026-12-08 Android 构建编译验证通过（见 #30）。**
- **落地明细**：
  - **W-03（垃圾目录过滤下沉 + 死曲目巡检）**：`upsert_track` 入库守卫（任何写入入口拒绝 junk 路径）+ `LibraryStore::open` 启动巡检 `prune_junk_tracks`（SELECT 全表路径过 `is_junk_path` → 事务内级联 `cascade_remove_track`；幂等，失败不阻断启动）。存量 `#recycle` 等死曲目清零验收达成。按仓库既有模式用幂等巡检替代「DB 版本号 +1」。
  - **W-04（codec NULL）**：查实**另一会话已完整实现**（`scan.rs` 入库时 `codec_from_format(format)` 兜底 + `db.rs` 存量 `codec IS NULL` 回填），零改动核验通过。
  - **L-04（垃圾过滤收进发现阶段）**：剪除逻辑移入 `scan_linux::discover_files_checked` 遍历本体（junk 子树不入栈），修复 `scan.rs:1583` 轻量入库入口漏包；调用方 `without_junk` 包裹保留为双重防护。新增 Linux 单测 `junk_dirs_pruned_during_discovery`——**本机无 x86_64-unknown-linux-gnu 交叉 gcc，scan_linux 改动待 Linux 构建/CI 编译验证**。
  - **L-05（Wayland 全局快捷键）**：新增 Rust 命令 `commands::app::session_is_wayland`（XDG_SESSION_TYPE/WAYLAND_DISPLAY/GDK_BACKEND 判定）→ `main.ts` 挂载前 `applySessionCapabilities` 校正新能力 `PlatformCaps.systemShortcuts` → `useGlobalShortcuts` 跳过注定失败的注册 → 设置页 `shortcuts.systemUnavailable` 说明（5 语言 + legacy 全同步）。**刻意不改 `globalShortcuts` 本值**——它门控的是应用内快捷键 UI/CommandPalette，置 false 会误伤（报告处方的等价实现，语义按实际消费者校正）。
  - **A-03（Saf 目录保留/不误删/并集）**：`SettingsView.scanNow` 删除「同步缺失即 `removeLibraryDir`+`forgetTree`」误删路径（移除只走用户显式按钮）；`SafPlugin.syncAll` 对 `describeLocalDir=null` 的暂不可读目录返回 `unreadable:true` 条目不再丢弃；`android_import_local_dirs` 改 `(localDirs()+saved).distinct()` 并集，不再整表覆盖。**Kotlin 与前端改动待下次 tauri android 构建编译验证**。
  - **A-07（浏览器服务收敛）**：**用户拍板「调用方白名单」方案**——`MediaBrowserController.onGetRoot` 只放行自身 / system·root uid / 已知客户端（Android Auto gearhead、CarLife 系），其余返回 null 拒绝绑定，被拒包名写 carDiag 日志便于追加白名单。**待 Kotlin 构建验证**。
  - **A-04（能力表显式无独占/DoP）**：`PlatformCaps` 新增 `exclusiveOutput`/`dopOutput`（Android 恒 false、桌面 true），LabView `canSelectOutputMode` 从散落 `!isAndroid()` 改读能力表；Android 本就无独占开关（验收达成），后端 `alsa_exclusive` 占位恒回退共享不变。
  - **A-build（minSdk 对齐）**：`tauri.conf.json` `bundle.android.minSdkVersion` 24→28（与 gen Gradle 实际值一致，FFmpeg 预编译要求 API 28）。**x86_64 ABI 暂缓**：仅有 `ffmpeg-prebuilt/arm64-v8a`，`build-android.ps1` 明确防「构建成功但产物不含 ABI」的假成功——需先做 x86_64 FFmpeg 预编译与脚本参数化。
  - **X-03（resources 按平台条件化）**：`bundle.resources`（Windows ffmpeg bin）从基础配置迁至新建 `src-tauri/tauri.windows.conf.json`（Tauri 平台配置自动合并）；`build-win.ps1` 校验改为平台文件优先、兼容基础配置；`build-android.ps1` 临时移除与 `build-macos.sh` `delete resources` 变为无害 no-op；CI `ci-build.yml` 的 `delete` 同样无害。
  - **X-06（assetProtocol scope）**：`app.security.assetProtocol.scope` 增 `/storage/**`（覆盖 `/storage/emulated/0` 与 SD 卡卷），SAF 曲目封面可经 asset 协议读取。
- **P1 剩余未做**：L-02+M-02（MPRIS/Now Playing——需 Linux/macOS 运行验证条件，体量大另行评估）、X-04+M-03（分平台更新清单）、A-build x86_64（见上）。
- **阻塞项**：M-01 需 `APPLE_*` 密钥；A-05 用户拍板暂缓；X-07 用户文件勿动。
- **注意事项**：~~Kotlin 改动（SafPlugin/MediaBrowserController）未经编译验证~~ → **2026-12-08 Android 构建 exit 0 已验证**（见 #30）；scan_linux 改动仍待 Linux CI 编译验证（本地无 x86_64-linux-gnu 交叉 gcc）；工作区三来源改动共存，同文件编辑前先 Read 实际文本。
- **代码模块**：`src-tauri/src/library/{store,scan,scan_linux}.rs`、`src-tauri/src/commands/app.rs`、`src-tauri/src/lib.rs`、`src-tauri/android/saf/SafPlugin.kt`、`src-tauri/android/media/MediaBrowserController.kt`、`src/{utils/platform.ts,main.ts,composables/useGlobalShortcuts.ts,views/{LabView,SettingsView}.vue,services/androidLibrary.ts,lab/registry.ts}`、`src-tauri/tauri.conf.json`、`src-tauri/tauri.windows.conf.json`、`scripts/build-win.ps1`、`public/locales/*.json`、`src/i18n/legacy/en-US.json`

### 29. 全平台修复清单（Marvis 报告）P2 批次施工——6 项收口
- **工作内容**：执行报告 P2 表可落地项——W-05、W-06、A-06（核验）、A-09、X-07、X-08（核验）。
- **完成时间**：2026-12-08
- **验证结果**：`cargo check --lib` exit 0；`cargo test --lib` **323 passed / 0 failed / 2 ignored**；`npx vue-tsc --noEmit` 0 错误；`npx vitest run` **237 passed / 29 files**（新增 W-06 snapshot 单测）。**A-09 的 Kotlin 删除/manifest/gradle 改动已于 2026-12-08 Android 构建验证通过：gradle 无 media3 依赖全量编译 exit 0、APK 清单无 Media3 条目、apksigner Verifies（见 #30）。**
- **落地明细**：
  - **W-05（封面火焰式重复解码）**：Rust `commands/library.rs` 新增按 key 的 **singleflight**（`cover_inflight` 飞行锁 + `CoverFlightGuard` Drop 清理 + 拿锁后双重检查缓存），覆盖 `library_cover`（曲目键）与 `load_group_cover_path`（专辑/艺术家键）——歌曲列表同专辑多曲目并发 miss 时只解析一次，其余等锁读缓存。前端 inflight 去重与负缓存、Rust 内存/磁盘负缓存经查已存在，本轮只补并发去重缺口。
  - **W-06（played_ms 非实时落盘）**：`utils/syncResume.ts` 给每次播放生成**稳定 event_id** 并新增不收口的 `snapshot()`；`stores/player.ts` 每 5s 在播放中用同一 event_id 幂等上报（completed=false，不参与冷却判定），`pagehide` 时尽力收口；`services/lab.ts` 与 Rust `sync_resume_record_play` 增加可选 `event_id` 参数（缺省后端生成）。强杀最多丢 5s，最终收口复用同一行不产生多余事件。
  - **A-06（悬浮窗按需申请）**：查实现状**已符合**——`requestPermission` 仅在用户开启悬浮歌词功能（`lab/features/floating-lyrics.ts`）或设置页显式点「授权」按钮时跳转系统设置，启动时无任何提前申请，零改动核验通过。
  - **A-09（Media3 残留收口）**：**用户拍板删除**。删 `src-tauri/android/media/Media3LibraryService.kt` 与 gen 副本（回收站可恢复）；`sync-android-sources.ps1` 移除 manifest 注入块与同步文件清单条目（改注释说明）；gen `build.gradle.kts` 移除 `media3-session/common` 依赖；gen `AndroidManifest.xml` 移除服务条目。车机浏览统一由框架版 `MediaBrowserController` 承担（A-07 白名单）。承诺中的「SDK>=30 动态 enable」代码从未存在，服务永远 enabled=false，删除无功能损失。
  - **X-07（仓库卫生）**：**用户批准后**删除 12 个构建日志/NSIS 文本（android-build.log、build-apk-*.log×3、build-win-*.log×2、cargo-build-lab.log、nsis-*.txt×5）与保留名文件 `nul`（经 `\\?\` 扩展路径删除）；全部为 .gitignore 覆盖的工作区产物，git 历史不受影响；`website.zip`（102MB 用户文件）**未动**。
  - **X-08（正面项核验）**：全仓 `todo!()/unimplemented!()/unreachable!()` **0 命中**，报告结论成立，「占位即显式 Err」约定保持。
- **P2 剩余未做（需硬件/运行环境）**：L-01/M-04（ALSA 独占/CoreAudio Hog 真实现）、DoP（wasapi 接 DopPacker）、ASIO（接引擎）——均需真实声卡验证；L-02+M-02（MPRIS/Now Playing）、X-04+M-03（分平台更新清单）仍待评估；M-01 需 APPLE_* 密钥；A-05 用户拍板暂缓。
- **注意事项**：A-09 删除后下次 Android 构建需关注 media3 依赖移除是否彻底（若 gradle 报 unresolved media3 符号说明还有引用点）；X-07 文件已物理删除，HANDOVER 早前条目引用的构建日志路径已不存在。
- **代码模块**：`src-tauri/src/commands/{library,sync_resume}.rs`、`src/utils/{syncResume.ts,syncResume.test.ts}`、`src/stores/player.ts`、`src/services/lab.ts`、`scripts/sync-android-sources.ps1`、`src-tauri/gen/android/app/{build.gradle.kts,src/main/AndroidManifest.xml}`、（已删）`src-tauri/android/media/Media3LibraryService.kt`

### 30. 全平台修复清单 X-04 分平台更新清单（管道落地）+ Android 构建验证
- **工作内容**：报告 P1 剩余项 X-04——updater endpoint 平台文件化；M-03 评估；后台 Android 构建验证 P1/P2 的 Kotlin 改动。
- **完成时间**：2026-12-08
- **验证结果**：
  - **Android 构建 exit 0**（`build-android.ps1 -SkipSiteSync`，日志 `build-android-verify-p1p2.log`）：`SafPlugin.kt`、`MediaBrowserController.kt` 同步并编译通过（**#28 A-03/A-07 的 Kotlin 改动编译验证通过**）；**A-09 删除生效**——gradle 无 media3 依赖仍全量通过、sync 脚本不再注入、`aapt dump xmltree` 确认 APK 清单只含 `MediaBrowserController` 无 Media3；产物 `TPlayer.apk` 52.2 MB（较删 Media3 前 52.8 MB 减 ~0.6 MB），apksigner Verifies（v2、CN=TPlayer 生产证书）。
  - vue-tsc 0；配置 JSON 解析 OK；改过的三个 .ps1 全部 PS5 parse OK。
- **落地明细**：
  - **endpoint 平台文件化**：`tauri.conf.json` endpoints 改 `latest-{{target}}.json` 优先 + `latest.json` 回退。已核 tauri-plugin-updater 2.13.1 源码：端点按序尝试、非成功状态码继续下一端点；`{{target}}`=OS 名（windows/darwin/linux）；清单为 platforms map，缺平台键报 TargetNotFound 不会误装其它平台产物。**旧客户端只编译了 `latest.json` 端点，完全不受影响**；新 Windows 客户端在平台文件未上传前自动回退 latest.json。
  - **官网同步脚本**：`sync-site-downloads.ps1` 在产出 `latest.json` 后同步产出 `latest-windows.json`（内容一致），并补 UTF-8 BOM（原文件缺失，PS5 按 GBK 读中文注释会解析失败；兄弟脚本均有 BOM），PS5 parse 验证通过。
  - **M-03 评估（不开能力开关）**：Linux 仅分发 DEB 而 Tauri updater 仅支持 AppImage——需先补 AppImage 打包通道；macOS 需 `latest-darwin.json` 生成 + 真机验证（并关联 M-01 Apple 签名）。`PLATFORM_CAPS.updater` 维持 Windows-only，评估结论写入 `platform.ts` 注释。
- **注意事项**：下次发布人工上传官网 `/downloads/` 时需同时带上 `latest-windows.json`；mac/Linux 清单就绪前勿打开其 updater 能力。
- **代码模块**：`src-tauri/tauri.conf.json`、`scripts/sync-site-downloads.ps1`、`src/utils/platform.ts`、`.github/workflows/release.yml`（未改，网站 bundle 步骤经 sync 脚本自动带出平台文件）

## 二、进行中的工作项

### 播放次数续播 · 阶段 2/3（阶段 1 数据层已完成，见 #32；阶段 2 已完成，阶段 3 进行中，见 #202）
- **工作内容**：阶段 2 把排序键接入 `shuffle.rs`（deferred 排列）+ `handle.rs` 两个累加入口（播完 played+1 / 主动跳过 skip+1，不可混）；阶段 3 Snapshot/Offer/Package DTO 携带四元组、接收端用 `merge_playback_stats` 合并。
- **当前进度**：阶段 2 已完成（`shuffle.rs` stats 排序键 + `handle.rs` 播放/跳过累加入口，335 passed / 0 failed）；阶段 3 进行中——给 `HandoffTrackDto` / `PlaybackSnapshotDto` / `ResumeOfferDto` / `HandoffPackageDto` 新增 `stats` 字段，发送端查询并填充，接收端合并。
- **关键节点**：文档 4.8 风险点——`shuffle.rs` deferred 排列、`handle.rs::next_index` 自定义窗口到尾即停、`play_events` 收口、`track_identity` 的 canonical_id，任一处边界没对齐可能队列回绕小循环。
- **注意事项**：`stats` 字段用 `Option` + `#[serde(default)]`，保持与旧版对端兼容；绝不读对端文件路径。
- **代码模块**：`src-tauri/src/sync/session.rs`、`src-tauri/src/commands/sync.rs`、`src-tauri/src/sync/peer.rs`、`src/types/player.ts`

### Linux 独占输出提示「DSD 输出失败」· 路线 A 已交付，Windows DoP 已修复（见 #18、#199）
- **工作内容**：路线 A（消除用户可见的「DSD 输出失败」报错，开关诚实禁用）已交付；Windows DoP 无法开启已修复——`wasapi_exclusive.rs::dop_supported()` 从恒 `false` 改为基于 `asio::is_available()` 的真实判定，系统有可加载 ASIO 驱动时前端 DSD/DoP 开关可开启，实际 DoP 输出走 ASIO 回调。路线 B（真做 ALSA 独占 + DoP 直推，`alsa_exclusive` Phase 3；Linux/macOS `dop_supported()` 仍恒 `false`）仍未开始，需用户单独批准后才开工。
- **当前进度**：`cargo check` 通过；`cargo test --lib` 335 passed / 0 failed / 2 ignored。Windows `dsd_supported` 可随 ASIO 可用性动态判定；Linux ALSA 独占仍是占位；macOS CoreAudio hog 仍是占位。
- **关键节点**：`player/dsd.rs`、`player/asio.rs` 已在 `player/mod.rs` 声明并参与编译；`wasapi_exclusive.rs::dop_supported()` 已改为真实判定；剩余 `alsa_exclusive.rs`（Linux）和 `coreaudio_hog.rs`（macOS）的 `dop_supported()` 仍恒 `false`，若要开启需先接通对应平台的独占渲染 + `DopPacker` 帧填充。
- **注意事项**：接通顺序建议 ①把平台独占渲染线程填 DoP 帧（`DopPacker::pack` + `DopRing`）→ ②把对应平台的 `dop_supported()` 改为「独占已生效 或 ASIO 可用」的真实判定 → ③补 `OutputStatus.dsdRate/device/dop` 三个前端已在读、Rust 尚未提供的字段。
- **代码模块**：`src-tauri/src/player/{alsa_exclusive,coreaudio_hog,wasapi_exclusive,dsd,asio,exclusive_sink,engine}.rs`、`src-tauri/src/commands/player.rs`

### Linux 打包修复的收尾目检（代码已完成，见已完成 #17）
- **工作内容**：`tplayer.desktop` 主入口 + 覆盖安装/卸载路径已在包内验证，**唯一未闭环的是用户本机装包后的 Dock 图标目检**（本机无免密 sudo，无法代跑）。
- **当前进度**：等待用户执行 `sudo apt install /home/chris/tools/tplayer_2.0.6_amd64-2026-12-07-dock.deb` 并重启应用；命令与免 sudo 预验证办法见 #17 注意事项 1/2。
- **若目检仍失败**：先确认 `ls /usr/share/applications/tplayer.desktop` 存在、`WAYLAND_DEBUG=1 tplayer 2>&1 | grep set_app_id` 仍报 `tplayer`，再考虑 `desktop-file-validate` 与 GNOME 缓存（注销会话）。
- **代码模块**：同 #17。

### 桌面端性能优化 · 后续批次（批次二起，已完成 search memoize 与封面缓存 LRU，见已完成 #36）
- **工作内容**：延续「桌面端（含 Windows、Linux）性能、加速优化」总目标。批次一（watcher 增量同步 + 前端刷新合帧）已交付，见已完成 #8。批次二中 search `LIKE` memoize 与封面缓存 LRU 已完成（#36），其余候选尚未开工。
- **当前进度**：批次二剩余候选——多数需先做性能剖析（profiling）再动手，或有较高回归风险，需逐项评估。
- **候选路线（按风险/收益）**：
  - `library.ts` 的 `allTracks`/`tracks` 由 `ref` 改 `shallowRef`：收益大但**高风险**——须同步改造 `patchTrackMeta`/`patchNetworkTrackMeta`（原就地改对象属性不再触发响应），且该路径**无单测覆盖**，改后需人工回归元数据编辑/网络曲目。**须经用户确认后再改**，暂不动。
  - 派生缓存（`tracksByAlbumId`/`artistByNameMap` 等）按版本号门控重建，避免无关变更连带全量重算。
  - `LibraryStore::open` 内 `backfill_fts` / `ANALYZE` / mojibake 修复延后到首帧之后（启动提速），属较大重构。
  - **`Cargo.toml [profile.release]` 的 `opt-level="s"` 调高**：纯提速，但增大产物体积，且直接影响 **Windows release 打包**——按隔离约束**须经用户确认后再改**，暂不动。
- **注意事项**：每落地一项均须过四项验证基线（`cargo check` / `cargo test --lib` / `npx vue-tsc --noEmit` / `npx vitest run`）；勿影响 Windows 打包环境。
- **代码模块**：`src/stores/library.ts`、`src-tauri/src/lib.rs`（setup/open）、`src-tauri/src/library/{store,db}.rs`、`src-tauri/Cargo.toml`（`[profile.release]`）

> 按维护机制：新工作启动时在此处新增条目并记录初始状态；完成后立即迁移至上方「已完成」。

---

## 三、未开始的待办工作项

### 1. 同步模块双机实测验证
- **工作内容**：两台真实设备跑通完整链路：UDP 发现 → 配对确认 → 加密会话 → 快照推送 → 跨设备续播接管 → 冷却延后 → 二维码交接。
- **当前进度**：未开始（自动化测试已全绿，缺真机验证）。
- **关键节点**：双端需同局域网、均开启 `sync-resume` 实验开关；广播被阻断时用单播探测（`sync_probe_peer`）兜底。**本轮新增两个必须覆盖的场景**：①两端**重启后**不点「开启发现」也应自动广播并重连（`sync_autostart`）；②启动 120 秒窗口外对端切歌应出现**轻提示**而非静默停播，且实验室「可接管的播放」行可再次打开接管弹窗。
- **注意事项**：改动本模块后必须重跑 `cargo test --lib` 与前端 vitest；Windows 防火墙可能拦截 UDP 3100 段端口。
- **代码模块**：`src-tauri/src/sync/`、`src/views/LabView.vue`（设备配对 / 接管入口 UI）、`src/App.vue`（事件监听与启动恢复）、`src/stores/syncPrompt.ts` + `src/components/sync/SyncPromptHost.vue`（弹窗）

### 2. 应用市场上架（改投其他市场）
- **工作内容**：将 2.0.6 正式签名 APK 发布到应用市场。
- **当前进度**：未开始（阻塞解除待决策）。
- **关键节点**：荣耀平台已确认关闭个人开发者安卓上架通道（"仅支持创建应用后进行 SDK 及服务接入"，账号为个人认证，开发者 ID 110000283534）；用户已决定改投其他市场，**具体平台待用户选定**。
- **注意事项**：隐私政策已就绪可复用；上架素材（图标/截图/介绍）已有全套。
- **代码模块**：`packaging/`、`site/releases.json`、`scripts/build-*`

### 3. 2x5 歌词桌面组件、曲目列显隐
- **工作内容**：新增 2x5 网格歌词桌面组件；曲目列表列的用户自定义显隐。
- **当前进度**：未开始（无 2x5 相关代码；宽度逐级收列已完成，见下）。
- **关键节点**：桌面组件走 workspace 独立窗口模式（见 `windowLayout.ts`）；列显隐可参考 `TrackListHeader.vue` 现有列定义。
- **注意事项**：宽度自适应收起「格式/专辑/时长/艺术家」列已完成，与本项的"用户手动显隐"是两回事，勿混淆。
- **代码模块**：`src/lab/workspace/`、`src/components/library/TrackList{,Header,Row}.vue`、`src/composables/useWidgetLyricsPrefs.ts`

### 4. Linux 侧 `cargo test --lib` 三个既有失败
- **工作内容**：让 Linux 主机上的全量 `cargo test --lib` 也达到「四项全绿」，而不是只在 Windows 上绿。
- **当前进度**：未开始（本轮 #17 只是识别并记录，未改动这两个模块）。
- **关键节点**：
  - `library/scan.rs::tests::junk_directories_are_excluded` / `without_junk_retains_normal_paths`：断言 `Y:\#recycle\…`、`E:\$RECYCLE.BIN\…` 是垃圾路径，但 Linux 下 `\` 不是路径分隔符，整串变成一个 segment，`is_junk_path` 判不出来 → 需按平台拆分断言或让 junk 判定同时识别反斜杠形态；
  - `library/scan_linux.rs::tests::summary_none_when_no_errors`：断言摘要含 `/mnt/a`，而 `scan_error_summary`（scan_linux.rs:131-146）只拼 `[{why}]`、不输出路径 → 二者取其一（建议实现补路径，用户才知道哪个目录没权限）。
- **注意事项**：改 `scan.rs` 的 junk 判定会影响 Windows 扫描行为，务必用平台门控，勿让 Windows 侧误伤。
- **代码模块**：`src-tauri/src/library/scan.rs`（`is_junk_path`/`without_junk` + 两个用例）、`src-tauri/src/library/scan_linux.rs`

---

## 四、通用注意事项

1. **提交/推送须用户明确要求**（2026-12-07 状态已更新）：用户要求「同步至 Gitee」时已执行全量本地提交（`62838a0`）与 Gitee 快照推送（main `6079f10`），同步模块代码已入库、工作区干净；日常仍遵守——未经用户明确要求不主动提交/推送。
2. 组件窗口已切为独立模式（避免合并吞内容），勿回退合并逻辑。
3. 实验室开关统一走 `lab.setEnabled` 落库；新增功能勿只改 UI 不写 store。
4. 验证命令基线：`cargo check`（cwd `src-tauri`）、`cargo test --lib`、`npx vue-tsc --noEmit`、`npx vitest run` —— 四项全绿方可宣告完成。**Linux 主机例外**：`cargo test --lib` 全量当前有 3 个与本轮工作无关的既有失败（见未开始待办 4），宣告全绿时须分别列出「全量」与「本次相关子集（如 `sync::`）」两个数字，勿把 304/3 写成 0 失败。
