# TPlayer Sync 完整技术方案 V4（去中心化对等架构）

> **文档版本**：V4.2（替代 V3）
> **适用终端**：Windows / macOS 桌面端、Android 手机 / 车机 / 平板
> **核心定位**：局域网内**去中心化对等（P2P）**同步，无中心枢纽、无公共云服务器；
> 状态同步与文件同步彻底剥离；**接续播放 + 智能防重复**为系统核心。
>
> **V4.1 变更**：根据用户决策更新 —— ①冷却作用域默认「上下文隔离」；②冷却期改为**按曲库规模自适应**（不再固定 30 天）；③事件日志**保留 180 天**裁剪；④mDNS 增强发现**延后**；⑤新增**上下文栈**机制（切走再切回可续播原位置）。
>
> **V4.2 变更**：用户澄清随机播放语义为「**播完一轮 → 重新洗牌 → 第二轮 → 永远循环，每轮顺序不同**」。据此修正冷却语义：~~排除~~ → **延后**（冷却中的曲目排到本轮靠后，不从一轮中剔除）。原「冷却集为空时的降级」整节删除 —— 延后语义下不存在"没歌可播"。详见 §7.5。

---

## 〇、结论摘要（先看这一节）

V3 的"手机为中心枢纽"在工程上不成立，V4 改为**对等架构**。三条主线的结论：

| 议题 | V3 结论 | V4 结论 | 依据 |
|---|---|---|---|
| 同步拓扑 | 手机作中心仲裁 | **全对等**，任一设备可主动发起续播接力 | Android 常驻必被杀，中心不可靠 |
| 发现层 | mDNS | **UDP 广播为主**（免多播权限、免 Kotlin 插件），mDNS 延后为可选增强 | Android NsdManager 静默失效是已知坑 |
| 协议承载 | 前端 WebSocket | **全部在 Rust 侧**（裸 TCP + 自定义帧协议） | `tauri.conf.json` CSP `connect-src` 不含 `http:`，前端直连局域网必被拦 |
| 曲目跨设备对齐 | 全局唯一指纹 | **元数据构造 canonical_id + 已有 RMS 指纹二次校验** | `duplicates.rs` 已有跨编码验证过的指纹能力 |
| 状态合并 | 中心统一仲裁 | **append-only 事件日志 + 游标同步**，天然幂等无冲突 | 事件溯源免 CRDT |
| 文件同步 | 与状态同步混编 | **剥离为可选独立模块，第一版不做** | 工程量级差一个数量级 |
| 防重复（冷却） | 中心计算队列 | **各设备本地计算**，靠同步后的共享事件日志收敛 | 无需中心仲裁 |
| 随机播放语义 | 未明确 | **一轮 = 每首恰好一次 → 重新洗牌 → 下一轮 → 无限循环**（已实现，V4 保持不变） | 用户澄清 |
| 冷却作用域 | 未定 | **上下文隔离**（切歌单即失效）+ **上下文栈**（切回可续播原位置） | 用户决策 |
| 冷却的语义 | 未定 | **延后**（冷却中的歌排到本轮靠后），**不是排除** —— 排除会破坏"一轮播满" | 用户澄清 |
| 冷却期天数 | 固定 30 天 | **自适应**：`ceil(曲目数 / 日均播放量)`，clamp 1–365 | 用户决策：曲库小则 30 天无意义 |
| 事件日志保留 | 不裁剪 | **保留 180 天**，启动时 + 每 6 小时裁剪 | 用户决策 |

**一句话**：每台设备既是服务方也是客户端；用 UDP 广播自动发现、用 6 位码完成 SAS 配对、用裸 TCP 交换"播放事件日志 + 当前播放快照"，两端各自独立算出同样的防重复结果。

---

## 一、用户需求澄清与代码核查结论

### 1.1 需求澄清（与 V3 的最大差异）

用户明确澄清：真实设想是"**两台设备一连接就具备同步和续播功能**"，而非 V3 假设的"手机作为全局收听仲裁中心汇总所有设备行为"。

这句话的三个工程含义：

1. **连接即生效** —— 不应要求用户先配网、先加设备清单、先开启中心服务再手动触发；
2. **对称** —— 任何一台设备都可以是"发起续播"的那一方（手机→车机、车机→电脑、电脑→手机皆可），不存在主从；
3. **续播优先** —— 首要交付物是"从另一台设备停下的位置继续"，防重复是紧随其后的第二目标。

### 1.2 「随机播放每首只播一次」的代码核查结论

用户主张"随机播放每首曲目只会播放一次，且所有曲目都会播，这一条应该是做过了"。**核查结论：这句话在"单轮随机播放"范围内完全成立，代码实现是正确且完整的。**

核查证据（`src-tauri/src/player/handle.rs`）：

- `rebuild_shuffle_order()`（L1838）—— Fisher-Yates 洗牌 `0..n`，再 `rotate_right` 把当前曲目旋到首位；
- `next_index()` 的 Shuffle 分支（L1918-1933）—— 沿 `shuffle_order` 顺序前进，`pos + 1 < n` 时取下一首；一轮走完调 `reshuffle_avoiding()` 重新洗牌并避开刚播完的那首；
- `shuffle_order` 是 `0..n` 的一个**排列**（每个下标恰出现一次），故单轮内每首曲目恰好播放一次，且全部曲目都会被覆盖；
- 队列变更（`remove_from_queue` L982、`move_in_queue` L1017、`sync_shuffle_after_context_change` L1894）都会 `shuffle_order.clear()` 触发按当前曲目重建，起点不会错乱。

**但必须指出：V3 提出的"防重复"是另一个语义，当前并未实现。** 二者的差别：

| | 单轮不重复（已实现） | 跨轮/跨天/跨设备冷却（未实现） |
|---|---|---|
| 语义 | 一轮随机排列内每首恰好一次 | 同一曲目在冷却期内不再自动播放 |
| 作用域 | 单设备、单轮、内存态 | 跨设备、跨天、跨播放上下文、需持久化 |
| 现状 | `shuffle_order: Vec<usize>`（内存） | **无任何持久化事件日志** |

具体缺口（已逐项核对）：

- `library.db` 表结构（`src-tauri/src/library/db.rs` L483-629）共 10 张表：`meta` / `tracks` / `track_artists` / `track_overrides` / `favorites` / `recent` / `track_loudness` / `playlists` / `playlist_tracks` —— **没有 `play_events`（播放事件日志）、没有 `sync_events`、没有 `peers` / `pairings` / `track_identity`**；
- `recent` 表每曲仅存最后一次 `played_at`，写入侧裁剪至上限 200 条（`store.rs` L1238、L1265-1269）—— 是"最近播放"列表，**不是可计算冷却的事件日志**；
- `PlayContextSource` 仅 5 个值（`player/state.rs` L55-61：`Library` / `Album` / `Artist` / `Playlist` / `Search`），**无自定义队列、且 `source_id` 对 Library/Search 为 null** —— 缺少可用于上下文隔离的稳定标识；
- 前端 `src/stores/stats.ts` 虽有 `playCount` / `lastPlayedAt`，但只持久化在 `localStorage`，是纯统计展示，**不参与任何播放决策**；
- 全库检索 `cooldown` / `play_events` / `play_count` / `decay`：**Rust 侧 0 命中**（前端仅统计展示命中）。

