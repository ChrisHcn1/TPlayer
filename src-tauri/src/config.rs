//! 应用配置：曲库目录白名单、在线模块开关、启动扫描等

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cover::{clamp_thumb_max, COVER_THUMB_MAX};
use crate::error::{AppError, AppResult};
use crate::player::engine::EqConfig;
use crate::player::limiter::LimiterConfig;

/// 当前配置格式版本。新增/重构字段时递增，旧配置缺该字段按 0 处理（视为旧版）。
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// 持久化到 config.json 的应用配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// 配置格式版本；旧配置缺字段时回落 0，读取后由 save 写回当前版本。
    #[serde(rename = "schemaVersion", default)]
    pub schema_version: u32,
    /// 曲库目录白名单（同时作为扫描根目录）
    ///
    /// 注意：**刻意不加 `#[serde(default)]`**。`settings_save` 为整体替换语义，
    /// 若缺字段回落为空 Vec，会把用户已配置的曲库目录静默清空；此处宁可反序列化
    /// 报错（前端会记录日志），也不接受"缺字段 = 清空白名单"。
    #[serde(rename = "libraryDirs")]
    pub library_dirs: Vec<String>,
    /// 在线模块开关（默认关闭）
    #[serde(rename = "scanOnStartup")]
    pub scan_on_startup: bool,
    /// 界面语言
    pub locale: String,
    /// 在线服务配置
    #[serde(default)]
    pub online: OnlineConfig,
    /// 交叉淡化配置
    #[serde(default)]
    pub crossfade: CrossfadeConfig,
    /// 音量归一化 ReplayGain 配置（旧配置缺省时回落默认：开启、目标 -14 LUFS）
    #[serde(default)]
    pub replaygain: ReplayGainConfig,
    /// 实验室均衡器配置（默认关闭，频段增益均为 0）
    #[serde(default)]
    pub eq: EqConfig,
    /// 真峰值限制器配置（默认开启，-1dBFS 阈值）
    #[serde(default)]
    pub limiter: LimiterConfig,
    /// 音频输出设备配置（桌面端；None = 系统默认设备）
    #[serde(default)]
    pub audio: AudioConfig,
    /// 目录自动监控配置（旧配置缺省时回落默认：开启）
    #[serde(default)]
    pub watch: WatchConfig,
    /// 关闭窗口时的行为：false（默认）= 隐藏到托盘驻留（既有行为）；
    /// true = 点击右上角 X 直接退出程序，不驻留托盘。
    #[serde(rename = "quitOnClose", default)]
    pub quit_on_close: bool,
    /// 实验室（Lab）功能开关与状态。默认全关、空状态，绝不影响的既有功能。
    #[serde(default)]
    pub lab: LabConfig,
    /// 自动更新相关持久化状态（每日节流 / 跳过版本 / 安装记录）。
    #[serde(default)]
    pub updater: UpdaterConfig,
    /// 展示用封面缩略图最大边长（px）。车机/弱 GPU 设备调小可显著降低位图内存与解码开销。
    #[serde(rename = "coverMaxSize", default)]
    pub cover_max_size: u32,
    /// 设置页视图模式：`simple`（默认，常规模式）/ `advanced`（高级模式）。
    ///
    /// 只控制设置项与页签的可见性，不影响任何设置项本体与播放行为。
    /// 必须随配置持久化：`settings_save` 为整体替换语义，若不在此结构声明该字段，
    /// 前端写入的视图模式会被反序列化丢弃，重启后回落常规模式。
    #[serde(rename = "settingsMode", default = "default_settings_mode")]
    pub settings_mode: String,
}

/// 设置页视图模式默认值：常规模式（隐藏低频高级项）。
fn default_settings_mode() -> String {
    "simple".to_string()
}

/// 实验室配置：各实验功能开关。
///
/// 设计约束（确保与主项目完全隔离、不影响现有功能）：
/// - 用 `id -> bool` 一张表驱动，**新增功能只改前端注册表**，无需改此结构；
/// - 默认空表 → 所有实验功能默认关闭；
/// - 仅由独立的 `lab_*` 命令读写，与 `settings_save`（整体替换）解耦，
///   避免实验开关被设置的保存链路覆盖丢失。
///
/// 关于「上线」：实验功能只有「关闭 / 开启」两种状态；功能满足需求后由开发者把它
/// 并入正式版（代码迁出 src/lab），届时从注册表移除条目即可，无需在此保留状态机。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LabConfig {
    /// 功能 id → 是否开启（缺省视为关闭）
    #[serde(rename = "features", default)]
    pub features: std::collections::HashMap<String, bool>,
    /// 实验功能的细粒度配置（功能 id → 任意 JSON）。
    /// 与 `features` 分开：开关状态保持简单的 bool 表，参数按功能各自解释。
    #[serde(default)]
    pub settings: std::collections::HashMap<String, serde_json::Value>,
}

