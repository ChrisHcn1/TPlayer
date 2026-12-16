//! 阶段二 A 段：滚动歌词多格式解析（Rust 侧）
//!
//! 对外提供：
//! - `LyricResult` / `RichLyricLine` / `LyricSegment` 三个 serde `camelCase` 契约；
//! - `decode_lyrics_bytes`：歌词字节流编码探测（UTF-8 BOM / UTF-8 / UTF-16 BOM /
//!   严格 UTF-8 校验 / GB18030 回落）；
//! - `parse_rich`：多格式识别与解析（KRC / YRC / QRC / ASS / SRT / VTT / 逐字 LRC /
//!   LRC / unknown），只识别不解密，加密格式如实标记 `encrypted`；
//! - `parse_embedded`：音频内嵌歌词标签（如 ID3v2 USLT）解析；
//! - `lyrics_load_rich`：新增 Tauri 命令，复用既有本地优先来源链
//!   （内嵌标签 → 同名边车 → 在线匹配）后按新契约返回，不再返回 `Lyrics`。
//!
//! 兼容红线：`parser.rs` 的既有 `parse` / offset 持久化行为不受影响；
//! 本模块不读写 `lyrics_offsets.json` 之外的任何新状态，唯一副作用是读取偏移用于回填。

use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::lyrics::formats::{self, ParsedLines};
use crate::lyrics::online::{self, LyricProvider};
use crate::lyrics::parser;
use crate::AppState;

/// 格式标识：普通 LRC
pub const FORMAT_LRC: &str = "lrc";
/// 格式标识：逐字（卡拉OK）LRC
pub const FORMAT_LRC_WORD: &str = "lrc-word";
/// 格式标识：QRC（QQ 音乐）
pub const FORMAT_QRC: &str = "qrc";
/// 格式标识：YRC（网易云逐字）
pub const FORMAT_YRC: &str = "yrc";
/// 格式标识：KRC（酷狗，加密容器）
pub const FORMAT_KRC: &str = "krc";
/// 格式标识：SRT 字幕
pub const FORMAT_SRT: &str = "srt";
/// 格式标识：WebVTT 字幕
pub const FORMAT_VTT: &str = "vtt";
/// 格式标识：ASS / SSA 字幕
pub const FORMAT_ASS: &str = "ass";
/// 格式标识：音频内嵌标签
pub const FORMAT_EMBEDDED: &str = "embedded";
/// 格式标识：未识别（含无时间轴的纯文本）
pub const FORMAT_UNKNOWN: &str = "unknown";

// ---- 数据契约（serde camelCase）----

/// 逐字片段：一次高亮的文字区间
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricSegment {
    /// 片段文本
    pub text: String,
    /// 片段起始时间（毫秒，绝对时间轴，未叠加 offset）
    pub timestamp_ms: i64,
    /// 片段持续时长（毫秒）；无法判定时为 `null`
    pub duration_ms: Option<i64>,
}

/// 单行歌词（含可选的逐字片段）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RichLyricLine {
    /// 行起始时间（毫秒）
    pub timestamp_ms: i64,
    /// 行结束时间（毫秒）；LRC 这类无结束标记的格式为 `null`
    pub end_timestamp_ms: Option<i64>,
    /// 整行文本（逐字格式下为各片段拼接结果）
    pub text: String,
    /// 逐字片段；非逐字格式为 `null`
    pub segments: Option<Vec<LyricSegment>>,
}

/// 命令返回的歌词结果（前端唯一消费入口）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricResult {
    /// 命中的格式标识，见 `FORMAT_*` 常量
    pub format: String,
    /// 歌词行（按时间升序）
    pub lines: Vec<RichLyricLine>,
    /// 文件内 `[offset:±ms]` 声明的偏移；前端按此叠加校正
    pub offset_ms: i64,
    /// 是否为加密格式（KRC / 加密 YRC / 加密 QRC）；点播时会重新按加密处理，
    /// `null` 与原先一致无变化
    pub encrypted: Option<bool>,
    /// 解析/取词失败原因（如「无歌词」「需解密」）；成功时为 `null`
    pub error: Option<String>,
}

fn encrypted_result(format: &str, reason: &str) -> LyricResult {
    LyricResult {
        format: format.to_string(),
        lines: Vec::new(),
        offset_ms: 0,
        encrypted: Some(true),
        error: Some(reason.to_string()),
    }
}

