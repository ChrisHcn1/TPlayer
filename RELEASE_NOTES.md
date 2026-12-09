# TPlayer v2.0.5 发布说明

- **发布日期**：2026-11-27
- **更新范围**：2026-11-12 至 2026-11-27（相对 v2.0.4 的累计变更）
- **平台**：Windows x64（`TPlayer_2.0.5_x64-setup.exe`）
- **应用标识**：`com.tplayer`
- **应用数据目录**：`%APPDATA%\com.tplayer`（与 v2.0.0 起一致，无需迁移）

## 本版重点

### 1. 音频链路与 DSP 全面升级

- 新增**真峰值限制器**：默认开启，阈值 -1 dBFS、Release 80 ms，覆盖原生、FFmpeg 与 SACD 播放链路；界面实时显示增益衰减与削波状态。
- 新增**DSP 预设与 A/B 对比槽**：把 EQ、限制器、ReplayGain、交叉淡化打包为整套预设，可一键无缝切换；内置参考 / 现场 / 通透等策略。
- 均衡器扩展至 6 种滤波器类型（lowShelf / highShelf / lowPass / highPass / notch / peaking），支持 Q 值调节与更多场景预设，并新增响应曲线显示。
- 新增**信号链面板**：展示输入、解码、EQ、响度、淡化、限制器、输出各节点状态，以及采样率、位深、输出设备和 bit-perfect 判定；无法确认的项目显式标注为 Unknown。
- 新增逐样本淡入淡出，替代原 `Sink::set_volume()` 的 5 ms 台阶，消除低端设备 / 车机切歌时的调制噪声。
- 新增自适应性能降级与按曲目学习：弱 CPU 上自动降低管线开销，并按曲目签名预判档位、逐步试探恢复。
- 新增桌面端**输出设备枚举与无缝切换**，并持久化选择。
- 交叉淡化支持 equalPower / equalGain / fast 曲线；ReplayGain 目标 LUFS 可调；同专辑、CUE、SACD 连续轨启用无间隙播放。
- 新增 A-B 循环、变速播放（0.5x–2x）、全局快捷键 `Alt+Shift+P/←/→`，以及可自定义的应用内快捷键。

### 2. 后台播放与界面节流

- 新增统一前后台 / 焦点判定，合并 Web 可见性、桌面失焦 / 聚焦与 Android 生命周期事件。
- 真正切到后台时：进度推送从 4 Hz 降至 1 Hz，挂起 FFT 频谱刷新，跳过封面取色与媒体中心封面上传（回前台补发）；仅失焦时只降频、不暂停可视化。
- 后台播放不再因可视化、封面主题计算或系统媒体中心上报产生额外 CPU / IPC 开销，播放本身不受影响。

### 3. 曲库与文件管理

- 新增**标签编辑器**：支持写回 title / artists / album / genre / composer / discNumber / trackNumber / year；虚拟轨或写文件失败时保留数据库覆盖值。
- 新增**智能歌单**：按流派、艺人、专辑、标题、评分、年份、格式组合条件，支持等于 / 不等于 / 包含 / 大于等于 / 小于等于。
- 新增**批量重命名**：模板预览后确认执行，按原 id 重新绑定路径，保留收藏、评分与歌单引用，并同步重命名歌词文件。
- 曲目列表支持就地五星评分；新增 M3U 歌单导入 / 导出和队列移动。
- 新增双击音频文件直接入库播放（Windows 文件关联）。
- 新增 SACD ISO 整碟 / 选中轨导出，复用播放链已验证的解码路径，文件名做 Windows 兼容清洗。
- 修复 Latin-1 化 GBK 中文标签乱码，并对历史曲库做一次性回填；扫描入库时即时修复。
- 非 Linux 主扫描改为单遍遍历同时分桶音频 / CUE / ISO，网络盘目录枚举由 3 遍降为 1 遍；文件变更监听移出曲库锁，网络盘批量事件不再卡住曲库界面。

### 4. 歌词与播放体验

- 新增 QRC 逐字歌词解析与逐字高亮；同一时间的 LRC 行合并为双语显示，并加入正则缓存避免重复解析。
- 歌词面板避免每 250 ms 整份重渲染，长歌词滚动更稳定。
- 触摸端播放器新增 A-B 循环、播放控制与封面 / 歌词视图改进。
- 悬浮歌词新增任务栏单行模式：无控制栏、按文本宽度自适应、可拖动、双击唤起主界面，拖动后抑制误触。

