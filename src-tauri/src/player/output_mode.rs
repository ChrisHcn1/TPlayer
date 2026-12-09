//! 音频输出模式：共享（Shared）与独占（Exclusive）；DSD 输出：PCM 与 DoP
//!
//! 职责：
//!  - 定义 `OutputMode` 枚举，作为「共享输出 / 独占输出」的唯一真相源；
//!  - 定义 `DsdMode` 枚举（PCM 解码 / DoP 直通）与「请求 → 实际生效」换算；
//!  - 提供 serde 序列化（前端命令传参）与字符串解析（事件载荷 / 配置文件）；
//!  - 纯函数、无平台调用，便于在任意平台单测。
//!
//! 不负责：
//!  - 真正的独占通道初始化 —— Windows WASAPI / Linux ALSA / macOS CoreAudio
//!    分别由 `wasapi_exclusive` / `alsa_exclusive` / `coreaudio_hog` 各自实现；
//!  - 输出流的打开与播放循环 —— 属于 `engine` 域。
//!
//! 设计约束（全局）：
//!  - 独占输出默认关闭（`OutputMode::default() == Shared`）；
//!  - 独占初始化失败必须优雅回退到共享，不得 panic —— 判定逻辑收敛在本模块的
//!    纯函数里，平台后端只负责「成功 / 失败」两种结果。

use serde::{Deserialize, Serialize};

/// 音频输出模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum OutputMode {
    /// 共享输出（默认）：经系统混音器播放，兼容性最好
    #[default]
    Shared,
    /// 独占输出：应用独占声卡，绕过系统混音（bit-perfect 潜力更高）
    Exclusive,
}

impl OutputMode {
    /// 序列化为前端 / 事件载荷使用的字符串
    pub fn as_str(&self) -> &'static str {
        match self {
            OutputMode::Shared => "shared",
            OutputMode::Exclusive => "exclusive",
        }
    }

    /// 是否为独占模式
    pub fn is_exclusive(&self) -> bool {
        matches!(self, OutputMode::Exclusive)
    }

    /// 解析字符串；未知值一律回落共享模式。
    ///
    /// 不返回 Result / 不 panic：脏数据（手改配置、事件载荷被篡改）最多让用户
    /// 回到共享输出，绝不能因此中断启动或让播放崩溃。
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "exclusive" => OutputMode::Exclusive,
            _ => OutputMode::Shared,
        }
    }
}

/// DSD 输出模式（持久化在 player_config.json）。
///
/// 与 `OutputMode` 一样是「用户请求」，落库后由命令层换算成**实际生效值**：
/// 当前平台的输出链路不支持 DoP 时，一律按 `Pcm` 生效（DSD 由进程内 FFmpeg
/// 解码为 PCM），绝不因为开关存在就报错。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum DsdMode {
    /// 解码为 PCM（默认，与历史行为一致）。
    #[default]
    Pcm,
    /// 原生 DoP 直通；条件不满足时回退 PCM。
    Dop,
}

impl DsdMode {
    /// 序列化为前端 / 事件载荷使用的字符串
    pub fn as_str(&self) -> &'static str {
        match self {
            DsdMode::Pcm => "pcm",
            DsdMode::Dop => "dop",
        }
    }

    /// 解析字符串；未知值一律回落 PCM（脏数据绝不能中断播放或启动）。
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "dop" => DsdMode::Dop,
            _ => DsdMode::Pcm,
        }
    }

    /// 是否为 DoP 直通
    pub fn is_dop(&self) -> bool {
        matches!(self, DsdMode::Dop)
    }

    /// 把「用户请求」换算成「实际生效」：平台不支持 DoP 时强制回退 PCM。
    pub fn effective(self, dop_supported: bool) -> Self {
        if dop_supported {
            self
        } else {
            DsdMode::Pcm
        }
    }
}

/// 输出模式变更事件名。
///
/// 设置成功后广播；独占初始化失败时的回退通知复用同一通道（载荷里的 `mode`
/// 始终是**实际生效**的模式，而不是用户请求的模式）。
pub const OUTPUT_MODE_CHANGED_EVENT: &str = "player://output-mode-changed";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_shared() {
        assert_eq!(OutputMode::default(), OutputMode::Shared);
        assert!(!OutputMode::default().is_exclusive());
    }

    #[test]
    fn serde_uses_camel_case_names() {
        assert_eq!(
            serde_json::to_string(&OutputMode::Exclusive).unwrap(),
            "\"exclusive\""
        );
        assert_eq!(
            serde_json::to_string(&OutputMode::Shared).unwrap(),
            "\"shared\""
        );
        let back: OutputMode = serde_json::from_str("\"exclusive\"").unwrap();
        assert_eq!(back, OutputMode::Exclusive);
    }

    #[test]
    fn parse_unknown_falls_back_to_shared() {
        assert_eq!(OutputMode::parse("exclusive"), OutputMode::Exclusive);
        assert_eq!(OutputMode::parse(" EXCLUSIVE "), OutputMode::Exclusive);
        assert_eq!(OutputMode::parse("bogus"), OutputMode::Shared);
        assert_eq!(OutputMode::parse(""), OutputMode::Shared);
    }

    #[test]
    fn as_str_matches_serde_form() {
        for mode in [OutputMode::Shared, OutputMode::Exclusive] {
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{}\"", mode.as_str()));
        }
    }

    #[test]
    fn dsd_default_is_pcm_and_parses_leniently() {
        assert_eq!(DsdMode::default(), DsdMode::Pcm);
        assert_eq!(DsdMode::parse("dop"), DsdMode::Dop);
        assert_eq!(DsdMode::parse(" DOP "), DsdMode::Dop);
        assert_eq!(DsdMode::parse("bogus"), DsdMode::Pcm);
        assert_eq!(serde_json::to_string(&DsdMode::Dop).unwrap(), "\"dop\"");
        assert!(DsdMode::Dop.is_dop() && !DsdMode::Pcm.is_dop());
    }

    #[test]
    fn dsd_effective_forces_pcm_when_platform_cannot_do_p() {
        assert_eq!(DsdMode::Dop.effective(false), DsdMode::Pcm);
        assert_eq!(DsdMode::Dop.effective(true), DsdMode::Dop);
        assert_eq!(DsdMode::Pcm.effective(true), DsdMode::Pcm);
    }
}