**结论**：V3 的"时间衰减防重复 + 上下文隔离"是**尚未实现的增量需求**，V4 把它作为 Phase 0（纯本地、零网络）单独交付，先让单机体验成立，再叠加跨设备同步。

---

## 二、V3 的三处硬伤与修正

### 硬伤 1：手机中心枢纽不可行

V3 原则 1"手机为中心仲裁"要求手机在后台常驻并对外服务。核查项目 Android 端实现：

- `src-tauri/android/media/MediaPlaybackService.kt` L67 —— `START_NOT_STICKY`，服务不自动重启；
- `src-tauri/android/media/MediaSessionController.kt` L690-708 —— 暂停 30 秒即 `MediaPlaybackService.demote()`；
- `src-tauri/android/MainActivity.kt` L409-423 —— Activity 销毁即 `release()` 停服务；
- `AndroidManifest.xml` —— 仅 `FOREGROUND_SERVICE` + `FOREGROUND_SERVICE_MEDIA_PLAYBACK`，**无 `dataSync` 类型**；若改声明 `dataSync`，Android 14 起有 6 小时硬上限且到期抛 `ForegroundServiceStartNotAllowedException`。

即使把服务类型改成 `specialUse`，上架 Google Play 仍需提交视频说明理由，审核不通过会被打回。**让手机做常驻枢纽 = 让上架与稳定性承担不必要的风险。**

**修正**：全对等。无常驻协调者，每台设备按需作为服务端；桌面端可常驻（托盘常在），手机端仅在 App 前台/播放中参与。

### 硬伤 2：前端直连局域网必被 CSP 拦截

`src-tauri/tauri.conf.json` L33：

```
connect-src 'self' blob: ipc: http://ipc.localhost asset:
```

**不含 `http:`**，前端 `fetch('http://192.168.x.x:port')` / `new WebSocket('ws://...')` 会被 CSP 直接拦截，且 `ws:` 未列出。

**修正**：整个 P2P 栈放在 Rust 侧。前端只通过 Tauri command 与 Rust 通信（`ipc:` 已在白名单），Rust 负责 UDP 广播、TCP 监听、加解密、协议编解码。附带好处：Android 端 Rust 无需 JNI 桥接即可完成全部网络动作。

### 硬伤 3：状态同步与文件同步混编

V3 把"媒体文件同步"（块级增量、几十 GB、断点续传、冲突副本）与"状态同步"（几 KB 事件日志）放在同一架构里，导致 Phase 1 的交付物被文件传输的复杂度绑架。

**修正**：文件同步剥离为独立的可选模块，V4 第一版明确不做。状态同步层不感知文件存在性，只传递"曲目逻辑标识"。

---

## 三、V4 总体架构

```
┌───────────────────────────────────────────────────────────────────────┐
│  L4 应用层（各端本地）                                                  │
│  播放决策 / 冷却过滤 / 队列构建 / 续播接管                            │
├───────────────────────────────────────────────────────────────────────┤
│  L3 同步层（Rust）                                                     │
│  ┌──────────────┬────────────────┬─────────────────────────────────┐ │
│  │ 事件日志     │  当前播放快照  │  配对与信任                      │ │
│  │ play_events  │  session snap  │  SAS 6位码 / ed25519 身份       │ │
│  │ (append-only)│  (会话态)      │  x25519 ECDH + AES-GCM          │ │
│  └──────────────┴────────────────┴─────────────────────────────────┘ │
├───────────────────────────────────────────────────────────────────────┤
│  L2 发现层（Rust，UDP 广播为主）                                       │
│  announce(SIP-like, 224.0.0.251:PORT) ─ 广播 announce 包               │
│  ├─ 主路径：UDP 广播（免 Android 多播权限 / 免 Kotlin 插件）           │
│  └─ 增强路径：mDNS NsdManager（可选，需 Kotlin 插件，默认关闭）        │
├───────────────────────────────────────────────────────────────────────┤
│  L1 曲目身份层（跨设备对齐的核心）                                      │
│  canonical_id = H(normTitle|normArtists|durationBucket)               │
│  二次校验：duplicates.rs 的 60 维 RMS 包络指纹（阈值 0.12）            │
│  本地映射表：track_identity(local_track_id ↔ canonical_id)            │
├───────────────────────────────────────────────────────────────────────┤
│  L0 存储层（各端本地 SQLite）                                          │
│  library.db 现有 10 表 + play_events + sync_events + peers            │
│               + track_identity                                        │
└───────────────────────────────────────────────────────────────────────┘
```

**分层职责一句话**：

- L1 解决"**这是同一首歌吗**"（跨设备对齐）
- L2 解决"**对端在哪**"（自动发现）
- L3 解决"**怎么安全地交换状态**"（配对 + 加密 + 合并）
- L4 解决"**播什么、接着播**"（决策，一台设备独立完成）

---

## 四、L1 曲目身份层：跨设备对齐

### 4.1 为什么不能直接用现有 `tracks.id`

`src-tauri/src/library/scan.rs` L469-479 的 `track_id_from_path` = `sha256(绝对路径)` 取前 8 字节。它是**曲库主键**，被 `favorites` / `recent` / `track_overrides` / `track_loudness` / `playlist_tracks` 外键引用，**不能替换**（替换等于全库迁移 + 用户数据重关联，风险与收益不成比例）。

**结论**：保留 `tracks.id` 不动，**新增映射层** `track_identity`，在需要跨设备时用 `canonical_id` 过渡。

### 4.2 canonical_id 的构造与校验

**构造（弱键，跨设备一致率高）**：

```
canonical_id = sha256_hex(
      normalize_text(title)            // 复用 duplicates.rs::normalize_text
    + "|" + sorted(normalize_artists(artists)).join(",")
    + "|" + duration_bucket             // duration_bucket = (duration_ms + 2500) / 5000
)
```

`duration_bucket` 用 5 秒桶并加 2500ms 偏置（等价于四舍五入到最近 5 秒），容忍不同元数据源 ±2.5 秒的时长误差，同时让 179.9s 与 180.1s 落进同一桶。

**校验（强键，跨编码一致）**：元数据键相同**不等于**同一录音（同名同艺术家可能有不同版本）。因此建映射时必须过一遍音频指纹：

- 复用 `src-tauri/src/library/duplicates.rs` 已有的能力：
  - `compute_fingerprint(path) -> Option<Vec<f32>>`（L459，**私有函数，需提升为 `pub(crate)`**）
  - 30 秒开头 / 0.5 秒窗口 / 单声道 → 约 60 维 RMS 能量包络，min-max 归一化
  - `fingerprint_distance(a, b) -> f64`（L175，**已是 pub**）
  - 判定阈值 `FINGERPRINT_THRESHOLD = 0.12`（L39）
