# TPlayer v2.0.6 发布说明

- **发布日期**：2026-12-09
- **更新范围**：2026-11-27 至 2026-12-09（相对 v2.0.5 的累计变更）
- **平台**：Windows x64（`TPlayer_2.0.6_x64-setup.exe`）、Android（`TPlayer_2.0.6_android.apk`）、MSIX（`TPlayer_2.0.6.0_x64.msix`）
- **应用标识**：`com.tplayer`
- **应用数据目录**：`%APPDATA%\com.tplayer`（与 v2.0.0 起一致，无需迁移）

## 本版重点

### 1. N-03 无网同步：播放次数统计静默同步
- Snapshot/Offer/Package DTO 携带 played_count / skip_count / updated_at 四元组
- 接收端用 merge_playback_stats 合并，实现两设备播放次数统计静默同步，避免续播后队列回到初始曲目

### 2. 全平台修复清单（Marvis 报告）P0/P1/P2 批次
- A-01 DSD 筛选粘住修复（一次性消费 query 参数）
- A-02 返回键卡死修复（MainActivity backWatchdog）
- A-03 SAF 目录保留/不误删/并集处理
- A-07 浏览器服务白名单收敛
- A-09 Media3 残留删除
- W-03 垃圾目录过滤下沉 + upsert 入库守卫 + 启动巡检
- W-04 codec NULL 兜底
- W-05 封面 singleflight 并发去重
- W-06 播放进度 5s 定时落盘 + pagehide 收口
- X-03 bundle.resources 按平台条件化
- X-04 分平台更新清单管道落地
- L-04/L-05 Linux 垃圾过滤与 Wayland 全局快捷键

### 3. 驾驶模式与曲库扫描
- CarShell 驾驶模式：常驻退出按钮、BACK_PRIORITY 分层返回、队列入口
- QueuePickOverlay 共享组件（两壳通用）
- 曲库扫描格式分布日志，formats.rs 唯一权威常量

### 4. 桌面端性能优化
- 封面缓存 LRU 上限 + 磁盘增量失效
- search LIKE memoize

### 5. Windows DoP 修复
- wasapi_exclusive.rs::dop_supported() 改为 asio::is_available() 真实判定

### 6. Android 构建与发布
- Release 签名 APK 打包（arm64-v8a，54.7 MB）
- sync-android-sources.ps1 全平台同步

### 7. X-04 分平台更新清单
- updater endpoint 改 latest-{{target}}.json 优先 + latest.json 回退
- sync-site-downloads.ps1 产出 latest-windows.json（UTF-8 BOM）

## 安装与升级

- **全新安装 / 手动升级**：运行 `TPlayer_2.0.6_x64-setup.exe`，按向导完成；安装器会清理旧版程序，但保留 `%APPDATA%\com.tplayer` 下的曲库与设置。
- **应用内自动更新**：升级地址已切换到官网自托管 `https://tplayer.gleckes.cn/downloads/latest.json`。正式发版需在带签名的 Release 流程中生成 `latest.json` 与 `.sig`，再运行 `scripts/sync-site-downloads.ps1` 把 URL 改写为官网直链并同步到 `/downloads/`。
- **Android**：下载 `TPlayer_2.0.6_android.apk`（arm64-v8a，已签名），覆盖安装。

## 构建产物

Windows NSIS：`src-tauri/target/release/bundle/nsis/`
- `TPlayer_2.0.6_x64-setup.exe`

Windows MSIX：`src-tauri/target/release/bundle/msix/`
- `TPlayer_2.0.6.0_x64.msix`

Android APK：`src-tauri/gen/android/app/build/outputs/apk/universal/release/`
- `TPlayer.apk`

网站发布清单：运行 `npm run sync:site` 后，会把上述新包复制到 `website/downloads/`，并从 `RELEASE_NOTES.md` 生成 `releases.json` 与 `SHA256SUMS.txt`。