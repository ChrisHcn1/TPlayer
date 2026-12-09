# TPlayer (v2)

> 桌面音乐播放器 TPlayer 的**下一代重设计版本**，与旧版 `TPlayer` 完全隔离、可共存、不互相覆盖。
> 旧版保持可用，待 v2 稳定后再进行版本迭代替换。
>
> 许可：**GPL-3.0-only** · [LICENSE](./LICENSE) · 公开路线图：[ROADMAP.md](./ROADMAP.md)

- 目标平台：Windows / macOS / Linux（桌面）
- 技术栈：Tauri 2 + Vue 3 + TypeScript + Pinia + Rust
- 当前阶段：**M0 项目骨架与架构设计**（不含业务实现，不执行 `npm install` / `cargo build`）

## 与旧版的关系

| 项目 | 旧版 | v2（本仓库） |
|---|---|---|
| 仓库/目录 | TPlayer` | `TPlayerNext` |
| 版本线 | 1.x | 2.x |
| 前端形态 | 单体 `App.vue`（8985 行） | 分层 + Pinia，强制组件拆分 |
| 播放后端 | rodio 与外部 `ffplay` 进程双引擎并行 | 统一 `Player` 接口 + 可替换 Engine 后端 |
| Rust 结构 | 单文件最大 2420 行 | 按 `commands/player/library/lyrics/update` 拆分，单文件 ≤ 800 行 |
| 在线能力 | 与本地逻辑交织 | 独立可开关模块，默认不向外部发送本地库信息 |
| 权限 | `fs` / `assetProtocol` 全盘 `**/*` | 收窄到音乐库目录白名单 |
| FFmpeg | 约 240MB 全量随包分发 | 分场景策略（见 ARCHITECTURE.md §11） |

**对外身份保持一致**：应用名 `TPlayer`、窗口标题、关于页品牌、支持的文件关联格式（mp3/flac/wav/aac/ogg/m4a/wma/dsf/dff）与旧版相同；
**可共存命名**：`productName` / `identifier` / 安装包文件名均与旧版不同，详见 [命名与共存方案](#命名与共存方案)。

## 命名与共存方案

| 项 | 旧版取值 | v2 取值 | 共存说明 |
|---|---|---|---|
| `productName`（安装名/开始菜单/注册表） | `TPlayer` | **`TPlayer`** | 对外名称已统一为 TPlayer |
| `identifier` | `D57E920A.TPlayer` | **`com.tplayer`** | 命名空间不同，MSIX/注册表不冲突 |
| 窗口标题 / UI 品牌 | `TPlayer` | **`TPlayer`**（保持一致） | 用户感知上仍是 TPlayer |
| 应用数据目录 | `%APPDATA%\TPlayer` | **`%APPDATA%\com.tplayer`** | 曲库/设置/缓存隔离（升级时自动迁移旧 TPlayer Next 数据） |
| NSIS 安装包 | `TPlayer_1.0.4_x64-setup.exe` | **`TPlayer_2.0.0_x64-setup.exe`** | 文件名与安装路径均不同 |
| MSIX 包 | `D57E920A.TPlayer_1.0.6.0_x64.msix` | **`com.tplayer_2.0.0.0_x64.msix`** | 商店包身份独立 |
| 文件关联扩展名 | mp3/flac/wav/... | **与旧版相同** | 两版均注册为候选打开方式；v2 **不主动抢占系统默认**，由用户在「打开方式」中选择 |

> 说明：Windows 上同一扩展名的「默认应用」全局唯一。v2 安装时仅注册候选处理程序（`FileAssociations`），不写入 `UserChoice` 强制默认，避免影响旧版既有行为。

## 目录速览

```
TPlayerNext\
├── ROADMAP.md             # 公开路线图（已发布 / 进行中 / 计划）
├── docs/                  # ARCHITECTURE / DESIGN / ROADMAP / PROJECT-STATUS 等文档
├── index.html  package.json  vite.config.ts  tsconfig*.json
├── src/                   # 前端：views / components / composables / stores / services / types
├── src-tauri/             # 后端：commands / player / library / lyrics / cover
├── public/locales/        # 多语言
└── bin/                  # 随安装包分发的运行时工具（ffmpeg/ffprobe）
```

## 开发

```bash
npm install
npm run tauri dev      # 桌面开发（Vite 端口 3100 + Rust 热重启）
npm run typecheck      # 仅前端类型检查
```

## 打包与发布（Windows）

产物为 NSIS 安装包，同时内置应用内自动升级（Tauri Updater + minisign 签名）。

**一次性准备：签名密钥**

```bash
npm run tauri signer -- generate --ci -w src-tauri/.tauri-signing/TPlayerNext.key -p "<密码>" -f
```

- 公钥（`.key.pub` 内容）写入 `src-tauri/tauri.conf.json` 的 `plugins.updater.pubkey`；
- 私钥目录已在 `.gitignore` 中，**切勿入库、切勿丢失**（丢失后无法签发可被旧版本接受的升级包）。

**本地打包**

```powershell
$env:TAURI_SIGNING_PRIVATE_KEY = "src-tauri/.tauri-signing/TPlayerNext.key"  # 私钥内容或路径
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = "<密码>"
npm run build:win
```

产物位于 `src-tauri/target/release/bundle/nsis/`：`*-setup.exe`（安装包，
同时也是自动升级包）与 `*-setup.exe.sig`（minisign 签名）。
配置开关：`tauri.conf.json` 的 `bundle.createUpdaterArtifacts`。

**FFmpeg / 依赖组件（随 2.0.4 起独立分发）**

2.0.4 起 **主安装包不再内置 ffmpeg/ffprobe/sacd_extract**，改为独立可选依赖包（`tplayer-deps-windows-x86_64-<ver>.zip`），作为 Release 附件与主程序同步发布。主包由此从 ~470MB 降到 ~20MB；依赖包安装到公共目录（应用数据目录外的 `deps/packs/<版本>`），覆盖安装 / 卸载不删除，更新自动复用。MSIX / Store 渠道仍内置（沙箱不允许运行时下载包外二进制）。

> 仅在完全没有预编译库、只做纯逻辑编译时才用 `--no-default-features` 关闭 `ffmpeg-decode`；Android 发布构建必须保留此 feature。

**GitHub Releases 发布（自动）**

1. 在仓库 Settings → Secrets and variables → Actions 配置
   `TAURI_SIGNING_PRIVATE_KEY`（私钥字符串）与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`；
2. `plugins.updater.endpoints` 已指向
   `https://tplayer.gleckes.cn/downloads/latest.json`（官网自托管，签名公钥内置不变）；
3. 推送版本标签：`git tag v2.0.1 && git push origin v2.0.1`。

GitHub Actions（`.github/workflows/release.yml`）会自动构建、签名、
生成 `latest.json` 并创建 Release（草稿，确认后发布）。

**同步升级清单到官网（关键）**：Release 产物里的 `latest.json` 安装包 URL 指向 GitHub，
需运行 `pwsh -NoProfile -File scripts/sync-site-downloads.ps1`，它会把 URL 改写为官网
`/downloads/` 直链，并把 `latest.json` + 安装包 + `.sig` 整理到 `site/downloads/`。
把该目录上传到官网服务器的 `/downloads/` 后，应用启动即会从官网检查更新。
若官网清单暂未就绪 / 检查失败，设置 → 更新页提供官网与网盘的手动下载入口。

> Windows 下运行 `scripts/build-win.ps1` 需文件保存为带 BOM 的 UTF-8
>（Windows PowerShell 5.1 对无 BOM 脚本按 ANSI 解析，中文注释会导致语法错误）。

> 三处版本号发布前保持一致：`package.json` / `src-tauri/Cargo.toml` /
> `src-tauri/tauri.conf.json`。

## 打包与发布（Linux，DEB）

产物为 Debian/Ubuntu 原生 `.deb`（dpkg 原生工具链，不依赖第三方打包技术）：

```bash
./scripts/build-deb.sh                 # amd64/arm64，默认前缀 /usr，版本取 package.json
sudo ./scripts/install-deb.sh          # 安装（apt 自动解析依赖）
sudo ./scripts/uninstall-deb.sh        # 卸载（purge，保留用户数据）
```

安装后命令为 `tplayer`（包名 `tplayer`，桌面入口 `com.tplayer.desktop`）。

**FFmpeg 运行时依赖（Linux）**

Linux 侧 FFmpeg 不能使用 `bin/` 下的 Windows 版 `ffmpeg.exe`。二选一：

1. **随包分发（推荐，用户零配置）**：把 Linux 版静态构建放到 `bin/linux/`
   （`ffmpeg` + `ffprobe` 两个 ELF 文件）——

   ```bash
   ./scripts/fetch-linux-ffmpeg.sh     # 自动下载静态构建并校验 ELF/架构/解码器
   ```

   `build-deb.sh` 检测到该目录即默认随包分发（安装到 `/usr/lib/tplayer/bin`），
   覆盖 ape/wv/tta/dsf/dts/aiff 等 rodio 原生格式之外的解码与时长探测
   （含封装于 .m4a 的 Apple Lossless）。开发期从源码树运行时，引擎沿可执行
   文件祖先目录查找 `bin/linux`，无需安装系统 ffmpeg。

   默认源为 PyPI 的 imageio-ffmpeg（内含 johnvansickle **完整**静态构建，
   经 pypi.org 可达），完全静态链接、无 glibc 依赖、各发行版直接运行，约 70MB。
   该构建含 `dff` 解复用器与 `dsd` 滤镜，因此 **DFF（DSDIFF）可正常解码播放**；
   引擎对 DSD 文件（dff/dsf）会自动注入 `ffmpeg -af dsd` 完成 DSD→PCM 转换
   （见 src-tauri/src/player/engine.rs 的 is_dsd_format / spawn_ffmpeg_decoder）。
2. **系统 ffmpeg**：不放置 `bin/linux` 时，DEB 自动 `Depends: ffmpeg`，
   由 apt 安装解决。

> `bin/linux/` 与其它运行时资源一样按需注入、默认不入库；需要随仓库分发时
> 再自行提交（注意体积约 130MB）。

## 文档索引

- [ROADMAP.md](./ROADMAP.md) — 公开路线图
- [docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md) — 架构与设计决策
- [docs/DESIGN.md](./docs/DESIGN.md) — 界面与交互设计基线
- [docs/ROADMAP.md](./docs/ROADMAP.md) — 内部里程碑与验收台账

## 许可

本项目以 **GPL-3.0-only** 发布，全文见 [LICENSE](./LICENSE)。

分发修改版时需遵守 GPL-3.0 的 copyleft 义务（提供对应源码、保留许可声明）。
第三方依赖仍各自遵循其原许可，清单见 [THIRD_PARTY_NOTICES](./THIRD_PARTY_NOTICES)。