- 判定：距离 ≤ 0.12 → 同一录音，允许建立映射；> 0.12 → 判为不同录音，**拒绝合并**（宁可 canonical 分裂为两个，也不误合并 —— 误合并会导致续播跳到错误的歌）。

这个阈值已在生产路径验证过：`duplicates.rs` 正是用它区分"同一音频的不同编码"，说明跨编码（MP3 320 / FLAC / AAC）下包络依然稳定。

### 4.3 为什么不引入 Chromaprint / AcoustID

| 方案 | 结论 |
|---|---|
| Chromaprint + AcoustID 查询 | 需要联网（与"纯局域网、无公共云"冲突）；需新增 crate（`chromaprint`/`rusty-chromaprint` 均不在本机 cargo 缓存，需联网获取）；LGPL 许可需在 THIRD_PARTY_NOTICES 处理 |
| 现有 RMS 包络 | **复用现成能力，零新增依赖，跨编码已验证**。精度略低于 Chromaprint，但对"同一首歌"这个粒度足够 |

### 4.4 跨设备映射流程

```
设备 A 发送: { canonical_id, title, artists, durationMs, positionMs, status }
设备 B 接收:
  1) 查本地 track_identity（local_track_id → canonical_id）命中 → 直接得 local_track_id
  2) 未命中 → 用 (normTitle, normArtists, durationBucket) 在本地 tracks 里筛候选
  3) 对候选算/读 RMS 指纹，距离 ≤ 0.12 → 写入 track_identity 建立映射 → 命中
  4) 仍不命中 → 该曲本地缺失 → 走"缺失降级"策略（见 §7.4）
```

第 3 步首次会解码 30 秒音频（毫秒级到百毫秒级），结果缓存进 `track_identity`，之后零成本。

### 4.5 数据表

```sql
-- 曲目身份映射：本地曲库主键 ↔ 跨设备逻辑标识
CREATE TABLE IF NOT EXISTS track_identity (
    local_track_id TEXT NOT NULL,
    canonical_id   TEXT NOT NULL,
    matched_by     TEXT NOT NULL,   -- 'meta' | 'fingerprint' | 'manual'
    verified_at    INTEGER NOT NULL,
    PRIMARY KEY (local_track_id)
);
CREATE INDEX IF NOT EXISTS idx_track_identity_canonical ON track_identity(canonical_id);

-- 指纹缓存：避免每次建映射都重新解码
CREATE TABLE IF NOT EXISTS track_fingerprint (
    local_track_id TEXT PRIMARY KEY,
    dims           TEXT NOT NULL,   -- 60 维归一化包络，逗号分隔的紧凑文本
    computed_at    INTEGER NOT NULL
);
```

---

## 五、L2 发现层：UDP 广播优先

### 5.1 为什么不用 mDNS 做主路径

Android `NsdManager` 的失效是**平台级、机型相关**的已知问题（华为/HTC/Pixel 上 `discoverServices()` 可能完全无回调；部分三星/小米息屏后静默停止），需要 `CHANGE_WIFI_MULTICAST_STATE` 权限 + `MulticastLock`，而 `MulticastLock` 只能在 Kotlin 侧持有。项目当前 Android 端只有两个 Kotlin 插件（`SafPlugin` / `InsetsPlugin`），无任何网络/多播相关代码，Manifest 中也无 `ACCESS_NETWORK_STATE` / `CHANGE_WIFI_MULTICAST_STATE`。

### 5.2 主路径：UDP 广播

**关键优势**：UDP **广播**（`255.255.255.255` 或子网定向广播 `192.168.1.255`）与 UDP **组播**（`224.0.0.251`）不同 —— Android 7.0 起应用发送广播到 `255.255.255.255` **不需要任何额外权限**（只需已有的 `INTERNET`），也不受厂商"后台组播"省电策略的影响。这恰好绕开了 Android 生态里最难缠的那个坑。

协议（参照 Navidrome / Jellyfin 的轻量 UDP 广播发现思路）：

```
发现包（UDP，目标 255.255.255.255:47890，每 2s 发一次，仅前台时）
  "TPLAYER/1 ANNOUNCE {deviceId} {ed25519_pubkey_fingerprint} {tcpPort} {deviceName}"

响应包（收到 announce 后，设备直接回发给源 IP:port）
  "TPLAYER/1 ACK {deviceId} {ed25519_pubkey_fingerprint} {tcpPort} {deviceName}"
```

回包走**单播**回源 IP，不依赖广播，因此不需要知道子网掩码也能工作。

发现层要处理的现实情况：

- **客户端隔离（AP isolation）**：部分企业/酒店/机场 Wi-Fi 禁止同子网互访 → 广播收不到 → 走降级路径；
- **多网卡**：Windows 可能有 VPN/虚拟网卡 → 广播需在**所有**可用的 IPv4 接口上分别发送（用 `socket2` 枚举网卡，`socket2` 已在 lock 中）；
- **IPv6 优先**：Windows 默认优先 IPv6 → 需显式对每个 IPv4 接口绑定广播。

### 5.3 降级路径（按优先级）

1. **UDP 广播自动发现**（默认）
2. **局域网 IP + 端口手输**（永远可用的兜底，UI 里就是一个输入框）
3. **mDNS 增强发现**（可选，需新增 Kotlin `NsdPlugin`；`CHANGE_WIFI_MULTICAST_STATE` 权限 + `MulticastLock`；默认关闭，检测到广播连续失败时提示用户开启）

**不引入二维码**：生成二维码需新增 `qrcode` crate（不在本机 cargo 缓存，需联网获取），而 6 位数字配对码（§6.2）在体验上完全够用且更快。

---

## 六、L3 同步层：配对、传输、合并

### 6.1 传输层：裸 TCP + 自定义帧协议

**不用 HTTP / WebSocket 的理由**：

- 需求是"两台设备交换状态快照 + 事件日志"，流量低频且形态固定（2 种消息），HTTP 的无状态模型反而要自己维护会话；
- 自定义帧协议可做到**严格对称**（两端同一份代码同时是 client 和 server），一份实现两端用；
- 零新增依赖：`tokio` 的 `net` feature 已通过传递依赖存在于 lock 中，但**必须显式在 `Cargo.toml` 声明**（见 §9.1）；
- 避免 `axum` / `tokio-tungstenite` —— 二者虽在本机 cargo 缓存中（`axum-0.8.9` / `tokio-tungstenite-0.29.0`），但会带入 `hyper` / `tungstenite` 一整条依赖树，Android 端编译体积与交叉编译风险显著上升，而需求根本用不上 HTTP 的全部能力。

帧格式（4 字节大端长度 + 载荷）：

```
+--------+-------------------------------+
| len(4) | payload (JSON / 二进制)      |
+--------+-------------------------------+
```