impl LabConfig {
    /// 功能是否开启（缺省 false）
    pub fn is_enabled(&self, id: &str) -> bool {
        self.features.get(id).copied().unwrap_or(false)
    }
}

/// 自动更新持久化状态
///
/// 与前端 settings store 的 `updater` 字段对齐；全部字段带 `#[serde(default)]`，
/// 旧版本配置缺省时回落默认值，绝不因缺字段导致整体 `settings_save` 反序列化失败。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdaterConfig {
    /// 是否在启动后自动静默检查更新（默认开启）
    #[serde(rename = "autoCheck")]
    pub auto_check: bool,
    /// 上次成功检查的时间戳（毫秒），用于「每日首次」节流；0 表示从未检查
    #[serde(rename = "lastCheckMs")]
    pub last_check_ms: i64,
    /// 用户选择跳过的版本号；该版本不再提示，出现更新的版本才再次提示
    #[serde(rename = "skippedVersion")]
    pub skipped_version: Option<String>,
    /// 最近一次成功安装完成的版本号；下次启动据此一次性提示「已是最新版本」后清除
    #[serde(rename = "lastInstalledVersion")]
    pub last_installed_version: Option<String>,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            auto_check: true,
            last_check_ms: 0,
            skipped_version: None,
            last_installed_version: None,
        }
    }
}

/// 目录自动监控配置
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchConfig {
    /// 是否启用曲库目录自动监控（默认开启：放新歌自动入库、删除自动移除）
    #[serde(rename = "enabled")]
    pub enabled: bool,
}

impl Default for WatchConfig {
    fn default() -> Self {
        // Android 曲库直接读取用户所选目录的真实路径：新增音乐由应用内「立即扫描」
        // 或设置页的目录同步刷新，车机 / 外接存储的变更无法被 notify 稳定感知。
        // 常驻 notify 线程 + 150ms 轮询在这里只带来耗电与重复扫描，默认关闭；
        // 桌面端保持开启（用户可直接往受监控目录放歌）。
        #[cfg(target_os = "android")]
        let enabled = false;
        #[cfg(not(target_os = "android"))]
        let enabled = true;
        Self { enabled }
    }
}

/// 音量归一化 ReplayGain 配置
///
/// `#[serde(default)]`：容忍前端只发 `{ "enabled": true }`（历史 bug 根因——
/// 缺 `targetLufs` 曾使整个 `settings_save` 反序列化失败，进而曲库目录等设置无法落盘）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplayGainConfig {
    /// 是否启用（默认开启）
    #[serde(rename = "enabled")]
    pub enabled: bool,
    /// 目标综合响度（LUFS，默认 -14，与主流流媒体平台一致）
    #[serde(rename = "targetLufs")]
    pub target_lufs: f32,
    /// 增益模式："track"（单曲级，默认）或 "album"（专辑级，整专辑不忽大忽小）
    #[serde(rename = "mode", default)]
    pub mode: String,
}

impl Default for ReplayGainConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            target_lufs: -14.0,
            mode: "track".to_string(),
        }
    }
}

/// 交叉淡化曲线（缺省 equalPower 保证旧 config 兼容）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CrossfadeCurve {
    /// 等功率：cos/sin，中点平方和=1，响度最平坦（默认）
    EqualPower,
    /// 等幅：old = 1-t，new = t，中点线性叠加（部分人偏好）
    EqualGain,
    /// 快速切歌：old 迅速淡出、new 迅速淡入（短交叉区）
    Fast,
}

impl Default for CrossfadeCurve {
    fn default() -> Self {
        Self::EqualPower
    }
}

impl CrossfadeCurve {
    /// 引擎线程的曲线编号：`fade_gain::crossfade_gains_curve` 使用同一约定。
    pub fn code(self) -> u8 {
        match self {
            Self::EqualPower => 0,
            Self::EqualGain => 1,
            Self::Fast => 2,
        }
    }

