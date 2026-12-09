# 琥珀金界面（amber-ui）四端结构性布局实施计划

## Context
用户提供了 4 张「TPlayer 四端界面 Figma 结构交付包」设计稿（琥珀金+深灰设计语言），要求在实验室实现这套全新交互界面，且**绝不影响原界面**。现有实验室开关 `amber-ui` 已实现换色层（`src/skins/amber.ts` 令牌注入 + DSD 金徽标变量 + App.vue 挂钩 + 5 语言 i18n），但设计稿要求的结构性布局全部未做。用户已确认：**扩展现有 amber-ui 开关**、**四端全部实施**。

红线（最高优先级）：关闭 `amber-ui` 时原界面零影响——所有结构改动以 `isFeatureEnabled('amber-ui')` 条件渲染或独立 amber 组件实现；已确认 `isFeatureEnabled` 内部读 lab store ref，在 computed/渲染上下文中天然响应。

## 设计稿要点
- **Windows 桌面**：左侧「播放列表」分组（全部歌曲/DSD 精选/通勤）；列表上方格式筛选芯片（全部/DSD/FLAC/MP3/收藏，带计数）；列表格式列（76px，DSD 金 chip）；底部播放条
- **桌面歌词开关**：播放条独立开关（floating-lyrics 已毕业，直接调 API）
- **Web/平板双栏**：宽屏右侧常驻「正在播放」栏，窄屏折叠
- **移动端**：底部 4 tab（音乐库/发现/搜索/设置）、卡片网格曲库主页、卡片式正在播放页（深灰底+淡金辉光、圆角封面卡、金色 DSD 2.8MHz 徽标、金色大播放键、带标签工具行）
- 金色只用于音质徽标+当前播放；Token #121417/#D8A23A 已在 amber.ts 实现

## 实施步骤（按依赖序）

### P0 基础设施
1. **新建 `src/composables/useAmberUi.ts`**：`computed(() => isFeatureEnabled('amber-ui'))` 统一判定入口。
2. **新建 `src/composables/useFormatChip.ts`**：纯函数 `matchFormatChip(track, chip)`、`formatLabel(track)`（dsf/dff/isSacd→'DSD'，否则 format.toUpperCase()）、`dsdRateLabel(track)`（从 PlayerBar L87-93 迁出 `sacdDsdRate ?? sampleRate → 2.8MHz` 逻辑）。
3. **`src/router/index.ts`**：追加 `/dsd` → redirect `/songs?format=dsd`（meta: nav='playlists', titleKey='nav.dsdPicks', icon='disc'）；`beforeEach` 守卫：amber 关闭时访问 /dsd 重定向 /songs。
4. **`src/composables/useNavGroups.ts`**：`buildSections()` 内加 amber 分支——把 nav==='playlists' 的项从 library 段挪入 playlists 段、追加 /dsd 项与用户歌单；关闭时分支不执行、空组被既有 filter 剔除，输出与现状一致。**不改 `src/i18n/nav.ts` 的 NAV_GROUPS 静态结构**（避免关闭时导航消失）。

### P1 桌面端
5. **`src/views/SongsView.vue`**：ListToolbar 与列表之间插入 `v-if="amberOn"` 的芯片行（CHIP_DEFS=['all','dsd','flac','mp3','fav']）；`formatFilter` ref 与 `route.query.format` 双向同步（watch + onActivated）；`displayedTracks` 追加谓词（dsd→classifyQuality==='dsd'、fav→isFavorite）；计数基于全库（不受关键词影响）。
6. **`src/components/library/TrackRow.vue` / `TrackListHeader.vue`**：根节点加 `track-row--amber`/`track-header--amber` 条件 class；Row 在专辑与时长之间插 `v-if="amberOn"` 格式单元格（DSD 用 `.track-row__format--dsd` 金 chip：`var(--q-dsd-bg/fg)`）；amber 类下覆盖 `grid-template-columns`（+76px）；≤720px 媒体查询加 amber 版（隐藏格式列、恢复原模板）。列随 TrackList 全局生效，无需逐视图接线。
7. **`src/components/player/PlayerBar.vue`**：桌面段 `.player-bar__side` 最前插 `v-if="amberOn"` 桌面歌词开关按钮——复用已核实的 `useFloatingLyrics()` API（`isOpen`、`toggleVisible`，src/lab/features/floating-lyrics.ts L82-190），图标 `captions`。DSD 采样率徽标已实现（令牌自动金色）。

