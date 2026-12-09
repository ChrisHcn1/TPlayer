# TPlayer 车机端设计系统（Car Design System）· Penpot 导入包

> 对应你项目里已有的 `design/TPlayer-Amber-DesignSystem.svg`（桌面端琥珀金）与本包的车机端 SVG。
> 车机端不是桌面端的等比缩小，而是独立的一套交互契约：驾驶模式 / 停车模式双形态。

---

## 1. 包内内容

| 文件 | 内容 | 规格 |
|---|---|---|
| `01_Car_驾驶模式播放页.svg` | 行驶中形态：3 热区 + 语音，无歌词/无进度/无列表 | 1920×720 |
| `02_Car_停车模式曲库页_NightDrive.svg` | 停车形态：筛选 / 歌单 / 列表 / 正在播放面板 | 1920×720 |
| `03_Car_设置页_Settings.svg` | 驾驶模式开关、音频引擎独占、USB DSD 直读、4 主题色板 | 1920×720 |
| `04~07_Car_状态页_State_*.svg` | 驾驶中锁定 / 空曲库 / 扫描中 / 解码失败 | 1920×720 |
| `08_Themes_车机主题总览.svg` | 8 套车机主题总览（5 色块 + 组件预览 + HEX） | 1920×1768 |
| `09_Car_CarPlay竖屏适配.svg` | 800×1000 竖屏:胶囊筛选 / 横滑歌单 / 列表 / MiniBar | 800×1000 |

**合计 9 个画板、约 341 个命名图层。**

---

## 2. 单位口径（必须先对齐，否则导入即错位）

- 所有坐标与尺寸单位为 **px**，口径是 **dp × 2**。
- Penpot 导入后：把画板尺寸统一 **÷2** 即得到真实 dp（1920×720 → 960×360dp）。
- 关键规格：

| 规格 | dp | SVG 里的 px |
|---|---|---|
| 屏幕安全边距 | 24dp | 48 |
| 最小热区 | 76dp | 112 |
| 一级图标 | 44dp | 88 |
| 主文字（歌名） | 32dp | 64 |
| 次级文字（艺人） | 24dp | 48 |

---

## 3. 导入 Penpot（两种方式）

**方式 A · SVG 直接导入（推荐）**

1. Penpot 新建文件 `TPlayer Car Design System`，按类别建页面：`Boards / Components / Themes / States`
2. 依次 `File → Import`，按编号顺序导入（见下表）
3. 导入后逐个画板：选中 → 右侧面板把尺寸改为 960×360（CarPlay 为 400×500）
4. 把命名图层后缀统一去掉 `×2`：选中图层按比例缩放到 50%，或直接在 Flex 面板里重填

**方式 B · 交给 AI 通过 MCP 写入**

接好 Penpot MCP 后，把本 README + 任一 SVG 发给 AI，指令：
> 在 Penpot 当前页面按此 SVG 重建画板：保留所有 `inkscape:label` 作为图层名，把带 `Button/` `Track/` `Badge/` `Filter/` `Card/` `Chip/` `Seekbar/` 前缀的图层转为 Component，并用实例替换画板上的原始图层。尺寸口径为 dp×2，请统一 ÷2。

---

## 4. 导入顺序

```
01_Car_驾驶模式播放页.svg                              → Boards
02_Car_停车模式曲库页_NightDrive.svg                    → Boards
03_Car_设置页_Settings.svg                             → Boards
04_Car_状态页_State_A_驾驶中锁定.svg                    → States
05_Car_状态页_State_B_空曲库.svg                        → States
06_Car_状态页_State_C_扫描媒体库.svg                    → States
07_Car_状态页_State_D_解码失败.svg                      → States
08_Themes_车机主题总览.svg                             → Themes
09_Car_CarPlay竖屏适配.svg                             → Boards
```

---

## 5. 导入后必须做的三件事

1. **转组件**：`Button/Play`、`Button/Prev`、`Button/Next`、`Button/Voice`、`Badge/DSD`、`Filter/Chip`、`Track/Row`、`Card/Album`、`Seekbar/Base`、`Seekbar/Progress` → 转 Component，画板上用实例替换。否则 AI 读到的只是散装图层，后续生成代码会返工。
2. **建 Tokens**：按 `08_Themes` 里的 8 组 HEX 在 Penpot Tokens 面板建 color token，命名沿用 `color-bg` / `color-surface` / `color-accent` / `color-text` / `color-text-2`。
3. **绑交互**（Penpot 原生）：On click → Navigate to / Open overlay；驾驶页点击任何设置入口 → Open overlay 弹「功能已锁定」并设 `After delay 3s` 自动关闭；语音按钮 → Toggle overlay 展开听写面板。

---

## 6. 8 套车机主题配方

| # | 名称 | bg | surface | accent | 适用 |
|---|---|---|---|---|---|
| 01 | DriveSafe | `#000000` | `#0A0A0A` | `#7CFC8A` | 日间强光、最高对比 |
| 02 | NightDrive | `#161A1F` | `#20262E` | `#6FD3C7` | 夜间 / 隧道 |
| 03 | WarmCabin | `#1C1714` | `#2A221C` | `#E8A33D` | 暖色氛围灯内饰 |
| 04 | WinterIce | `#F5F8FC` | `#FFFFFF` | `#3B9AE1` | 浅色车机 / 冬季 |
| 05 | CoralDrive | `#FBF8F5` | `#FFFFFF` | `#F27A5E` | 年轻化品牌 |
| 06 | DuskViolet | `#F6F5F8` | `#FFFFFF` | `#8B7FB8` | 高端车型 |
| 07 | MintAmberHeritage | `#121417` | `#1A1C20` | `#D8A23A` | **继承琥珀金设计系统品牌色** |
| 08 | AmberNight | `#12100D` | `#1E1A14` | `#E8A33D` | 琥珀夜驾 |

**主题模型**：中性色（bg/surface/text）随昼夜切换，品牌色（accent）独立切换。
两者解耦后，代码里只需 1 组变量 + 4 个覆盖，不必写 8 套组件。

---

## 7. 与桌面端琥珀金系统的关系

| 维度 | 桌面端（amber） | 车机端（本包） |
|---|---|---|
| 强调色 | `#D8A23A` 琥珀金 | 可由用户切换，07 号主题继承琥珀金 |
| 金色语义 | 仅用于「音质徽标 + 当前播放」 | 保留，且仅驾驶安全模式下允许荧光绿例外 |
| 字号 | 14px 正文 | 24dp 次级 / 32dp 主文字（2 倍以上） |
| 热区 | ≥48px | ≥76dp |
| 信息密度 | 五区网格 + 右栏 | 驾驶页砍到 3 热区，停车页才解锁完整列表 |

---

## 8. 必须注意的实现约束

1. CarPlay 标准模板**不显示同步歌词** → 歌词只放在停车模式页，驾驶页一律不出现。
2. 曲库列表在车机上**必须分页**（CarPlay 单次模板上限约 500 项，封面图不懒加载）。
3. 车载音频焦点会被导航语音抢占 → 设置页里的「独占模式」对应 `AudioManager` 音频焦点申请，不是 UI 开关而已。
4. 驾驶模式锁屏是**由车速信号驱动的状态**，不是用户开关 → `State_A` 画板应能通过交互自动进入，用户不可关闭。