    /// 把前端下发的曲线字符串解析为枚举；未知值回落默认（等功率）。
    pub fn parse(value: &str) -> Self {
        match value {
            "equalGain" => Self::EqualGain,
            "fast" => Self::Fast,
            _ => Self::EqualPower,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CrossfadeConfig {
    /// 是否启用交叉淡化（默认开启）
    #[serde(rename = "enabled")]
    pub enabled: bool,
    /// 交叉淡化时长（毫秒，0~3000，默认 1000ms）
    pub duration_ms: u64,
    /// 淡化曲线；旧配置缺字段按 equalPower 兼容
    #[serde(default)]
    pub curve: CrossfadeCurve,
}

impl Default for CrossfadeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_ms: 1000,
            curve: CrossfadeCurve::EqualPower,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OnlineConfig {
    /// 在线模块是否启用
    pub enabled: bool,
    /// 是否允许上传本地曲库信息（默认 false，且即使 enabled=true 也需此为 true 才上传）
    #[serde(rename = "allowLibraryUpload")]
    pub allow_library_upload: bool,
    /// 在线服务提供商（仅作为总开关标识：none 表示未启用；其余视为已启用）
    pub provider: String,
    /// 在线歌词源回退顺序（免 Key 多源）；空 = 全部启用（netease → qq → kugou）
    #[serde(rename = "lyricsProviders", default)]
    pub lyrics_providers: Vec<String>,
}

impl Default for OnlineConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_library_upload: false,
            provider: "none".to_string(),
            lyrics_providers: vec![
                "netease".to_string(),
                "qq".to_string(),
                "kugou".to_string(),
            ],
        }
    }
}

/// 音频输出设备配置。
/// `output_device` 存 cpal 设备名（cpal 0.15 无稳定跨会话 id）；
/// None 表示跟随系统默认设备。Android 不使用此配置。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioConfig {
    pub output_device: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        // 车机 / Android WebView 默认更保守，避免大位图把渲染进程拖垮；桌面维持原值。
        #[cfg(target_os = "android")]
        let cover_max_size = 256;
        #[cfg(not(target_os = "android"))]
        let cover_max_size = COVER_THUMB_MAX;
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            library_dirs: Vec::new(),
            scan_on_startup: true,
            locale: "zh-CN".to_string(),
            online: OnlineConfig::default(),
            crossfade: CrossfadeConfig::default(),
            replaygain: ReplayGainConfig::default(),
            eq: EqConfig::default(),
            limiter: LimiterConfig::default(),
            audio: AudioConfig::default(),
            watch: WatchConfig::default(),
            quit_on_close: false,
            lab: LabConfig::default(),
            updater: UpdaterConfig::default(),
            cover_max_size,
            settings_mode: default_settings_mode(),
        }
    }
}

impl AppConfig {
    /// 收敛脏值与旧版字段；所有读写入口都会调用，避免非法尺寸进入解码/缓存路径。
    pub fn normalize(&mut self) {
        if self.schema_version == 0 {
            self.schema_version = CONFIG_SCHEMA_VERSION;
        }
        if self.cover_max_size == 0 {
            self.cover_max_size = Self::default().cover_max_size;
        }
        self.cover_max_size = clamp_thumb_max(self.cover_max_size);
        // 视图模式只有 simple / advanced 两种：脏数据一律回落常规模式，
        // 避免前端拿到未知值后页签过滤逻辑失效。
        if self.settings_mode != "advanced" {
            self.settings_mode = default_settings_mode();
        }
    }