### P2 触屏端
8. **`src/components/touch/TouchShell.vue`**（改动全部包 `v-if="amberOn"`）：
   - 底部导航 amber 分支渲染 4 tab（音乐库/发现 `/albums`/搜索/设置），nav 加 `touch-shell__nav--amber`（grid 4 列）；默认 5 入口分支原样保留
   - 页头加更多按钮（`openMore()` 已存在 L238，TouchMoreSheet 复用）
   - 迷你条补金色播放/暂停按钮（承接原 FAB 职能）
   - amber 且主页时渲染新组件 **`TouchHomeAmber.vue`** 卡片网格（全部歌曲/DSD 精选 `/dsd`/歌单 `/playlists`/搜索）
   - 播放页改为条件分支：`<TouchNowPlayingAmber v-if="amberOn">` 否则现有 `<TouchNowPlaying>`（L456）
9. **新建 `src/components/touch/TouchNowPlayingAmber.vue`**（props/emit 与 TouchNowPlaying 一致：`{open}`/`close`）。复用（照 TouchNowPlaying.vue 抄）：usePlayerStore/useLibraryStore/useLyricsStore、useTrackCover/useVolumeSlider/registerBackHandler(优先级 shellOverlay 勿加高)、ProgressBar/EqPanel/SignalChainPanel、内联工具面板逻辑。结构：深灰底+淡金辉光（amber.ts 增补 `--amber-glow`，仅 html[data-amber-ui] 作用域）、居中圆角封面卡（translateZ(0) 防车机卡顿）、金色 format chip+DSD 2.8MHz 徽标、金色大播放键、8 个带标签工具（键已核实全存在：nav.panel-lyrics/player.queue/player.sleepTimer/player.playbackRate/player.abLoop/player.volume/player.eqNonVolume/chain.shortTitle）。

### P3 Web/平板双栏（App.vue，回归面最高，最小侵入）
10. **`src/App.vue`**：复用已有 `amberUiOn`（L605）；`.app-shell__panel` 前插 `<aside v-if="amberUiOn && railVisible && !isPanelOpen" class="app-shell__amber-rail"><TouchSidePanel /></aside>`（直接复用 TouchSidePanel，不新建组件）；根 class 增补 `app-shell--amber`，≥1080px 时加第四列 `minmax(300px,30%)`（matchMedia+innerWidth 双保险，参照 TouchShell 写法），窄屏 railVisible=false 折叠（播放控制由常驻 PlayerBar 承载），右面板打开时让位隐藏。

### P4 i18n + 验证
11. **i18n 新增键**（5 语言 + legacy en-US 同步，parity 测试强制）：仅 2 个——`player.floatingLyricsToggle`、`amber.home.discoverDesc`（若卡片无副标题可省）。
12. **验证**：
    - `npm run typecheck` + `npm test`（217 个：mount.test、i18n parity）
    - 手工四端走查：**每个功能先验证「关闭 amber-ui = 界面与现状一致」再验证开启态**；重点回归：SongsView 关闭后无芯片行残留、TrackRow 七/八列切换、PlayerBar 按钮序、App.vue 五区网格（关→开→关各一次）、TouchShell 返回键分层

## 完成后打包
结构落地并验证后需重新打包：Android APK（`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-android.ps1 -SkipInstall`，后台）+ Windows 安装包（`npm run build:win`），同步 `website/downloads/`。注意：当前刚打完的 APK（54.9MB）只含换色层，不含本轮结构改造。

## 关键文件
- 改：src/composables/useNavGroups.ts、src/router/index.ts、src/views/SongsView.vue、src/components/library/TrackRow.vue、src/components/library/TrackListHeader.vue、src/components/player/PlayerBar.vue、src/components/touch/TouchShell.vue、src/App.vue、src/skins/amber.ts、public/locales/*.json ×5、src/i18n/legacy/en-US.json
- 新：src/composables/useAmberUi.ts、src/composables/useFormatChip.ts、src/components/touch/TouchNowPlayingAmber.vue、src/components/touch/TouchHomeAmber.vue