载荷统一用 JSON（`serde_json` 已在依赖中）。加密开启时，载荷为 `AES-256-GCM(nonce || ciphertext || tag)`。

### 6.2 配对：SAS 6 位码（密码学上站得住）

```
1. 设备 A 长按"添加设备" → 生成临时 x25519 密钥对 + 6 位数字码（从随机盐派生）
2. A 在 UI 显示 6 位码与自己的设备名
3. 用户在设备 B 输入这 6 位码
4. B 生成临时 x25519 密钥对，用明文 TCP 连上 A，交换临时公钥
5. 双方各自 ECDH → 共享秘密 K1 → HKDF → 会话密钥 + 校验码派生密钥
6. 双方各自算出同一个 6 位校验码（由 K1 + 双方身份指纹派生）→ UI 展示，用户肉眼比对一致
7. 用户在任一端确认 → 双方持久化对方长期 ed25519 公钥（fingerprint）
8. 后续连接：A 发起 ed25519 签名挑战（覆盖 nonce + 会话参数），B 验证 → 防止 IP 变化后被冒充
```

**为什么需要第 6 步**：单纯的 6 位码输入无法阻止"中间人"（有人嗅探到码并抢先注册自己的公钥）。SAS 校验码让用户肉眼确认两端派生出的码一致，等价于蓝牙配对的信息论安全模型。

**为什么用 ring**：`ring 0.17.14` **已在 `Cargo.lock` 中**（reqwest 的 rustls provider 依赖），提供 Ed25519 签名/验证、X25519 密钥协商、HKDF、AES-GCM —— **零新增下载**。`Cargo.toml` 需从传递依赖提升为直接依赖。

### 6.3 加密传输

- 配对完成后，所有帧用 AES-256-GCM 加密（会话密钥由 ECDH + HKDF 派生，每连接用新 nonce）；
- 防重放：每帧带单调递增序号 + 随机 nonce，对端丢弃重复/乱序帧；
- 明文只用于配对握手的前两个包（交换临时公钥），且此时尚未有可信身份，属可接受范围。

### 6.4 状态合并：事件日志 + 游标，**不用 CRDT**

**这是 V4 最重要的简化。**

不做 CRDT 的理由：

- 需求的状态是"播放事件日志"（append-only 集合）与"少量标量"（续播位置、收藏状态）；
- 事件日志天然无冲突：`(device_id, seq)` 是全局唯一，合并 = 集合并集，**幂等、不需要向量时钟**；
- 标量状态用 LWW + 设备序号 tiebreak 即可；
- 引入 Yjs / Automerge 意味着在前端引入 WASM 运行时（Android 端成本高）或在 Rust 侧引入 WASM 运行时（体积大），为"几个字段"付出重武器代价不划算。

**同步协议（游标式）**：

```
设备 A  →  B:  HELLO {deviceId, pubkey, lastKnownSeq}
设备 B  →  A:  WELCOME {deviceId, pubkey, needEventsSince: seq}
设备 A  →  B:  EVENTS  [{seq, type, payload}, ...]   ← 增量事件批次
设备 B  →  A:  ACK    {appliedThrough: seq}
双方独立: SESSION {snapshot}                         ← 当前播放快照，独立于事件流
```

每台设备维护 `sync_events` 表作为**出站日志**（自己产生的事件）与 `peers` 表记录每个对端的 `appliedThrough` 游标。重连后从游标续传，天然断点续传。

**合并规则（字段级 LWW）**：

| 状态 | 规则 |
|---|---|
| 播放事件 | 集合并集，按 `(device_id, seq)` 去重；**不删除**（append-only） |
| 续播位置 | 取 `max(position)`，并记录 `latest_ended_at` 的时间戳 |
| 收藏 | 加集合并集；取消收藏写 tombstone 事件（`type=unfavorite`），按事件序生效 |
| 歌单 | 歌单元数据 LWW；曲目集合按 `(playlist_id, canonical_id)` 并集 + 位置 LWW |
| 当前播放会话 | 不合并（LWW by `device_id` + `session_seq`）—— 会话态本就属于单一设备 |

### 6.5 时钟问题

设备墙钟可能漂移。事件排序使用 **设备本地单调递增 `seq`** + 事件自身携带的 `wall_ts`（仅用于展示与冷却期计算）。冷却期计算用 `wall_ts` 是可接受的 —— 30 天尺度的判定不敏感于分钟级漂移；真正需要严格顺序的场景（同一设备内的播放序列）由 `seq` 保证。

---

## 七、L4 应用层：续播与防重复

### 7.1 播放事件日志 `play_events`

```sql
-- 播放事件日志（append-only，冷却判定的唯一数据源）
CREATE TABLE IF NOT EXISTS play_events (
    event_id     TEXT PRIMARY KEY,   -- UUID
    device_id    TEXT NOT NULL,
    seq          INTEGER NOT NULL,   -- 设备内单调递增
    canonical_id TEXT NOT NULL,
    context_key  TEXT NOT NULL,      -- 播放上下文稳定标识
    started_at   INTEGER NOT NULL,
    ended_at     INTEGER,
    played_ms    INTEGER NOT NULL,
    completed    INTEGER NOT NULL,   -- 1 = 自然播完
    bypass       INTEGER NOT NULL,   -- 1 = 用户显式点播（豁免冷却）
    PRIMARY KEY (device_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_play_events_canon ON play_events(canonical_id, ended_at DESC);
CREATE INDEX IF NOT EXISTS idx_play_events_ctx   ON play_events(context_key, ended_at DESC);
```

事件写入时机（`src-tauri/src/player/handle.rs`）：

- **播放开始**（`play_once` 成功后）→ 写 `started` 事件（`completed=0`）；
- **自然播完 / 切歌 / 停止** → 补齐 `ended_at` / `played_ms` / `completed`；
- **用户显式点播** → `bypass=1`（绕过冷却过滤，但**仍记录**事件，否则用户主动听的歌会被误判为"冷却中"）；
- 播放时长 < `MIN_PLAYED_MS`（默认 30 秒）的，视为"误触即走"，`completed=0`，不进入冷却。

### 7.1.1 事件日志裁剪（保留 180 天）

**用户决策：可行，采纳。**

`play_events` 是 append-only 日志，长期运行会无界增长。裁剪规则：

```
DELETE FROM play_events
 WHERE ended_at < now - RETENTION_DAYS * 86_400_000
```

| 参数 | 值 | 说明 |
|---|---|---|
| `RETENTION_DAYS` | **180 天** | 用户确认 |
| 裁剪触发 | 启动时 + 每 6 小时一次 | 后台轻量任务 |
| 裁剪粒度 | 按 `ended_at` 批量删除 | 走 `idx_play_events_ctx` 索引 |

**为什么 180 天安全**：自适应冷却期的上界是"一轮听完整个上下文的天数"，由曲库规模与收听速度决定 —— 即使用户曲库极大、每天听 50 首，5000 首也只需 100 天 < 180 天。**180 天覆盖了任何合理的自适应冷却期**，因此裁剪不会导致"本应冷却的曲目提前解除冷却"。