    /// 读取配置。文件缺失正常回落默认；内容损坏时先把原文件备份为 `config.json.bak`
    /// 再回落默认，避免半写入 / 截断的配置被静默当作空配置（曾导致曲库白名单丢失）。
    pub fn load(path: &PathBuf) -> Self {
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(_) => return Self::default(),
        };
        match serde_json::from_str::<AppConfig>(&content) {
            Ok(mut cfg) => {
                // 旧版配置（缺 schemaVersion = 0）先归一到当前版本；字段迁移由 serde default 承担。
                cfg.normalize();
                cfg
            }
            Err(_) => {
                let backup = path.with_extension("json.bak");
                let _ = std::fs::copy(path, &backup);
                Self::default()
            }
        }
    }

    /// 原子写入：先写同目录临时文件，再 rename 覆盖目标，避免进程中断留下半截 JSON。
    pub fn save(&self, path: &PathBuf) -> AppResult<()> {
        let parent = path.parent().ok_or_else(|| {
            AppError::Config("配置文件路径无父目录".to_string())
        })?;
        std::fs::create_dir_all(parent)
            .map_err(|e| AppError::Config(format!("创建配置目录失败: {}", e)))?;

        let json = serde_json::to_string_pretty(self)
            .map_err(|e| AppError::Config(format!("序列化配置失败: {}", e)))?;

        // 临时文件与目标同目录，保证 rename 是原子操作（跨盘符 rename 不保证原子）。
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &json)
            .map_err(|e| AppError::Config(format!("写入 config 临时文件失败: {}", e)))?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            AppError::Config(format!("替换 config.json 失败: {}", e))
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 前端 `settings_save` 实际发送的形状：replaygain 只有 enabled、缺 targetLufs。
    /// 修复前该载荷会因 `missing field targetLufs` 整体反序列化失败，
    /// 使曲库白名单等所有设置无法落盘（表现为"已添加目录却报未配置曲库目录"）。
    #[test]
    fn deserialize_frontend_payload_without_target_lufs() {
        let json = r#"{
            "locale": "zh-CN",
            "libraryDirs": ["E:\\KwDownload"],
            "online": { "enabled": false, "allowLibraryUpload": false, "provider": "none" },
            "scanOnStartup": true,
            "crossfade": { "enabled": true, "duration_ms": 1000 },
            "replaygain": { "enabled": true },
            "watch": { "enabled": true }
        }"#;

        let cfg: AppConfig = serde_json::from_str(json).expect("前端载荷应可反序列化");
        assert_eq!(cfg.library_dirs, vec!["E:\\KwDownload".to_string()]);
        assert!(cfg.replaygain.enabled);
        assert_eq!(cfg.replaygain.target_lufs, -14.0);
    }

    /// 旧版本配置缺失 replaygain / watch 两个可选段：整体仍可解析并回落默认。
    #[test]
    fn deserialize_legacy_payload_missing_optional_sections() {
        let json = r#"{
            "locale": "zh-CN",
            "libraryDirs": [],
            "online": { "enabled": false, "allowLibraryUpload": false, "provider": "none" },
            "scanOnStartup": true,
            "crossfade": { "enabled": true, "duration_ms": 1000 }
        }"#;

        let cfg: AppConfig = serde_json::from_str(json).expect("旧配置应可解析");
        assert!(cfg.replaygain.enabled);
        assert_eq!(cfg.replaygain.target_lufs, -14.0);
        assert!(cfg.watch.enabled);
    }

    /// 边界：libraryDirs 缺失必须报错。
    /// `settings_save` 是整体替换，若缺字段静默回落为空会清空用户曲库白名单。
    #[test]
    fn deserialize_missing_library_dirs_is_rejected() {
        let json = r#"{
            "locale": "zh-CN",
            "online": { "enabled": false, "allowLibraryUpload": false, "provider": "none" },
            "scanOnStartup": true,
            "crossfade": { "enabled": true, "duration_ms": 1000 }
        }"#;

        assert!(
            serde_json::from_str::<AppConfig>(json).is_err(),
            "缺少 libraryDirs 应被拒绝，避免静默清空白名单"
        );
    }

    /// 落盘 → 读取往返：曲库白名单与嵌套配置保持不变。
    #[test]
    fn save_then_load_roundtrip_preserves_config() {
        let dir = std::env::temp_dir().join(format!("tplayer-cfg-test-{}", std::process::id()));
        let path = dir.join("config.json");

        let mut cfg = AppConfig::default();
        cfg.library_dirs = vec!["E:\\KwDownload".to_string(), "\\\\nas\\music".to_string()];
        cfg.crossfade.enabled = false;
        cfg.crossfade.duration_ms = 500;
        cfg.save(&path).expect("保存应成功");

        let loaded = AppConfig::load(&path);
        assert_eq!(loaded.library_dirs, cfg.library_dirs);
        assert!(!loaded.crossfade.enabled);
        assert_eq!(loaded.crossfade.duration_ms, 500);
        assert_eq!(loaded.replaygain.target_lufs, -14.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 边界：损坏 / 非法 JSON 回落默认，不 panic。
    #[test]
    fn load_corrupted_file_falls_back_to_default() {
        let dir = std::env::temp_dir().join(format!("tplayer-cfg-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, "{ not valid json").unwrap();

        let loaded = AppConfig::load(&path);
        assert!(loaded.library_dirs.is_empty());
        assert!(loaded.scan_on_startup);
        assert_eq!(loaded.replaygain.target_lufs, -14.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 边界：文件不存在时回落默认（首次启动）。
    #[test]
    fn load_missing_file_falls_back_to_default() {
        let path = std::env::temp_dir().join(format!("tplayer-cfg-none-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let loaded = AppConfig::load(&path);
        assert!(loaded.library_dirs.is_empty());
        assert!(loaded.watch.enabled);
    }

    /// 损坏配置读取前应备份为 .bak，便于用户找回曲库白名单。
    #[test]
    fn load_corrupted_file_creates_backup() {
        let dir = std::env::temp_dir().join(format!("tplayer-cfg-bak-{}-{}", std::process::id(), 1));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let corrupt = "{ truncated";
        std::fs::write(&path, corrupt).unwrap();

        let _ = AppConfig::load(&path);
        let backup = dir.join("config.json.bak");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), corrupt);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 保存后落盘带当前 schemaVersion，且无临时文件残留（原子 rename 已清理）。
    #[test]
    fn save_writes_schema_version_and_leaves_no_tmp() {
        let dir = std::env::temp_dir().join(format!("tplayer-cfg-schema-{}-{}", std::process::id(), 1));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        AppConfig::default().save(&path).expect("保存应成功");
        let loaded = AppConfig::load(&path);
        assert_eq!(loaded.schema_version, CONFIG_SCHEMA_VERSION);
        assert!(!dir.join("config.json.tmp").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
