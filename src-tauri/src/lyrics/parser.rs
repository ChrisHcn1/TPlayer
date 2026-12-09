//! 歌词解析：LRC 时间轴解析 + 用户手动偏移的持久化
//!
//! LRC 解析要点：
//!   - 支持一行多个时间标签（`[00:01.00][00:05.00]重复句` 展开为多行）；
//!   - 支持分/秒/小数的常见写法（`[mm:ss]` `[mm:ss.xx]` `[mm:ss.xxx]`）；
//!   - 元数据行（`[ti:]` `[ar:]` 等）跳过，其中 `[offset:±ms]` 应用到全部时间轴
//!     （惯例：正偏移使歌词提前，即有效时间 = 标签时间 − offset）；
//!   - 相邻两行时间相同（合并式双语 LRC）时，后一行作为前一行的翻译；
//!   - 全文无任何时间标签时按纯文本歌词处理（synced = false）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

/// LRC 头部元数据标签正则（`[ar:...]` / `[offset:...]` 等）：编译一次后全局复用。
///
/// 性能：原实现每次解析都重新编译正则（正则编译是 LRC 解析里最贵的固定开销），
/// 现改为 `OnceLock` 静态缓存，多次解析零编译开销。
fn meta_tag_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"^\s*\[\s*([a-zA-Z#]+)\s*:(.*?)\]\s*$")
            .expect("LRC 元数据标签正则应当有效")
    })
}

/// LRC 时间标签正则（`[mm:ss]` / `[mm:ss.xx]` / `[mm:ss.xxx]`）：编译一次后全局复用。
fn time_tag_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"\[\s*(\d+)\s*:\s*(\d+(?:[.,]\d+)?)\s*\]")
            .expect("LRC 时间标签正则应当有效")
    })
}

/// QRC 逐字标签正则（`<mm:ss.xx>`）：编译一次后全局复用。
fn qrc_word_tag_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"<\s*(\d+)\s*:\s*(\d+(?:[.,]\d+)?)\s*>")
            .expect("QRC 逐字标签正则应当有效")
    })
}

/// TTML `<p>` / `<span>` 的 begin 时间：`hh:mm:ss.mmm` / `mm:ss.mmm` / `ss.mmm`
fn ttml_begin_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r#"\bbegin\s*=\s*"([^"]+)""#)
            .expect("TTML begin 正则应当有效")
    })
}

/// TTML `<p>...</p>` 块：`(?s)` 让 `.` 跨行匹配
fn ttml_p_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?s)<p\b([^>]*)>(.*?)</p>")
            .expect("TTML p 正则应当有效")
    })
}

/// TTML `<span>...</span>` 块（逐字）
fn ttml_span_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?s)<span\b([^>]*)>(.*?)</span>")
            .expect("TTML span 正则应当有效")
    })
}

/// 任意 XML 标签（用于从 TTML 块中提取纯文本）
fn ttml_tag_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"<[^>]+>").expect("TTML 标签正则应当有效")
    })
}

/// 歌词数据结构（与前端 types/lyrics.ts 对应）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lyrics {
    #[serde(rename = "trackId")]
    pub track_id: String,
    pub source: LyricsSource,
    pub synced: bool,
    pub lines: Vec<LyricsLine>,
    #[serde(rename = "offsetMs")]
    pub offset_ms: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LyricsSource {
    Embedded,
    Sidecar,
    Online,
    Manual,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsLine {
    #[serde(rename = "timeMs")]
    pub time_ms: u64,
    pub text: String,
    pub translation: Option<String>,
    /// QRC 逐字时间轴；空表示普通 LRC 行（JSON 中省略该字段）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<LyricWord>,
}

/// QRC 单个字/词的时间点（与前端 types/lyrics.ts 对应）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricWord {
    #[serde(rename = "timeMs")]
    pub time_ms: u64,
    pub text: String,
}

