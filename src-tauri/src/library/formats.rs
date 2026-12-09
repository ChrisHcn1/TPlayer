//! 支持格式的**唯一权威定义**（2026-12-08 任务「扫描漏 PCM」落地）。
//!
//! 过去扫描器（`library::scan::SUPPORTED_EXT`）与内置解码器
//! （`player::builtin::BUILTIN_EXT`）各写一份扩展名清单，靠注释人工对齐，
//! 一旦漏改就会出现「入库了播不了 / 能播的扫不到」的错位。现两处均改为
//! 引用本模块常量，并由单元测试保证「播放 ⊆ 索引」永不失守。
//!
//! 两份清单语义不同、**故意不相等**：
//! - [`INDEX_EXT`]：扫描入库白名单——索引范围 ≥ 播放范围，dsf/dts/ape 等
//!   可入库展示，播放时若引擎无法解码会以明确错误事件反馈；
//! - [`PLAYABLE_EXT`]：内置解码器（symphonia / rodio + ffmpeg）直接可播的
//!   子集，冷门无损（ape/wv/tta…）与 DSD 走 FFmpeg.wasm / sacd_extract 兜底。
//!
//! mp4 / mkv / webm 属视频容器（即使其中可能含音频轨），产品边界为纯音频
//! 播放器，两份清单均不收录；存量条目的处理见 `scan::LEGACY_EXT`。

/// 可被内置解码器直接播放的扩展名（原 `player::builtin::BUILTIN_EXT`）。
pub const PLAYABLE_EXT: &[&str] = &[
    "flac", "wav", "wave", "aif", "aiff", "caf", "m4a", "aac", "mp3", "ogg", "oga", "opus",
];

/// 扫描入库的扩展名白名单（原 `library::scan::SUPPORTED_EXT`）。
///
/// 与 `PLAYABLE_EXT` 同源维护于本文件，单元测试保证前者是后者的超集。
pub const INDEX_EXT: &[&str] = &[
    // 可直接解码播放（symphonia 内置 / 桌面 rodio + ffmpeg）
    "mp3", "flac", "wav", "wave", "ogg", "oga", "opus", "aac", "m4a", "aif", "aiff", "caf",
    // 可索引（lofty 读取标签或回退文件名），播放走 FFmpeg 兜底
    "wma", "ape", "wv", "tta", "tak", "dsf", "dff", "dts", "thd", "mlp",
    // 自编译 FFmpeg 已编入 AIFF/AU demuxer + PCM 解码；WMA/AMR decoder 未编入，不收录
    "aifc", "au", "snd",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// 防错位核心断言：能播的必须能被扫到，否则曲目永远进不了库。
    #[test]
    fn playable_ext_is_subset_of_index_ext() {
        for ext in PLAYABLE_EXT {
            assert!(
                INDEX_EXT.contains(ext),
                "播放白名单中的 `{ext}` 未纳入扫描索引白名单——两边必须同源维护"
            );
        }
    }

    #[test]
    fn ext_lists_have_no_duplicates() {
        for (name, list) in [("PLAYABLE_EXT", PLAYABLE_EXT), ("INDEX_EXT", INDEX_EXT)] {
            let mut seen = std::collections::HashSet::new();
            for ext in list {
                assert!(seen.insert(*ext), "{name} 中出现重复项 `{ext}`");
            }
        }
    }

    /// PCM 主力格式必须同时在两份清单里——「扫描只收 DSD」类回归的守门测试。
    #[test]
    fn core_pcm_formats_are_indexed_and_playable() {
        for ext in ["flac", "mp3", "wav", "m4a", "aac", "ogg", "opus"] {
            assert!(INDEX_EXT.contains(&ext), "`{ext}` 不在扫描白名单");
            assert!(PLAYABLE_EXT.contains(&ext), "`{ext}` 不在播放白名单");
        }
        // DSD 可索引（展示），由 sacd/FFmpeg 兜底播放，不属内置解码子集
        assert!(INDEX_EXT.contains(&"dsf") && INDEX_EXT.contains(&"dff"));
        // 新增的 FFmpeg 可解码冷门 PCM 后缀必须留在索引白名单内
        for ext in ["aifc", "au", "snd"] {
            assert!(INDEX_EXT.contains(&ext), "`{ext}` 不在扫描白名单");
        }
    }
}