**裁剪的边界情况**：`ended_at IS NULL` 的行（播放中事件）**不裁剪**，由播放结束时的补齐逻辑收口。若进程崩溃留下悬挂事件，启动时按 `started_at` 一并清理（超过 180 天且未结束的视为异常残留）。

**对跨设备同步的影响**：裁剪是**本地**操作。裁剪掉的事件若在别处仍存在，会通过同步重新回来（幂等去重），因此**各端裁剪时机可以不同**，最终一致不受影响。

### 7.2 上下文标识 `context_key`

现有 `PlayContextSource` 5 个值不够（缺自定义队列，且 Library/Search 的 `source_id` 为 null），需扩展：

| 来源 | context_key |
|---|---|
| 曲库全局 | `library:__all__` |
| 专辑 | `album:{album_id}` |
| 艺术家 | `artist:{artist_id}` |
| 歌单 | `playlist:{playlist_id}` |
| 搜索 | `search:{normQuery}` |
| 自定义队列（新增） | `queue:{uuid}` |

`PlayContextSource` 新增 `Custom` 变体（`serde` 用 `lowercase`，加变体向后兼容，旧 `playback_state.json` 仍可反序列化）。

**"用户调整播放顺序 = 收听意图改变 → 重置播放上下文"** 的实现：队列重排（`move_in_queue`）或切换歌单时，`context_key` 变化 → 旧上下文的事件不再抑制新上下文的曲目。这与 V3 的意图一致。

**`context_key` 的稳定性要求**（上下文栈与冷却判定都依赖它）：

| 要求 | 说明 |
|---|---|
| 同一实体恒定 | 同一歌单/专辑/艺术家，无论何时进入，`context_key` 必须相同 → 冷却才能跨会话生效、栈才能命中 |
| 不含随机量 | 不能带 uuid 或时间戳（`queue:{uuid}` 仅用于用户手动组队的临时队列，本身就是一次性实体） |
| 跨设备一致 | 同一歌单在 A/B 两台设备上应算出相同 `context_key` → 依赖 `source_id` 跨设备一致（见 §9.5 已知限制） |

**注意**：`Artist` 来源当前前端传的是 `artist.name` 而非稳定 id（见 `src/views/ArtistsView.vue:42`：`sourceId: artist.name`），`Album` 传 `album.id`。**专辑/歌单的 `source_id` 是稳定 id，符合要求；艺术家用名称是可接受的折中**（同名艺术家会合并冷却，属于罕见且无害的情况）。若后续发现冲突，再改用稳定 id 即可 —— 本期不改，避免牵连 11 处前端入口。

### 7.3 冷却判定（纯函数，可单测）

```
is_in_cooldown(canonical_id, context_key, now, policy) -> bool
  policy = { cooldown_days: <自适应，见 7.4>, min_played_ms: 30_000, scope: Context }

  存在事件 e 满足：
    e.canonical_id == canonical_id
    e.completed == true
    e.bypass == false
    e.played_ms >= policy.min_played_ms
    (policy.scope == Global  OR  e.context_key == context_key)
    now - e.ended_at <= effective_cooldown_days * 86_400_000
```

**作用域默认 = 上下文隔离**（用户已决策）：冷却事件只绑定 `context_key`，切歌单即失效。

`policy.scope` 仍保留 `Global` 选项（跨上下文也冷却），默认 `Context`，由用户设置切换。

### 7.4 冷却期自适应：按曲库规模而非固定 30 天

**用户决策**：固定 30 天不合理 —— 若曲目数量不足以支撑 30 天的播放量，则 30 天冷却形同虚设（所有曲目早就轮完一遍，冷却期再长也无意义）。

**自适应规则**（纯函数，可单测）：

```
effective_cooldown_days(context, stats) -> u32
  n = 该上下文的曲目数
  r = 近 30 天平均每天「有效播完」的曲目数（completed && played_ms >= min_played_ms）
  若 r <= 0（无历史）        → 返回 DEFAULT_DAYS (30)
  若 n <= r * 1              → 返回 1        // 一天就能听完整个上下文，冷却无意义
  cycle_days = ceil(n / r)   // 按当前听法，一轮听完整个上下文需要的天数
  返回 clamp(cycle_days, 1, MAX_DAYS(365))
```

**含义**：冷却期 = "按当前收听速度，一轮听完这个上下文要多久"。这样：

- 3 首曲目的迷你歌单 → 冷却 1 天；
- 500 首日听 20 首 → 冷却约 25 天；
- 5000 首日听 50 首 → 冷却约 100 天。

**为什么这样比固定 30 天合理**：冷却的目的不是"多久不重播"，而是"**别在我一轮还没听完时就重播**"。一轮的时长由曲库规模和收听速度共同决定，用固定天数在两端都不准。

**参数**：

| 参数 | 默认 | 范围 | 说明 |
|---|---|---|---|
| 自适应开关 | 开 | 开/关 | 关时退回固定 30 天 |
| 固定天数（关闭自适应时） | 30 | 1–365 | 用户可覆盖 |
| `min_played_ms` | 30 000 | 固定 | 误触即走不算"听过" |

统计量 `r` 由 `play_events` 直接聚合得出（`COUNT(*) / 30`），无需新表。

### 7.5 冷却的语义：延后，而非排除

**用户明确的需求**（V4.2 澄清）：

> 随机播放，就应该播放完一轮，继续第二轮，永远循环曲库里的音乐。在第二轮的时候，可以重新新的随机顺序，不必和之前一样。

这条需求**锁定了随机播放的核心语义**：

| 语义 | 含义 |
|---|---|
| 一轮 | 当前队列的每首曲目**恰好播一次** |
| 轮次衔接 | 一轮结束 → **重新洗牌** → 下一轮（新顺序） |
| 无限循环 | 一直播下去，永不停止 |
| 顺序不重复 | 每轮的顺序与上一轮不同 |

**这正是当前代码的行为**（`handle.rs`）：

- `rebuild_shuffle_order()`（L1838）—— Fisher-Yates 洗牌 + `rotate_right` 把当前曲目旋到首位；
- `next_index()` 的 Shuffle 分支（L1918-1933）—— 沿 `shuffle_order` 前进，`pos + 1 < n` 取下一首；
- 一轮走完（`pos + 1 >= n`）→ `reshuffle_avoiding()`（L1858）**重新洗牌**，并避免立刻重播刚播完的那首 → 进入下一轮。

**因此冷却绝不能"排除"曲目** —— 排除会让一轮播不满，破坏"每首恰好一次 / 全部曲目都会播"。

**修正后的设计：冷却 = 延后（defer），不是排除（exclude）**