/// 边车歌词元数据（LRC 头部 `[ar:]/[al:]/[ti:]/[au:]/[by:]` 标签解析结果）。
///
/// 用于「歌词元数据补全」实验室功能：当曲库的艺术家/专辑为占位（未知艺术家/未知专辑）时，
/// 从同名 `.lrc` 边车里提取真实信息回填。仅提取标签、不解析时间轴（见 `parse`）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SidecarMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// 解析 LRC 头部的元数据标签（不解析时间轴）。
/// 覆盖常见字段：`ar`=艺术家、`al`=专辑、`ti`=标题、`au`=作者、`by`=制作者；
/// 大小写不敏感，空值忽略；其余标签（如 `offset`）忽略。
pub fn parse_sidecar_metadata(content: &str) -> SidecarMeta {
    let meta_re = meta_tag_re();
    let mut meta = SidecarMeta::default();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(cap) = meta_re.captures(line) {
            let key = cap[1].to_ascii_lowercase();
            let value = cap[2].trim().to_string();
            if value.is_empty() {
                continue;
            }
            match key.as_str() {
                "ar" => meta.artist = Some(value),
                "al" => meta.album = Some(value),
                "ti" => meta.title = Some(value),
                "au" => meta.author = Some(value),
                "by" => meta.by = Some(value),
                _ => {}
            }
        }
    }
    meta
}

/// 时间标签：`[mm:ss]` `[mm:ss.xx]` `[mm:ss.xxx]`（小数按秒的小数部分解释）
fn time_tag_ms(minutes: &str, seconds: &str) -> Option<u64> {
    let m = minutes.trim().parse::<u64>().ok()?;
    let s = seconds.trim().parse::<f64>().ok()?;
    Some(((m as f64 * 60.0 + s) * 1000.0) as u64)
}

/// 解析 LRC 文本为歌词行；无任何时间标签时返回 None（调用方按纯文本处理）
fn parse_timed_lines(content: &str) -> Option<(Vec<LyricsLine>, i64)> {
    let re = time_tag_re();
    let meta_re = meta_tag_re();

    let mut offset_ms: i64 = 0;
    let mut lines: Vec<LyricsLine> = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        let matches: Vec<_> = re.captures_iter(line).collect();
        if matches.is_empty() {
            // 元数据行：仅处理 offset
            if let Some(cap) = meta_re.captures(line) {
                if cap[1].eq_ignore_ascii_case("offset") {
                    if let Ok(v) = cap[2].trim().parse::<i64>() {
                        offset_ms = v;
                    }
                }
            }
            continue;
        }

        // 去掉所有 [...] 标签后的歌词文本
        let text = re.replace_all(line, "").trim().to_string();
        for cap in matches {
            let Some(ms) = time_tag_ms(&cap[1], &cap[2].replace(',', ".")) else {
                continue;
            };
            lines.push(LyricsLine {
                time_ms: ms,
                text: text.clone(),
                translation: None,
                words: Vec::new(),
            });
        }
    }

    if lines.is_empty() {
        return None;
    }

    // 应用 LRC 自带偏移（正偏移 = 歌词提前）
    if offset_ms != 0 {
        for l in &mut lines {
            let adjusted = l.time_ms as i64 - offset_ms;
            l.time_ms = adjusted.max(0) as u64;
        }
    }

    // 稳定排序后合并同时间行：第二行作为翻译
    lines.sort_by_key(|l| l.time_ms);
    let mut merged: Vec<LyricsLine> = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(last) = merged.last_mut() {
            if last.time_ms == line.time_ms && !line.text.is_empty() && last.translation.is_none()
            {
                last.translation = Some(line.text);
                continue;
            }
        }
        merged.push(line);
    }

    Some((merged, offset_ms))
}