fn unknown_result(reason: &str) -> LyricResult {
    LyricResult {
        format: FORMAT_UNKNOWN.to_string(),
        lines: Vec::new(),
        offset_ms: 0,
        encrypted: None,
        error: Some(reason.to_string()),
    }
}

fn build_result(format: &str, parsed: ParsedLines) -> LyricResult {
    LyricResult {
        format: format.to_string(),
        lines: parsed.lines,
        offset_ms: parsed.offset_ms,
        encrypted: None,
        error: None,
    }
}

// ---- 编码探测 ----

/// 歌词字节流编码探测并解码。
///
/// 探测顺序：
/// 1. 空字节 → 空串（`utf-8`）；
/// 2. UTF-8 BOM（`EF BB BF`）→ 去 BOM 后 UTF-8；
/// 3. UTF-16LE BOM（`FF FE`）/ UTF-16BE BOM（`FE FF`）→ 去 BOM 后按对应端序解码；
/// 4. 严格 UTF-8 校验通过 → UTF-8；
/// 5. 其余（中文 .lrc 常见的 GBK/GB18030）→ GB18030 解码。
///
/// 返回 `(解码文本, 编码标识)`，编码标识仅用于诊断，不进契约。
pub fn decode_lyrics_bytes(bytes: &[u8]) -> (String, &'static str) {
    if bytes.is_empty() {
        return (String::new(), "utf-8");
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return (
            String::from_utf8_lossy(&bytes[3..]).into_owned(),
            "utf-8",
        );
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (text, _) = encoding_rs::UTF_16LE.decode_with_bom_removal(&bytes[2..]);
        return (text.into_owned(), "utf-16le");
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (text, _) = encoding_rs::UTF_16BE.decode_with_bom_removal(&bytes[2..]);
        return (text.into_owned(), "utf-16be");
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return (text.to_string(), "utf-8");
    }
    let (text, _) = encoding_rs::GB18030.decode_without_bom_handling(bytes);
    (text.into_owned(), "gb18030")
}

// ---- 格式识别 ----

/// KRC 是二进制容器，魔数为文件头含 `krc`：在解码前按原始字节判定
fn looks_like_krc(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(16)];
    head.windows(3).any(|w| w.eq_ignore_ascii_case(b"krc"))
}

/// 明文 YRC 行头：`[起始毫秒,持续毫秒]`
fn looks_like_yrc(text: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?m)^\s*\[\s*\d+\s*,\s*\d+\s*\]").expect("YRC 行头识别正则应当有效")
    });
    re.is_match(text)
}

/// 加密 YRC 特征：头部为 `[` + 长 hex 密文行，或带 kana / roma 加密标识
fn yrc_looks_encrypted(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("kana") || lower.contains("roma") {
        return true;
    }
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()).take(3) {
        let Some(inner) = line.strip_prefix('[').and_then(|s| s.split(']').next()) else {
            continue;
        };
        let compact: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.len() >= 32 && compact.chars().all(|c| c.is_ascii_hexdigit()) {
            return true;
        }
    }
    false
}

fn looks_like_qrc(text: &str) -> bool {
    text.contains("<LyricInfo") || text.contains("<QrcInfos") || text.contains("<Lyric_")
}

/// 指定格式标识解析（`format_hint` 命中时优先走这里）
fn parse_as(text: &str, key: &str) -> Option<LyricResult> {
    match key {
        // KRC 只识别不解密
        FORMAT_KRC => Some(encrypted_result(
            FORMAT_KRC,
            "需解密：KRC 为加密/压缩容器，当前未实现解密",
        )),
        FORMAT_YRC => {
            if yrc_looks_encrypted(text) {
                return Some(encrypted_result(
                    FORMAT_YRC,
                    "需解密：YRC 歌词内容已加密",
                ));
            }
            formats::parse_yrc(text).map(|p| build_result(FORMAT_YRC, p))
        }
        FORMAT_QRC => formats::parse_qrc(text).map(|p| build_result(FORMAT_QRC, p)).or_else(|| {
            looks_like_qrc(text).then(|| {
                encrypted_result(FORMAT_QRC, "需解密：QRC 歌词内容已加密")
            })
        }),
        FORMAT_ASS => formats::parse_ass(text).map(|p| build_result(FORMAT_ASS, p)),
        FORMAT_SRT => formats::parse_srt(text).map(|p| build_result(FORMAT_SRT, p)),
        FORMAT_VTT => formats::parse_vtt(text).map(|p| build_result(FORMAT_VTT, p)),
        FORMAT_LRC_WORD => formats::parse_lrc_word(text).map(|p| build_result(FORMAT_LRC_WORD, p)),
        FORMAT_LRC => formats::parse_lrc(text).map(|p| build_result(FORMAT_LRC, p)),
        // 纯文本无时间轴不构成「同步歌词」
        _ => None,
    }
}