| | 排除（V4.1 原设计，已废弃） | **延后（V4.2 修正）** |
|---|---|---|
| 一轮覆盖 | ❌ 冷却中的曲目被跳过，一轮播不满 | ✅ 每首恰好一次，一首不落 |
| 轮次衔接 | ✅ | ✅ |
| 冷却的作用 | 硬跳过 | 把刚听过的歌**排到本轮靠后** |
| 「冷却集空」 | 会发生，需降级兜底 | **不会发生**（无排除，永远有歌可播） |

**实现**：`shuffle_order` 的构建改为**分段排序**：

```
构建一轮的 shuffle_order：
  1. 取当前上下文全部曲目 → 按「是否处于冷却」分为两组
       cooled  = 冷却中（近期听过）
       fresh   = 未冷却
  2. fresh 组：Fisher-Yates 随机洗牌（保留原有随机性）
  3. cooled 组：按「上次播放时间升序」排列
       → 最后听过的排在最后 → 它与下一轮开头的间隔最长
  4. 拼接：fresh ++ cooled
  5. 把当前曲目旋到首位（沿用现有 rebuild_shuffle_order 逻辑）
```

**效果**：一轮之内每首恰好播一次、顺序随机、无限循环 —— 全部保持。而刚听过的歌不会在下一轮开头立刻出现，被推到本轮后段，且听最多次的那首被推得最远。

**关键边界**：

- **冷却集为空是正常状态**，不是异常 —— 全部曲目都在冷却时，`fresh` 组为空、`cooled` 组就是全部曲目，顺序仍为随机洗牌（按上次播放时间排序），播放不中断；
- 因此 **V4.1 的 §7.6「冷却集为空时的降级」整节删除**；
- 冷却**只在 Shuffle 模式生效**：`Order` / `RepeatAll` / `RepeatOne` 是用户明确指定的播放意图，插曲延后反而是 bug；
- 显式点播（`player_play` 指定曲目）→ 立即播放，并写入 `bypass=1` 事件（显式意图优先于冷却）。

实现要点：`rebuild_shuffle_order(n, start)` 需从"纯 Fisher-Yates"扩展为"分组 + 分段拼接 + 旋首位"，仍是纯函数、可单测。

### 7.6 上下文栈：切走再切回，能接着播

**用户需求**：切换歌单后冷却失效是对的，但如果能**固化一个播放列表、切换后还能切回来继续原来的位置播放**，体验更好。

**设计**：`context_key` 隔离解决了"冷却该不该失效"，但引出新问题 —— 切回原歌单时，原来的播放位置也丢了（当前实现里 `play_once` 一旦收到新的 `context` 就整体替换 `self.context` + `self.index`，旧上下文无处安放）。

**解法：内存态上下文栈**（不持久化，符合"这个列表可以不持久化"）。

```
ContextStack（进程内内存，容量上限 N=10，LRU 淘汰）
  每层记录：
    context_key        // 如 playlist:{id}
    play_context       // 完整 PlayContext（source + source_id + track_ids）
    index              // 当时的曲目下标
    position_ms        // 当时的播放位置
    mode               // 当时的播放模式
    updated_at
```

**切换流程**（`handle.rs::play_once` 中 `self.context = Some(ctx)` 之前）：

```
1. 计算新 context_key
2. 若栈中已存在同 context_key 的层 → 复用该层（更新 index/position/mode），不新增
3. 否则 → 压入新层
4. 容量超限 → 淘汰最久未更新的一层
```

**切回流程**（用户再次点击同一歌单 / 专辑）：

```
1. 新 context_key 命中栈 → 取出该层
2. 用该层的 play_context 覆盖当前队列
3. 恢复到该层的 index，并在起播时 seek 到该层的 position_ms
```

**关键约束**：

| 约束 | 理由 |
|---|---|
| **仅内存，不持久化** | 用户明确"可以不持久化"；避免重启后恢复一个陈旧队列（与现有 `apply_pending_restore` 的启动恢复职责冲突） |
| 容量上限 10 层 | 防止长时间使用后内存无界增长 |
| 栈存 `track_ids` 快照 | 曲库变化（删歌）时按现有 `remap` 逻辑过滤失效 id |
| 位置恢复走已有的 `resume_position_for` 机制 | 复用现成的按曲目续播表，不新增存储 |

**与现有代码的衔接点**（已核实）：

- 切换点：`src-tauri/src/player/handle.rs:636`（`play_once` 中 `self.context = Some(ctx)`）；
- 曲库变更后的队列重映射：`handle.rs:330-350` 已有 `remap` 逻辑 —— 上下文栈的 `track_ids` 需同样过一遍；
- 前端构造 context 的 11 处入口（`App.vue` / `SongsView.vue` / `AlbumDetailView.vue` / `PlaylistsView.vue` / `ArtistDetailView.vue` / `RecentView.vue` / `FavoritesView.vue` / `useTrackActions.ts` / `lab/workspace/modules/RecentModule.vue` / `CueAlbumsView.vue` / `CueDetailView.vue`）—— **后端拦截，无需前端改造**，栈的读写全在 Rust 侧。

### 7.7 跨设备收敛（无需中心仲裁）

两端各自独立计算冷却，依赖的是**同步后的同一份 `play_events`**：

```
设备 A 播完 X → 写事件 → 同步给 B
设备 B 收到事件 → 写入本地 play_events → B 本地冷却过滤立即包含 X
```

不需要中心仲裁，因为：

- 事件是集合并集，无冲突；
- 冷却判定是**纯函数**（相同的事件集合 + 相同的 policy → 相同的结果）；
- policy 版本号随事件同步，策略升级时旧事件按新 policy 重新解释（无需重传）。

唯一的收敛延迟 = 一次同步往返（局域网内 < 1s）。这是可接受的最终一致。

---

## 八、端侧差异与 Android 约束

### 8.1 职责划分（对称，但活跃度不同）

| | 桌面端 | Android 端 |
|---|---|---|
| TCP 监听 | 常驻（托盘常在） | **仅 App 前台或播放中** |
| UDP 广播 announce | 常驻 | 仅前台 |
| 曲库规模 | 大（可能数千首） | 小 |
| 典型角色 | 曲目来源方 | 移动收听方 |

由于角色对称，任一端都可以发起续播接力，取决于"谁最后在播"。

### 8.2 Android 后台策略的适配

- **不新增前台服务类型** —— 复用现有的 `FOREGROUND_SERVICE_MEDIA_PLAYBACK`（已在 Manifest）。播放中 → 服务存活 → 同步通道天然存活；暂停 30 秒 demote 后同步通道降频但不中断；
- **不声明 `dataSync` 类型** —— 避开 Android 14 的 6 小时硬上限与 Play 上架审核风险；
- **Rust 侧直连网络** —— UDP/TCP/AES-GCM 全部在 Rust 完成，**无需新增 Kotlin 插件、无需 JNI**（这是选择 Rust 承载协议的又一收益）；
- **权限零新增** —— UDP 广播到 `255.255.255.255` 只需已有的 `INTERNET`。

### 8.3 缺失曲目降级