/// 解析 QRC 逐字歌词：`<mm:ss.xx>字<mm:ss.xx>词`，行首 `[mm:ss.xx]` 为整行起点。
/// 返回 None 表示内容里没有逐字标签（调用方回落到普通 LRC 解析）。
fn parse_qrc_lines(content: &str) -> Option<(Vec<LyricsLine>, i64)> {
    let word_re = qrc_word_tag_re();
    let time_re = time_tag_re();
    let meta_re = meta_tag_re();
    let mut offset_ms: i64 = 0;
    let mut lines: Vec<LyricsLine> = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(cap) = meta_re.captures(line) {
            if cap[1].eq_ignore_ascii_case("offset") {
                if let Ok(v) = cap[2].trim().parse::<i64>() {
                    offset_ms = v;
                }
            }
            continue;
        }
        // 先去掉 [mm:ss.xx] 行标签，剩下的就是纯逐字流（位置仍与原 cleaned 对齐）
        let cleaned = time_re.replace_all(line, "").to_string();
        let caps: Vec<_> = word_re.captures_iter(&cleaned).collect();
        if caps.is_empty() {
            continue;
        }

        let line_start_ms = time_re
            .captures(line)
            .and_then(|c| time_tag_ms(&c[1], &c[2].replace(',', ".")))
            .or_else(|| time_tag_ms(&caps[0][1], &caps[0][2].replace(',', ".")));
        let Some(line_start_ms) = line_start_ms else {
            continue;
        };

        let mut words: Vec<LyricWord> = Vec::new();
        // QRC 常见写法：行首时间后直接跟第一个字，再出现第一个 <...> 标签。
        // 这段前缀按整行起点计时，否则第一个字会丢失。
        let prefix = cleaned[..caps[0].get(0).map(|m| m.start()).unwrap_or(0)]
            .trim()
            .to_string();
        if !prefix.is_empty() {
            words.push(LyricWord {
                time_ms: line_start_ms,
                text: prefix,
            });
        }
        for (i, cap) in caps.iter().enumerate() {
            let whole = match cap.get(0) {
                Some(m) => m,
                None => continue,
            };
            let text_start = whole.end();
            let text_end = if i + 1 < caps.len() {
                caps[i + 1].get(0).map(|m| m.start()).unwrap_or(cleaned.len())
            } else {
                cleaned.len()
            };
            let text = cleaned[text_start..text_end].trim().to_string();
            if text.is_empty() {
                continue;
            }
            if let Some(ms) = time_tag_ms(&cap[1], &cap[2].replace(',', ".")) {
                words.push(LyricWord {
                    time_ms: ms,
                    text,
                });
            }
        }
        if words.is_empty() {
            continue;
        }
        let text = words.iter().map(|w| w.text.clone()).collect::<Vec<_>>().join("");
        lines.push(LyricsLine {
            time_ms: line_start_ms,
            text,
            translation: None,
            words,
        });
    }

    if lines.is_empty() {
        return None;
    }
    if offset_ms != 0 {
        for line in &mut lines {
            let adjusted = line.time_ms as i64 - offset_ms;
            line.time_ms = adjusted.max(0) as u64;
            for word in &mut line.words {
                let adjusted = word.time_ms as i64 - offset_ms;
                word.time_ms = adjusted.max(0) as u64;
            }
        }
    }
    lines.sort_by_key(|l| l.time_ms);
    Some((lines, offset_ms))
}

/// 解析 YRC 逐字歌词（网易云）：`<mm:ss.xx>` 改为方括号 `[mm:ss.xx]`，
/// 行首第一个标签为整行起点，后续标签标注每个字/词。
///
/// 与 LRC 的区分：一行中出现 2 个以上时间标签，且标签之间夹有文字。
/// 返回 None 表示没有 YRC 逐字标签。
fn parse_yrc_lines(content: &str) -> Option<(Vec<LyricsLine>, i64)> {
    let time_re = time_tag_re();
    let meta_re = meta_tag_re();
    let mut offset_ms: i64 = 0;
    let mut lines: Vec<LyricsLine> = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(cap) = meta_re.captures(line) {
            if cap[1].eq_ignore_ascii_case("offset") {
                if let Ok(v) = cap[2].trim().parse::<i64>() {
                    offset_ms = v;
                }
            }
            continue;
        }
        let caps: Vec<_> = time_re.captures_iter(line).collect();
        // LRC 一行可有多个时间标签表示重复句，但标签之间没有文字；YRC 要求至少一处夹字
        let has_interleaved_text = caps.windows(2).any(|w| {
            let a = w[0].get(0).map(|m| m.end()).unwrap_or(0);
            let b = w[1].get(0).map(|m| m.start()).unwrap_or(0);
            b > a && !line[a..b].trim().is_empty()
        });
        if caps.len() < 2 || !has_interleaved_text {
            continue;
        }
        let Some(line_start_ms) =
            time_tag_ms(&caps[0][1], &caps[0][2].replace(',', "."))
        else {
            continue;
        };
        // 行首标签之后的内容：字 + [时间] 交替，按标签切段
        let after_first = line[caps[0].get(0).map(|m| m.end()).unwrap_or(0)..].trim();
        let rest_caps: Vec<_> = time_re.captures_iter(after_first).collect();
        let prefix = after_first[..rest_caps
            .first()
            .and_then(|c| c.get(0))
            .map(|m| m.start())
            .unwrap_or(after_first.len())]
            .trim()
            .to_string();
        let mut words: Vec<LyricWord> = Vec::new();
        if !prefix.is_empty() {
            words.push(LyricWord {
                time_ms: line_start_ms,
                text: prefix,
            });
        }
        for (i, cap) in rest_caps.iter().enumerate() {
            let whole = match cap.get(0) {
                Some(m) => m,
                None => continue,
            };
            let text_start = whole.end();
            let text_end = if i + 1 < rest_caps.len() {
                rest_caps[i + 1]
                    .get(0)
                    .map(|m| m.start())
                    .unwrap_or(after_first.len())
            } else {
                after_first.len()
            };
            let text = after_first[text_start..text_end].trim().to_string();
            if text.is_empty() {
                continue;
            }
            if let Some(ms) = time_tag_ms(&cap[1], &cap[2].replace(',', ".")) {
                words.push(LyricWord {
                    time_ms: ms,
                    text,
                });
            }
        }
        if words.is_empty() {
            continue;
        }
        let text = words.iter().map(|w| w.text.clone()).collect::<Vec<_>>().join("");
        lines.push(LyricsLine {
            time_ms: line_start_ms,
            text,
            translation: None,
            words,
        });
    }

    if lines.is_empty() {
        return None;
    }
    if offset_ms != 0 {
        for line in &mut lines {
            let adjusted = line.time_ms as i64 - offset_ms;
            line.time_ms = adjusted.max(0) as u64;
            for word in &mut line.words {
                let adjusted = word.time_ms as i64 - offset_ms;
                word.time_ms = adjusted.max(0) as u64;
            }
        }
    }
    lines.sort_by_key(|l| l.time_ms);
    // 同时间第二行作为译文（与 LRC 约定一致）
    let mut merged: Vec<LyricsLine> = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(last) = merged.last_mut() {
            if last.time_ms == line.time_ms && line.words.is_empty() && last.translation.is_none() {
                last.translation = Some(line.text);
                continue;
            }
        }
        merged.push(line);
    }
    Some((merged, offset_ms))
}