### 5. 设置、皮肤与国际化

- 设置页按「偏好 → 数据与媒体 → 高级 → 系统」重新整合，新增 DSP、输出设备、音质徽章、智能扫描、信号链与皮肤管理入口。
- 皮肤管理拆分为皮肤包、皮肤设计、配色、壁纸四页签；新增 3 款内置皮肤与每日 Bing 壁纸 / 本地壁纸铺放方式。
- 统一 locale：`en-US` 归一到 `en`，英文界面不再漏出中文；新增 DSP、信号链、标签编辑、智能歌单、批量重命名、评分、SACD 导出、输出设备、性能诊断等中英双语键，并本地化稳定错误码。

### 6. Android、Linux 与构建

- Android 媒体会话增强：车机 / CarLife 分类浏览带 requestId 超时回调，点选曲目可直接起播，封面异步解码发布，进度更新只改 PlaybackState，减少切歌抖动；新增「全部歌曲 / 最近播放 / 收藏 / 加载更多」中英资源。
- 修复 Android 官网外链：改用 HTTPS、`ACTION_VIEW` 与包可见性声明，失败时返回稳定机器码并本地化提示。
- Linux DEB：新增独立构建工作流（手动触发，产出 DEB + SHA256SUMS artifact）；修正 `StartupWMClass`，解决任务栏显示默认齿轮图标；安装时按 XDG 目录创建启动器，卸载时仅清理带标记的快捷方式。
- 音频格式白名单移除 mp4 / mkv / webm 视频容器，保留旧条目兼容；自编译 FFmpeg 启用 mov demuxer，支持 M4A / ALAC。
- 安装器继续自动检测并卸载旧版 TPlayer / TPlayerNext，用户数据目录不受影响。

## 修复

- **修复切歌白噪**：交叉淡化时新旧链路曾共享同一 EQ 实例，导致 IIR 状态互相污染；现在每条播放链路拥有独立 EQ，主配置通过弱引用注册表广播，静音链路不再被另一条链路污染。
- 修复重采样批尾白噪音。
- 修复 Linux 任务栏窗口关联显示默认齿轮图标。
- 修复英文界面缺键回退中文、中英混排设置项。
- 修复车机媒体浏览点选无法直接播放、进度更新抖动。
- 修复设置持久化缺字段导致保存静默失败的问题（容错反序列化与显式错误提示）。
- 修复播放假死、聚合列表为空、旧库聚合数据缺失等历史问题。

## 安装与升级

- **全新安装 / 手动升级**：运行 `TPlayer_2.0.5_x64-setup.exe`，按向导完成；安装器会清理旧版程序，但保留 `%APPDATA%\com.tplayer` 下的曲库与设置。
- **应用内自动更新**：升级地址已切换到官网自托管 `https://tplayer.gleckes.cn/downloads/latest.json`。正式发版需在带签名的 Release 流程中生成 `latest.json` 与 `.sig`，再运行 `scripts/sync-site-downloads.ps1` 把 URL 改写为官网直链并同步到 `/downloads/`。
- 本次本地 NSIS 构建因 `bundle.createUpdaterArtifacts=false` 不生成新的升级签名与 `latest.json`；仅交付安装包。若官网升级清单尚未同步到 2.0.5，请通过官网 / 网盘手动下载入口升级。

## 已知事项

- 安装包未做 Authenticode 代码签名，Windows SmartScreen 可能提示「未知发布者」，选择「仍要运行」即可（不影响功能）。
- MSIX 已构建完成，使用自签名打包证书；提交 Microsoft Store 时由商店重新签名。

## 构建产物

Windows NSIS：`src-tauri/target/release/bundle/nsis/`

- `TPlayer_2.0.5_x64-setup.exe`

Windows MSIX：`src-tauri/target/release/bundle/msix/`

- `TPlayer_2.0.5.0_x64.msix`
- `TPlayer_2.0.5.0_x64.deps.json`

Android APK：`src-tauri/gen/android/app/build/outputs/apk/universal/release/`

- `TPlayer.apk`

网站发布清单：运行 `npm run sync:site` 后，会把上述新包复制到 `website/downloads/`，并从 `RELEASE_NOTES.md` 生成 `releases.json` 与 `SHA256SUMS.txt`。