对端推送的曲目本地不存在时（`canonical_id` 无法映射）：

1. UI 提示"该曲目不在本机曲库"；
2. 提供"跳过并播放下一首"；
3. 提供"从对端获取文件"入口 —— **留作 Phase 4 可选模块**，不阻塞主流程。

播放流程本身**不得中断**：续播请求失败时静默保持本机当前状态。

---

## 九、工程前置条件

### 9.1 依赖变更（全部为已有 lock 内 crate，零联网）

| crate | 现状 | 用途 |
|---|---|---|
| `tokio` | 已在依赖，但**仅声明 `["sync","rt","time"]`** | **必须显式加 `"net"`、`"io-util"`** —— 否则 `tokio::net::TcpListener` 不可用（当前 `net` 只是靠传递依赖侥幸生效，属隐式依赖，必须显式声明） |
| `ring` | 0.17.14 在 lock（rustls 传递依赖） | Ed25519 / X25519 / HKDF / AES-GCM；提升为直接依赖 |
| `uuid` | 在 lock | 事件 ID / 配对码派生 |
| `socket2` | 在 lock | 枚举网卡接口用于 UDP 广播 |
| `sha2` | 已是直接依赖 | canonical_id |
| `serde` / `serde_json` | 已是直接依赖 | 帧载荷 |

**需联网获取（已刻意规避）**：`mdns-sd`（不用，改 UDP 广播）、`qrcode`（不用，改 6 位码）、`axum` / `tokio-tungstenite`（不用，改裸 TCP）、`chromaprint`（不用，复用现有 RMS 指纹）、`yjs` / `automerge`（不用，改事件日志 + 游标）。

### 9.2 依赖获取的联网前置（若未来确需）

本机 cargo 缓存中**不存在** `mdns-sd` / `qrcode` / `lz-string`。若后续决定启用 mDNS 增强发现，需先解决 crates.io 可达性；这被推迟到 Phase 3 之后，不阻塞主线。

### 9.3 Android 侧改动

- Manifest：**零新增权限**（主路径 UDP 广播不需要）；
- Kotlin：**零改动**（Phase 0-2 完全不需要 Kotlin）；
- `scripts/sync-android-sources.ps1` —— 若后续新增 mDNS 插件，需同步进 `src-tauri/gen/android`。

### 9.4 i18n 要求（项目强制规范）

所有新增用户可见文案必须走 `t()` 键 + `public/locales/{zh-CN,zh-TW,en,ja,ko}.json` **五语**资源，不得硬编码中文。新增文案清单：

- `sync.pair.*`（配对流程：显示码、确认、已配对、失败原因）
- `sync.device.*`（设备名、发现中、已连接、离线）
- `sync.resume.*`（续播提示：继续播放 / 曲目缺失 / 跳过）
- `sync.cooldown.*`（冷却设置：天数、作用域、已跳过数量）
- `errors.PEER_*` / `errors.SYNC_*`（配对失败、协议错误、证书不匹配）

---

## 十、分期实施路线

每个 Phase 结束都可独立验收、独立发布，**不追求一次做全**。

### Phase 0｜本地防重复（纯本地，零网络）

**目标**：把"跨轮/跨天冷却 + 上下文隔离"在单机上做对，为后续同步准备好事件日志。

| 文件 | 改动 |
|---|---|
| `src-tauri/src/library/db.rs` | 新增 `play_events` 表 + 索引 + 迁移 |
| `src-tauri/src/library/history.rs`（新） | 事件写入 / 查询 / `is_in_cooldown` 纯函数 / `effective_cooldown_days` 自适应计算 |
| `src-tauri/src/player/state.rs` | `PlayContextSource` 加 `Custom`；新增 `context_key()` 方法 |
| `src-tauri/src/player/context_stack.rs`（新） | 内存态上下文栈（10 层 LRU），切走/切回恢复位置 |
| `src-tauri/src/player/handle.rs` | 播放开始/结束写事件；`rebuild_shuffle_order` 改为「分组 + 分段拼接」（fresh 随机 / cooled 按上次播放时间升序）；Shuffle 模式下冷却曲目**延后**而非排除；`play_once` 接入上下文栈 |
| `src-tauri/src/commands/library.rs` | `library_cooldown_policy_get` / `_set` / `library_recent_plays` |
| `src/` | 设置页：自适应冷却开关、固定天数（1-365）、作用域切换、统计展示；全部走 i18n |

**验收**：

1. **随机播放一轮 = 每首恰好一次**，一轮结束自动重新洗牌进入下一轮，永不停止（**回归项：现有行为不得被破坏**）；
2. 刚听过的曲目在下一轮中被**延后**（排到本轮靠后），而不是被跳过 —— 一轮仍会播完全部曲目；
3. 手动点播照常立即播放，并记录 `bypass` 事件；
4. 切歌单后冷却失效（上下文隔离）；
5. 冷却期自适应：3 首迷你歌单的冷却期自动缩短到 1 天，500 首库按日均播放量算出约 25 天；
6. 切走再切回同一歌单，播放位置恢复到离开时的位置；
7. 播放 180 天以上的事件被裁剪，冷却判定不受影响。

### Phase 1｜曲目身份层

**目标**：本机为每首曲目算出 `canonical_id` 并落库，为跨设备对齐做准备。

| 文件 | 改动 |
|---|---|
| `src-tauri/src/library/duplicates.rs` | `compute_fingerprint` 提升为 `pub(crate)`；抽出入口 |
| `src-tauri/src/library/identity.rs`（新） | `canonical_id_for(track)`、`duration_bucket()`、`build_identity_map()` |
| `src-tauri/src/library/db.rs` | 新增 `track_identity` / `track_fingerprint` 表 |
| `src-tauri/src/library/scan.rs` | 扫描后异步补算指纹（沿用 `metadata_pending` 的懒加载思路，避免拖慢首扫） |

**验收**：重命名/移动目录后 `canonical_id` 不变；MP3 与 FLAC 同一录音得到同一 `canonical_id`。

### Phase 2｜配对与传输（Rust 侧）

**目标**：两台设备能自动发现、6 位码配对、建立加密连接。

| 文件 | 改动 |
|---|---|
| `src-tauri/Cargo.toml` | `tokio` 加 `net`/`io-util`；提升 `ring`/`uuid`/`socket2` 为直接依赖 |
| `src-tauri/src/sync/protocol.rs`（新） | 帧编解码、消息类型、版本协商 |
| `src-tauri/src/sync/identity.rs`（新） | 设备密钥管理、ed25519 签名/验证、SAS 码派生 |
| `src-tauri/src/sync/crypto.rs`（新） | x25519 ECDH、HKDF、AES-GCM 帧加解密 |
| `src-tauri/src/sync/discovery.rs`（新） | UDP 广播 announce/ack、网卡枚举 |
| `src-tauri/src/sync/peer.rs`（新） | TCP 监听与连接、握手、心跳、重连退避 |
| `src-tauri/src/library/db.rs` | 新增 `peers` / `pairings` 表 |
| `src-tauri/src/lib.rs` | 注册 `sync_*` 命令 |