/// TTML `begin` 时间字符串 → 毫秒。支持 `hh:mm:ss.mmm` / `mm:ss.mmm` / `ss.mmm`。
fn parse_ttml_time(value: &str) -> Option<u64> {
    let v = value.trim();
    let parts: Vec<&str> = v.split(':').collect();
    let parse_sec = |s: &str| -> Option<f64> {
        let cleaned = s.trim().replace(',', ".");
        cleaned.parse::<f64>().ok()
    };
    let seconds = match parts.len() {
        3 => {
            let h = parts[0].trim().parse::<u64>().ok()?;
            let m = parts[1].trim().parse::<u64>().ok()?;
            h as f64 * 3600.0 + m as f64 * 60.0 + parse_sec(parts[2])?
        }
        2 => parts[0].trim().parse::<u64>().ok()? as f64 * 60.0 + parse_sec(parts[1])?,
        1 => parse_sec(parts[0])?,
        _ => return None,
    };
    Some((seconds * 1000.0).max(0.0) as u64)
}

/// TTML 文本反转义（仅处理常见实体，避免引入 XML 依赖）
fn ttml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// 解析 TTML（Apple / 网易云常见子集）：`<p begin>` 为行，`<span begin>` 为逐字。
/// 同一 begin 的第二个 `<p>` 作为译文。无 `<p>` 时返回 None。
fn parse_ttml_lines(content: &str) -> Option<(Vec<LyricsLine>, i64)> {
    if !content.contains("<tt") {
        return None;
    }
    let mut lines: Vec<LyricsLine> = Vec::new();
    for cap in ttml_p_re().captures_iter(content) {
        let attrs = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let inner = cap.get(2).map(|m| m.as_str()).unwrap_or("");
        let Some(begin) = ttml_begin_re()
            .captures(attrs)
            .and_then(|c| parse_ttml_time(&c[1]))
        else {
            continue;
        };
        let mut words: Vec<LyricWord> = Vec::new();
        for span in ttml_span_re().captures_iter(inner) {
            let sattrs = span.get(1).map(|m| m.as_str()).unwrap_or("");
            let text = ttml_unescape(&ttml_tag_re().replace_all(
                span.get(2).map(|m| m.as_str()).unwrap_or(""),
                "",
            ))
            .trim()
            .to_string();
            if text.is_empty() {
                continue;
            }
            let word_time = ttml_begin_re()
                .captures(sattrs)
                .and_then(|c| parse_ttml_time(&c[1]))
                .unwrap_or(begin);
            words.push(LyricWord {
                time_ms: word_time,
                text,
            });
        }
        let text = if words.is_empty() {
            ttml_unescape(&ttml_tag_re().replace_all(inner, ""))
                .trim()
                .to_string()
        } else {
            words.iter().map(|w| w.text.clone()).collect::<Vec<_>>().join("")
        };
        if text.is_empty() {
            continue;
        }
        lines.push(LyricsLine {
            time_ms: begin,
            text,
            translation: None,
            words,
        });
    }
    if lines.is_empty() {
        return None;
    }
    lines.sort_by_key(|l| l.time_ms);
    let mut merged: Vec<LyricsLine> = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(last) = merged.last_mut() {
            if last.time_ms == line.time_ms && line.words.is_empty() && last.translation.is_none() {
                last.translation = Some(line.text);
                continue;
            }
        }
        merged.push(line);
    }
    Some((merged, 0))
}