/// 无 hint 时的自动识别：KRC → YRC → QRC → ASS → SRT → VTT → 逐字 LRC → LRC
fn auto_parse(text: &str) -> Option<LyricResult> {
    if looks_like_yrc(text) {
        if yrc_looks_encrypted(text) {
            return Some(encrypted_result(
                FORMAT_YRC,
                "需解密：YRC 歌词内容已加密",
            ));
        }
        if let Some(parsed) = formats::parse_yrc(text) {
            return Some(build_result(FORMAT_YRC, parsed));
        }
    }
    if looks_like_qrc(text) {
        if let Some(parsed) = formats::parse_qrc(text) {
            return Some(build_result(FORMAT_QRC, parsed));
        }
        return Some(encrypted_result(
            FORMAT_QRC,
            "需解密：QRC 歌词内容已加密",
        ));
    }
    if text.contains("Dialogue:") && (text.contains("[Events]") || text.contains("[Script Info]")) {
        if let Some(parsed) = formats::parse_ass(text) {
            return Some(build_result(FORMAT_ASS, parsed));
        }
    }
    if text.contains("WEBVTT") {
        if let Some(parsed) = formats::parse_vtt(text) {
            return Some(build_result(FORMAT_VTT, parsed));
        }
    }
    if text.contains("-->") {
        if let Some(parsed) = formats::parse_srt(text) {
            return Some(build_result(FORMAT_SRT, parsed));
        }
    }
    if let Some(parsed) = formats::parse_lrc_word(text) {
        return Some(build_result(FORMAT_LRC_WORD, parsed));
    }
    if let Some(parsed) = formats::parse_lrc(text) {
        return Some(build_result(FORMAT_LRC, parsed));
    }
    None
}

// ---- 对外解析入口 ----

/// 解析歌词字节流为 `LyricResult`。
///
/// `format_hint` 为来源扩展名/格式标识（如边车文件的 `lrc` / `qrc` / `yrc` / `srt`），
/// 命中时优先按该格式解析；失败后自动识别兜底，全部失败返回 `unknown`。
pub fn parse_rich(bytes: &[u8], format_hint: Option<&str>) -> LyricResult {
    if looks_like_krc(bytes) {
        return encrypted_result(FORMAT_KRC, "需解密：KRC 为加密/压缩容器，当前未实现解密");
    }
    let (text, _encoding) = decode_lyrics_bytes(bytes);
    if text.trim().is_empty() {
        return unknown_result("歌词内容为空");
    }
    if let Some(hint) = format_hint {
        let key = hint.trim().to_ascii_lowercase();
        if !key.is_empty() {
            if let Some(result) = parse_as(&text, &key) {
                return result;
            }
        }
    }
    if let Some(result) = auto_parse(&text) {
        return result;
    }
    unknown_result("无法识别的歌词格式")
}

/// 解析音频内嵌歌词标签（ID3v2 USLT / FLAC LYRICS 等）。
///
/// 内部按 LRC（含逐字）解析，`format` 固定为 `embedded`；
/// 解析不出时间轴时 `lines` 为空、`format` 仍为 `embedded`。
pub fn parse_embedded(tag: &str) -> LyricResult {
    if tag.trim().is_empty() {
        return LyricResult {
            format: FORMAT_EMBEDDED.to_string(),
            lines: Vec::new(),
            offset_ms: 0,
            encrypted: None,
            error: Some("内嵌歌词为空"),
        };
    }
    let parsed = formats::parse_lrc_word(tag).or_else(|| formats::parse_lrc(tag));
    match parsed {
        Some(parsed) => LyricResult {
            format: FORMAT_EMBEDDED.to_string(),
            lines: parsed.lines,
            offset_ms: parsed.offset_ms,
            encrypted: None,
            error: None,
        },
        None => LyricResult {
            format: FORMAT_EMBEDDED.to_string(),
            lines: Vec::new(),
            offset_ms: 0,
            encrypted: None,
            error: Some("内嵌歌词无时间轴"),
        },
    }
}