**验收**：两台设备在同一 Wi-Fi 下自动出现在设备列表；6 位码配对成功；抓包看到的是密文。

### Phase 3｜续播接力

**目标**：核心诉求落地。

| 改动点 | 说明 |
|---|---|
| `src-tauri/src/sync/session.rs`（新） | 推送/接收当前播放快照（`canonical_id` + `positionMs` + `status`） |
| `src-tauri/src/player/handle.rs` | 收到快照 → 映射到本地曲目 → 生成"继续播放"提示 → 用户确认后接管 |
| `src-tauri/src/commands/player.rs` | `player_resume_from_peer` |
| `src/` | 续播横幅 / 弹窗；全部走 i18n |

**验收**：手机播到 2:00 暂停，电脑上点"继续"从 2:00 接着播；本地缺曲时降级提示不崩溃。

### Phase 4｜持久状态同步

**目标**：收藏、歌单、播放历史跨设备一致。

| 改动点 | 说明 |
|---|---|
| `src-tauri/src/sync/oplog.rs`（新） | `sync_events` 出站日志、`EVENTS` 批次、游标续传、幂等应用 |
| `src-tauri/src/library/store.rs` | 收藏/歌单的 tombstone 事件写入与合并应用 |
| `src-tauri/src/library/db.rs` | 新增 `sync_events` 表 |

**验收**：在 A 收藏的曲目，1 秒内在 B 出现；断网 10 分钟再连上，事件不丢不重。

### Phase 5（可选，不排期）｜文件按需获取

从对端拉取单个缺失文件（块级增量 + 断点续传）。**独立于状态同步**，不阻塞主线。

---

## 十一、风险与开放问题

| 风险 | 影响 | 缓解 |
|---|---|---|
| 客户端隔离 / 路由器禁用广播 | 自动发现失效 | 降级到 IP 手输；UI 明确提示"当前网络不支持自动发现" |
| Android 息屏 / 厂商省电杀后台 | 移动端掉线 | 协议容忍对端消失；重连指数退避；播放中借 `mediaPlayback` FGS 存活 |
| 指纹误判导致接错歌 | 续播到错误曲目 | 双阈值：元数据键相同 + 指纹距离 ≤ 0.12 才建映射；距离 > 0.12 宁可拒绝合并 |
| 指纹计算耗时 | 首次建映射有延迟 | 结果缓存 `track_fingerprint`；扫描后异步补算，不阻塞首扫 |
| 两台设备时钟漂移 | 冷却期边界偏差 | 排序用设备内单调 `seq`；冷却用 `wall_ts`，冷却期尺度（天级）不敏感 |
| 事件日志无限增长 | DB 膨胀 | **已定：保留 180 天，启动时 + 每 6 小时裁剪**（见 7.1.1） |
| 安全：局域网嗅探 | 状态泄露 | 配对后全程 AES-GCM；首次握手用 SAS 码人工确认对端身份 |
| 6 位码熵低 | 暴力猜测 | 码仅用于配对流程的一次性绑定，成功后立即改用 ed25519 长期身份 |
| 上下文栈与曲库变更不同步 | 栈内曲目已被删除 | 栈的 `track_ids` 复用现有 `remap` 逻辑过滤失效 id（`handle.rs:330-350`） |
| 上下文栈占用内存 | 长会话累积 | 容量上限 10 层 + LRU 淘汰；仅内存不持久化 |

### 决策记录（已由用户拍板）

| # | 议题 | 决定 | 落地位置 |
|---|---|---|---|
| 1 | 冷却作用域默认值 | **上下文隔离**（切歌单即失效）；保留"全局冷却"为可选开关 | §7.3 |
| 1b | 切换后如何不丢播放位置 | **新增内存态上下文栈**（10 层 LRU，不持久化），切回原歌单恢复到离开时的位置 | §7.6 |
| 2 | 冷却期天数 | **改为自适应**：按"一轮听完当前上下文需要多少天"计算（`ceil(曲目数 / 日均播放量)`，clamp 到 1–365）；曲库太小则无意义 → 冷却 1 天。可关闭自适应退回固定 30 天 | §7.4 |
| 3 | 事件日志保留期 | **保留 180 天**，启动时 + 每 6 小时裁剪；`ended_at IS NULL` 的悬挂事件另行清理 | §7.1.1 |
| 4 | mDNS 增强发现 | **延后**，Phase 3 之后按需评估；主路径始终是 UDP 广播 | §5.3 |
| 5 | 随机播放的语义 | **一轮 = 每首恰好一次 → 重新洗牌 → 下一轮 → 无限循环，每轮顺序不同**（现有代码已实现，V4 保持不变，作为回归基线） | §7.5 |
| 5b | 冷却对随机播放的影响方式 | **延后**（冷却中的曲目排到本轮靠后），**不是排除** —— 排除会破坏"一轮播满每首一次"。原「冷却集为空降级」整节删除 | §7.5 |

### 仍待确认

1. **跨设备冷却是否要求"同步延迟内立即生效"**：当前设计是最终一致（局域网内 < 1s），可接受 —— 除非实测有体感延迟。
2. **`Artist` 上下文用名称作 `source_id`**（`ArtistsView.vue:42`）：同名艺术家会合并冷却。罕见且无害，本期不改；如需修正要改前端 11 处入口。
3. **延后的强度**：当前设计是"冷却中的曲目全部排到 fresh 组之后"。若希望部分曲目留在随机位置（而非全部后置），可改为"只延后冷却期最紧的 N 首"—— 但会削弱"刚听完的歌不会立刻再来"的保证。默认全部后置。

---

## 十二、验收标准（端到端）

1. 桌面端与 Android 端在同一局域网，自动互相发现，无需手动输入 IP；
2. 6 位码配对，双方校验码一致后建立加密连接；
3. 设备 A 播放到 02:00 暂停，设备 B 出现"继续播放"提示，接管后从 02:00 续播；
4. 曲目在 B 本地缺失时，给出降级提示且不打断 B 当前播放；
5. A 播完的曲目进入冷却（天数按曲库规模自适应），A 与 B 的自动选曲均**将该曲延后**到本轮靠后（不跳过，一轮仍播满每首一次）；
6. 用户手动点播冷却内的曲目 → 照常播放，并记录 `bypass` 事件；
7. 切换歌单后，上一歌单的冷却不再抑制新歌单的选曲；
8. 切走再切回同一歌单，播放位置恢复到离开时的位置；
9. 断网 → 恢复 → 事件补齐且不重复应用；
10. 全程抓包看不到明文播放历史与曲目名；
11. 随机播放回归：一轮 = 每首恰好一次 → 自动重新洗牌 → 下一轮，顺序与上一轮不同，无限循环；
12. 所有新增用户可见文案均有 zh-CN / zh-TW / en / ja / ko **五语**键，无硬编码中文。