/// 解析歌词内容（内嵌 / 边车 / 在线；TTML → QRC → YRC → LRC / 纯文本）
pub fn parse(track_id: &str, source: LyricsSource, content: &str) -> Lyrics {
    if let Some((lines, _)) = parse_ttml_lines(content) {
        return Lyrics {
            track_id: track_id.to_string(),
            source,
            synced: true,
            lines,
            offset_ms: 0,
        };
    }
    if let Some((lines, _)) = parse_qrc_lines(content) {
        return Lyrics {
            track_id: track_id.to_string(),
            source,
            synced: true,
            lines,
            offset_ms: 0,
        };
    }
    if let Some((lines, _)) = parse_yrc_lines(content) {
        return Lyrics {
            track_id: track_id.to_string(),
            source,
            synced: true,
            lines,
            offset_ms: 0,
        };
    }
    match parse_timed_lines(content) {
        Some((lines, _)) => Lyrics {
            track_id: track_id.to_string(),
            source,
            synced: true,
            lines,
            offset_ms: 0,
        },
        None => {
            // 纯文本歌词：无时间轴
            let lines = content
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .map(|text| LyricsLine {
                    time_ms: 0,
                    text: text.to_string(),
                    translation: None,
                    words: Vec::new(),
                })
                .collect();
            Lyrics {
                track_id: track_id.to_string(),
                source,
                synced: false,
                lines,
                offset_ms: 0,
            }
        }
    }
}

/// 毫秒 → LRC 时间标签字符串（[mm:ss.xx]）
pub fn format_lrc_time(ms: u64) -> String {
    let total_seconds = ms / 1000;
    let minutes = total_seconds / 60;
    let seconds = total_seconds % 60;
    let centis = (ms % 1000) / 10;
    format!("[{:02}:{:02}.{:02}]", minutes, seconds, centis)
}

// ---- 用户手动偏移（持久化到 lyrics_offsets.json）----

/// 偏移表内存缓存：`(文件路径, 偏移表)`；路径变化时自动重新加载。
///
/// 性能：原实现每次读 / 写偏移都全量读 + 解析 JSON 文件（IO 与解析开销随条目数
/// 线性增长）；现改为内存缓存——读偏移零磁盘 IO，写偏移只做一次序列化落盘。
/// 该文件由本模块独占写入，缓存与磁盘内容始终一致。
static OFFSETS_CACHE: OnceLock<Mutex<Option<(PathBuf, HashMap<String, i64>)>>> = OnceLock::new();

fn offsets_cell() -> &'static Mutex<Option<(PathBuf, HashMap<String, i64>)>> {
    OFFSETS_CACHE.get_or_init(|| Mutex::new(None))
}

/// 从磁盘加载偏移表；文件缺失/损坏返回空表
pub fn load_offsets(path: &Path) -> HashMap<String, i64> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|c| serde_json::from_str(&c).ok())
        .unwrap_or_default()
}

/// 取偏移（命中内存缓存，避免每次全量读盘）
pub fn get_offset(path: &Path, track_id: &str) -> i64 {
    let mut cell = offsets_cell().lock().unwrap_or_else(|e| e.into_inner());
    let stale = match cell.as_ref() {
        Some((p, _)) => p != path,
        None => true,
    };
    if stale {
        *cell = Some((path.to_path_buf(), load_offsets(path)));
    }
    cell.as_ref()
        .and_then(|(_, map)| map.get(track_id))
        .copied()
        .unwrap_or(0)
}