// ---- 命令层 ----

/// 同名歌词边车：逐字格式优先（.qrc / .yrc / .ttml），回落 .lrc。
///
/// 与 `commands::lyrics::sidecar_path`（模块私有）保持同一优先级，
/// 此处独立实现以免改动既有命令模块。
fn sidecar_path_for(audio: &Path) -> PathBuf {
    for ext in ["qrc", "yrc", "ttml", "lrc"] {
        let candidate = audio.with_extension(ext);
        if candidate.is_file() {
            return candidate;
        }
    }
    audio.with_extension("lrc")
}

/// 读取音频内嵌歌词文本（Lyrics 标签，如 ID3v2 USLT 帧）
///
/// 与 `commands::lyrics::read_embedded_lyrics`（模块私有）等价，此处独立实现。
fn read_embedded_tag(path: &Path) -> Option<String> {
    use lofty::file::TaggedFileExt;
    use lofty::tag::ItemKey;

    let tagged = lofty::read_from_path(path).ok()?;
    let mut tags: Vec<&lofty::tag::Tag> = Vec::new();
    if let Some(primary) = tagged.primary_tag() {
        tags.push(primary);
    }
    tags.extend(tagged.tags().iter());
    for tag in tags {
        if let Some(text) = tag.get_string(&ItemKey::Lyrics) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn no_lyrics_result() -> LyricResult {
    unknown_result("无歌词")
}

/// 读取指定曲目的富格式歌词（阶段二新契约）。
///
/// 来源优先级与 `lyrics_load` 一致：内嵌标签 → 同名边车（qrc/yrc/ttml/lrc）→ 在线匹配。
/// 三个来源均取不到内容时返回 `format = "unknown"`、`error = "无歌词"`，而不是 `Err`。
#[tauri::command]
pub async fn lyrics_load_rich(
    state: State<'_, AppState>,
    track_id: String,
) -> Result<LyricResult, String> {
    // 取出所需数据后立即释放锁（不得跨 await 持锁）
    let (track, online_enabled, providers) = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = config.online.enabled
            && !config.online.provider.is_empty()
            && config.online.provider != "none";
        let mut providers: Vec<LyricProvider> = if config.online.lyrics_providers.is_empty() {
            LyricProvider::all().to_vec()
        } else {
            config
                .online
                .lyrics_providers
                .iter()
                .filter_map(|s| LyricProvider::parse(s))
                .collect()
        };
        if providers.is_empty() {
            providers = LyricProvider::all().to_vec();
        }
        (library.get_track(&track_id), enabled, providers)
    };
    let Some(track) = track else {
        return Ok(no_lyrics_result());
    };

    // Linux：曲库路径可能是非 UTF-8 文件名的容错编码（NTFS 场景），先还原真实路径
    #[cfg(target_os = "linux")]
    let audio_path = crate::library::scan_linux::resolve_path_str(&track.file_path);
    #[cfg(not(target_os = "linux"))]
    let audio_path = PathBuf::from(&track.file_path);

    let offsets_path = state.lyrics_offsets_path.clone();
    let local = {
        let audio_path = audio_path.clone();
        tauri::async_runtime::spawn_blocking(move || -> Option<LyricResult> {
            // 1. 内嵌标签
            if let Some(tag) = read_embedded_tag(&audio_path) {
                return Some(parse_embedded(&tag));
            }
            // 2. 同名边车（编码探测在 parse_rich 内统一处理）
            let sidecar = sidecar_path_for(&audio_path);
            let hint = sidecar
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_string());
            let Ok(bytes) = std::fs::read(&sidecar) else {
                return None;
            };
            if bytes.is_empty() {
                return None;
            }
            let result = parse_rich(&bytes, hint.as_deref());
            if result.lines.is_empty() && result.encrypted != Some(true) {
                return None;
            }
            Some(result)
        })
        .await
        .unwrap_or(None)
    };
    if let Some(mut result) = local {
        result.offset_ms = parser::get_offset(&offsets_path, &track_id);
        return Ok(result);
    }

    // 3. 在线匹配（默认关闭；与 lyrics_load 同样的双闸控制，不在此落盘边车）
    if online_enabled {
        let duration_ms = (track.duration * 1000.0) as u64;
        if let Some(content) =
            online::fetch_lyrics(&track.title, &track.artists, duration_ms, &providers).await
        {
            let mut result = parse_rich(content.as_bytes(), None);
            result.offset_ms = parser::get_offset(&offsets_path, &track_id);
            return Ok(result);
        }
    }

    Ok(no_lyrics_result())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 编码探测 ----

    #[test]
    fn decodes_utf8_bom() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice("[00:01.00]第一行".as_bytes());
        let (text, encoding) = decode_lyrics_bytes(&bytes);
        assert_eq!(encoding, "utf-8");
        assert_eq!(text, "[00:01.00]第一行");
    }

    #[test]
    fn decodes_utf16_le_bom() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "你好".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let (text, encoding) = decode_lyrics_bytes(&bytes);
        assert_eq!(encoding, "utf-16le");
        assert_eq!(text, "你好");
    }

    #[test]
    fn decodes_utf16_be_bom() {
        let mut bytes = vec![0xFE, 0xFF];
        for unit in "你好".encode_utf16() {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        let (text, encoding) = decode_lyrics_bytes(&bytes);
        assert_eq!(encoding, "utf-16be");
        assert_eq!(text, "你好");
    }

    #[test]
    fn decodes_gb18030_when_not_utf8() {
        // GBK/GB18030 的「你好」
        let bytes = [0xC4u8, 0xE3, 0xBA, 0xC3];
        let (text, encoding) = decode_lyrics_bytes(&bytes);
        assert_eq!(encoding, "gb18030");
        assert_eq!(text, "你好");
    }

    #[test]
    fn decodes_plain_utf8_without_bom() {
        let (text, encoding) = decode_lyrics_bytes("[00:01.00]hello".as_bytes());
        assert_eq!(encoding, "utf-8");
        assert_eq!(text, "[00:01.00]hello");
    }

    #[test]
    fn empty_bytes_decode_to_empty_text() {
        let (text, encoding) = decode_lyrics_bytes(&[]);
        assert!(text.is_empty());
        assert_eq!(encoding, "utf-8");
    }

    // ---- LRC ----

    #[test]
    fn parses_plain_lrc_with_offset() {
        let content = "[ti:测试]\n[offset:-500]\n[00:01.00]第一行\n[00:02.50]第二行\n";
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_LRC);
        assert_eq!(result.lines.len(), 2);
        assert_eq!(result.lines[0].timestamp_ms, 1_000);
        assert_eq!(result.lines[0].text, "第一行");
        assert_eq!(result.lines[1].timestamp_ms, 2_500);
        assert_eq!(result.offset_ms, -500);
        assert!(result.lines[0].segments.is_none());
        assert!(result.error.is_none());
    }

    #[test]
    fn lrc_multi_timestamp_line_yields_multiple_lines() {
        let content = "[00:01.00][00:05.00]重复句";
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.lines.len(), 2);
        assert_eq!(result.lines[0].timestamp_ms, 1_000);
        assert_eq!(result.lines[1].timestamp_ms, 5_000);
        assert_eq!(result.lines[0].text, "重复句");
    }

    #[test]
    fn lrc_same_timestamp_lines_are_kept() {
        let content = "[00:01.00]原文\n[00:01.00]译文";
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.lines.len(), 2);
        assert_eq!(result.lines[0].text, "原文");
        assert_eq!(result.lines[1].text, "译文");
    }

    #[test]
    fn lrc_with_comma_separator_parses() {
        let content = "[00:01,50]逗号毫秒";
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_LRC);
        assert_eq!(result.lines[0].timestamp_ms, 1_500);
    }

    // ---- 逐字 LRC ----

    #[test]
    fn parses_word_timed_lrc() {
        let content = "[00:12.00]我<00:12.10>爱<00:12.60>你\n[00:14.00]再见";
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_LRC_WORD);
        assert_eq!(result.lines.len(), 2);
        let first = &result.lines[0];
        assert_eq!(first.text, "我爱你");
        assert_eq!(first.timestamp_ms, 12_000);
        let segments = first.segments.as_ref().expect("逐字行应带 segments");
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].text, "我");
        assert_eq!(segments[1].timestamp_ms, 12_100);
        assert_eq!(segments[1].duration_ms, Some(500));
        assert_eq!(segments[2].timestamp_ms, 12_600);
        // 第二行无逐字标签 → 回落为普通行
        assert!(result.lines[1].segments.is_none());
    }

    #[test]
    fn parses_karaoke_duration_lrc() {
        let content = "[00:12.00]我(1200)爱(800)你";
        let result = parse_rich(content.as_bytes(), Some("lrc"));
        assert_eq!(result.format, FORMAT_LRC_WORD);
        let line = &result.lines[0];
        assert_eq!(line.text, "我爱你");
        let segments = line.segments.as_ref().expect("卡拉OK 行应带 segments");
        assert_eq!(segments[0].duration_ms, Some(1_200));
        assert_eq!(segments[1].timestamp_ms, 13_200);
        assert_eq!(segments[1].duration_ms, Some(800));
        assert_eq!(line.end_timestamp_ms, Some(13_200));
    }

    // ---- QRC ----

    #[test]
    fn parses_plain_qrc() {
        let content = concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "<QrcInfos><LyricInfo LyricCount=\"1\"><Lyric_1 LyricType=\"1\" LyricContent=\"",
            "[00:12.34]我(12340,200)爱(12540,150)你(12690,310)\n[00:16.00]再见(16000,400)\"/>\n",
            "</LyricInfo></QrcInfos>"
        );
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_QRC);
        assert_eq!(result.lines.len(), 2);
        assert_eq!(result.lines[0].text, "我爱你");
        assert_eq!(result.lines[0].timestamp_ms, 12_340);
        let segments = result.lines[0].segments.as_ref().expect("QRC 应带 segments");
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[1].timestamp_ms, 12_540);
        assert_eq!(segments[1].duration_ms, Some(150));
        assert_eq!(result.lines[0].end_timestamp_ms, Some(13_000));
        assert!(result.encrypted.is_none());
    }

    #[test]
    fn encrypted_qrc_is_flagged_not_parsed() {
        let content = "<QrcInfos><LyricInfo LyricCount=\"1\"/>0A1B2C3D4E5F</QrcInfos>";
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_QRC);
        assert!(result.lines.is_empty());
        assert_eq!(result.encrypted, Some(true));
        assert!(result.error.is_some());
    }

    // ---- YRC ----

    #[test]
    fn parses_plain_yrc() {
        let content = concat!(
            "[ti:测试]\n",
            "[12000,1500](12000,200,0)我(12200,150,0)爱(12350,250,0)你\n",
            "[16000,800](16000,400,0)再见"
        );
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_YRC);
        assert_eq!(result.lines.len(), 2);
        assert_eq!(result.lines[0].timestamp_ms, 12_000);
        assert_eq!(result.lines[0].text, "我爱你");
        let segments = result.lines[0].segments.as_ref().expect("YRC 应带 segments");
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[1].timestamp_ms, 12_200);
        assert_eq!(segments[1].duration_ms, Some(150));
        assert_eq!(result.lines[1].text, "再见");
    }

    #[test]
    fn encrypted_yrc_is_flagged_not_parsed() {
        let content = "[0,1000]\n[1A2B3C4D5E6F7A8B9C0D1E2F3A4B5C6D]";
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_YRC);
        assert!(result.lines.is_empty());
        assert_eq!(result.encrypted, Some(true));
    }

    // ---- KRC ----

    #[test]
    fn krc_magic_is_flagged_as_encrypted() {
        let mut bytes = b"krc1".to_vec();
        bytes.extend_from_slice(&[0x00, 0x01, 0x02, 0x03]);
        let result = parse_rich(&bytes, None);
        assert_eq!(result.format, FORMAT_KRC);
        assert!(result.lines.is_empty());
        assert_eq!(result.encrypted, Some(true));
        assert!(result.error.is_some());
    }

    // ---- SRT / VTT / ASS ----

    #[test]
    fn parses_srt() {
        let content = concat!(
            "1\n00:00:12,340 --> 00:00:15,000\n第一行<i>斜体</i>\n\n",
            "2\n00:00:16,000 --> 00:00:18,500\n第二行\n"
        );
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_SRT);
        assert_eq!(result.lines.len(), 2);
        assert_eq!(result.lines[0].timestamp_ms, 12_340);
        assert_eq!(result.lines[0].end_timestamp_ms, Some(15_000));
        assert_eq!(result.lines[0].text, "第一行斜体");
        assert_eq!(result.lines[1].text, "第二行");
    }

    #[test]
    fn parses_vtt_with_short_timecode() {
        let content = "WEBVTT\n\n00:12.340 --> 00:15.000\n第一行\n\n00:16.000 --> 00:18.000\n第二行\n";
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_VTT);
        assert_eq!(result.lines.len(), 2);
        assert_eq!(result.lines[0].timestamp_ms, 12_340);
        assert_eq!(result.lines[1].timestamp_ms, 16_000);
    }

    #[test]
    fn parses_ass_dialogue() {
        let content = concat!(
            "[Script Info]\nScriptType: v4.00+\n\n",
            "[Events]\n",
            "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            "Dialogue: 0,0:00:12.34,0:00:15.00,Default,,0,0,0,,{\\an8}第一行\\N续行\n",
            "Comment: 0,0:00:20.00,0:00:21.00,Default,,0,0,0,,注释不应出现\n"
        );
        let result = parse_rich(content.as_bytes(), None);
        assert_eq!(result.format, FORMAT_ASS);
        assert_eq!(result.lines.len(), 1);
        assert_eq!(result.lines[0].timestamp_ms, 12_340);
        assert_eq!(result.lines[0].end_timestamp_ms, Some(15_000));
        assert_eq!(result.lines[0].text, "第一行 续行");
    }

    // ---- 兜底 ----

    #[test]
    fn plain_text_without_timeline_is_unknown() {
        let result = parse_rich("一段没有时间轴的纯文本歌词".as_bytes(), None);
        assert_eq!(result.format, FORMAT_UNKNOWN);
        assert!(result.lines.is_empty());
        assert!(result.error.is_some());
    }

    #[test]
    fn empty_content_is_unknown() {
        let result = parse_rich(b"", None);
        assert_eq!(result.format, FORMAT_UNKNOWN);
        assert!(result.error.is_some());
    }

    #[test]
    fn format_hint_is_honoured() {
        // 内容同时像 LRC 与普通行；hint=ass 强行按 ASS 解析应失败并回落自动识别
        let content = "[00:01.00]第一行";
        let result = parse_rich(content.as_bytes(), Some("ass"));
        assert_eq!(result.format, FORMAT_LRC);
        assert_eq!(result.lines.len(), 1);
    }

    // ---- 内嵌标签 ----

    #[test]
    fn embedded_tag_uses_embedded_format() {
        let tag = "[ti:标题]\n[00:01.00]第一行\n[00:02.50]第二行";
        let result = parse_embedded(tag);
        assert_eq!(result.format, FORMAT_EMBEDDED);
        assert_eq!(result.lines.len(), 2);
        assert_eq!(result.lines[1].timestamp_ms, 2_500);
        assert!(result.error.is_none());
    }

    #[test]
    fn embedded_tag_without_timeline_keeps_embedded_format() {
        let result = parse_embedded("纯文本内嵌歌词");
        assert_eq!(result.format, FORMAT_EMBEDDED);
        assert!(result.lines.is_empty());
        assert!(result.error.is_some());
    }

    // ---- 契约序列化 ----

    #[test]
    fn contract_is_camel_case_json() {
        let result = LyricResult {
            format: FORMAT_LRC.to_string(),
            lines: vec![RichLyricLine {
                timestamp_ms: 1_000,
                end_timestamp_ms: Some(2_000),
                text: "第一行".to_string(),
                segments: Some(vec![LyricSegment {
                    text: "第一行".to_string(),
                    timestamp_ms: 1_000,
                    duration_ms: Some(500),
                }]),
            }],
            offset_ms: -200,
            encrypted: None,
            error: None,
        };
        let json = serde_json::to_string(&result).expect("序列化应当成功");
        assert!(json.contains("\"offsetMs\":-200"), "实际: {json}");
        assert!(json.contains("\"timestampMs\":1000"));
        assert!(json.contains("\"endTimestampMs\":2000"));
        assert!(json.contains("\"durationMs\":500"));
        assert!(json.contains("\"segments\":["));
    }
}