/// 写入单个曲目的偏移（内存改写 + 落盘；偏移为 0 时移除条目保持文件干净）
pub fn save_offset(path: &PathBuf, track_id: &str, offset_ms: i64) {
    let mut cell = offsets_cell().lock().unwrap_or_else(|e| e.into_inner());
    let stale = match cell.as_ref() {
        Some((p, _)) => p != path,
        None => true,
    };
    if stale {
        *cell = Some((path.to_path_buf(), load_offsets(path)));
    }
    let Some((_, offsets)) = cell.as_mut() else {
        return;
    };
    if offset_ms == 0 {
        offsets.remove(track_id);
    } else {
        offsets.insert(track_id.to_string(), offset_ms);
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(offsets) {
        let _ = std::fs::write(path, json);
    }
}

/// 清空全部偏移
pub fn clear_offsets(path: &PathBuf) {
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    // 同步失效内存缓存（下次访问重新从磁盘加载）
    let mut cell = offsets_cell().lock().unwrap_or_else(|e| e.into_inner());
    if matches!(cell.as_ref(), Some((p, _)) if p == path) {
        *cell = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qrc_word_timings() {
        let content = "[00:12.00]我<00:12.10>爱<00:12.60>你\n[00:14.00]<00:14.00>再<00:14.40>见";
        let lyrics = parse("t1", LyricsSource::Sidecar, content);
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[0].text, "我爱你");
        assert_eq!(lyrics.lines[0].words.len(), 3);
        assert_eq!(lyrics.lines[0].words[1].time_ms, 12_100);
        assert_eq!(lyrics.lines[0].words[2].text, "你");
        assert_eq!(lyrics.lines[1].words[0].time_ms, 14_000);
    }

    #[test]
    fn lrc_still_parses_without_words() {
        let lyrics = parse("t2", LyricsSource::Sidecar, "[00:01.00]第一行\n[00:02.50]第二行");
        assert_eq!(lyrics.lines.len(), 2);
        assert!(lyrics.lines.iter().all(|l| l.words.is_empty()));
        assert_eq!(lyrics.lines[1].time_ms, 2_500);
    }

    #[test]
    fn parses_yrc_word_timings() {
        let content = "[00:12.00]我[00:12.10]爱[00:12.60]你\n[00:14.00][00:14.00]再[00:14.40]见";
        let lyrics = parse("y1", LyricsSource::Sidecar, content);
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[0].text, "我爱你");
        assert_eq!(lyrics.lines[0].words.len(), 3);
        assert_eq!(lyrics.lines[0].words[1].time_ms, 12_100);
        assert_eq!(lyrics.lines[1].words[0].time_ms, 14_000);
    }

    #[test]
    fn yrc_does_not_misdetect_repeated_lrc_lines() {
        // 两个时间标签连续、中间无文字 → 是 LRC 重复句，不是 YRC 逐字
        let content = "[00:01.00][00:05.00]重复句";
        let lyrics = parse("y2", LyricsSource::Sidecar, content);
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines.len(), 2);
        assert!(lyrics.lines.iter().all(|l| l.words.is_empty()));
    }

    #[test]
    fn parses_ttml_lines_and_words() {
        let content = r#"<?xml version="1.0" encoding="utf-8"?>
<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
<p begin="00:00:12.000" end="00:00:13.500"><span begin="00:00:12.000">我</span><span begin="00:00:12.600">爱你</span></p>
<p begin="00:00:14.000">再见</p>
</div></body></tt>"#;
        let lyrics = parse("tt1", LyricsSource::Sidecar, content);
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[0].time_ms, 12_000);
        assert_eq!(lyrics.lines[0].text, "我爱你");
        assert_eq!(lyrics.lines[0].words.len(), 2);
        assert_eq!(lyrics.lines[0].words[1].time_ms, 12_600);
        assert_eq!(lyrics.lines[1].text, "再见");
    }

    #[test]
    fn ttml_time_formats() {
        assert_eq!(parse_ttml_time("00:01:02.500"), Some(62_500));
        assert_eq!(parse_ttml_time("01:00:02.500"), Some(3_602_500));
        assert_eq!(parse_ttml_time("01:02.250"), Some(62_250));
        assert_eq!(parse_ttml_time("12.5"), Some(12_500));
    }
}
