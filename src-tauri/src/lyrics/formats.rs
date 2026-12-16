//! 多格式歌词解析（阶段二 A 段）
//!
//! 每种格式一个独立函数，统一返回 `Option<ParsedLines>`：
//! `None` 表示「该文本不是这种格式，或解析不出任何有效行」，
//! 由 `rich::parse_rich` 负责按优先级依次尝试、最终回落 `unknown`。
//!
//! 与 `parser.rs` 的关系：本文件不复用 `parser.rs` 的私有实现（其 `parse` / offset
//! 持久化行为是回归红线，不得改动），只复用其公开的 `LyricSegment`-等价语义。
//! 逐字标签约定与 `parser.rs` 保持一致：**时间标签在前、文字在后**（`<00:12.10>爱`）。

use std::sync::OnceLock;

use regex::Regex;

use super::rich::{LyricSegment, RichLyricLine};

/// 单格式解析结果：歌词行 + 文本自带的 `[offset:±ms]` 偏移
#[derive(Debug, Clone, Default)]
pub struct ParsedLines {
    pub lines: Vec<RichLyricLine>,
    pub offset_ms: i64,
}

// ---- 正则（编译一次，全局复用）----

/// LRC / QRC 行首时间标签：`[mm:ss]` / `[mm:ss.xx]` / `[mm:ss.xxx]`
fn lrc_time_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\[\s*(\d{1,3})\s*:\s*(\d{1,2}(?:[.,]\d{1,3})?)\s*\]")
            .expect("LRC 时间标签正则应当有效")
    })
}

/// LRC 头部元数据标签：`[ti:]` / `[ar:]` / `[offset:±ms]`
fn meta_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*\[\s*([a-zA-Z#]+)\s*:(.*?)\]\s*$").expect("LRC 元数据标签正则应当有效")
    })
}

/// 逐字 LRC：行内 `<mm:ss.xx>` 标签
fn lrc_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"<\s*(\d{1,3})\s*:\s*(\d{1,2}(?:[.,]\d{1,3})?)\s*>")
            .expect("逐字 LRC 标签正则应当有效")
    })
}

/// 卡拉OK 时长写法：`字(1200)` / `字(80)`
fn karaoke_dur_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\(\s*(\d{1,6})\s*\)").expect("卡拉OK 时长正则应当有效"))
}

/// YRC 行头：`[起始毫秒,持续毫秒]`
fn yrc_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*\[(\d+)\s*,\s*(\d+)\]\s*(.*)$").expect("YRC 行头正则应当有效")
    })
}

/// YRC 逐字组：`(起始毫秒,持续毫秒,标志)`
fn yrc_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\(\s*(\d+)\s*,\s*(\d+)\s*,\s*\d+\s*\)").expect("YRC 逐字组正则应当有效")
    })
}

/// QRC 逐字组：`(起始毫秒,持续毫秒)`
fn qrc_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\(\s*(\d+)\s*,\s*(\d+)\s*\)").expect("QRC 逐字组正则应当有效")
    })
}

/// QRC 明文载荷：`LyricContent="..."`（`(?s)` 允许跨行）
fn qrc_content_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?s)LyricContent\s*=\s*"([^"]*)""#).expect("QRC 明文载荷正则应当有效")
    })
}

/// SRT / VTT 时间轴：`[HH:]MM:SS[,.]mmm --> [HH:]MM:SS[,.]mmm`
fn cue_timecode_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?:(\d{1,3}):)?(\d{1,2}):(\d{1,2})[.,](\d{1,3})\s*-->\s*(?:(\d{1,3}):)?(\d{1,2}):(\d{1,2})[.,](\d{1,3})",
        )
        .expect("SRT/VTT 时间轴正则应当有效")
    })
}

/// ASS 内联样式块 `{\...}` 与 HTML 标签（字幕文本清理用）
fn markup_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{[^}]*\}|<[^>]*>").expect("字幕标记正则应当有效"))
}

// ---- 通用小工具 ----

/// `mm`、`ss.xx` → 毫秒（小数按秒的小数部分解释，`12,34` 视同 `12.34`）
fn clock_ms(minutes: &str, seconds: &str) -> Option<i64> {
    let m = minutes.trim().parse::<f64>().ok()?;
    let s = seconds.trim().replace(',', ".");
    let s = s.parse::<f64>().ok()?;
    Some(((m * 60.0 + s) * 1000.0).round() as i64)
}

/// 字幕时间轴片段拼接：`[hh:]mm:ss[,.]fff` → 毫秒
fn cue_ms(hours: Option<&str>, minutes: &str, seconds: &str, frac: &str) -> Option<i64> {
    let h: i64 = match hours {
        Some(v) => v.trim().parse().ok()?,
        None => 0,
    };
    let m: i64 = minutes.trim().parse().ok()?;
    let s: i64 = seconds.trim().parse().ok()?;
    // 毫秒位不足 3 位时右补 0（`12,34` → 340ms）
    let padded = format!("{:0<3}", frac.trim());
    let ms: i64 = padded[..3].parse().ok()?;
    Some(((h * 3600 + m * 60 + s) * 1000) + ms)
}

/// ASS 时间：`H:MM:SS.cc`（厘秒）→ 毫秒
fn ass_ms(value: &str) -> Option<i64> {
    let v = value.trim();
    let parts: Vec<&str> = v.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: i64 = parts[0].trim().parse().ok()?;
    let m: i64 = parts[1].trim().parse().ok()?;
    let sec = parts[2].trim().replace(',', ".");
    let sec = sec.parse::<f64>().ok()?;
    Some((((h * 3600 + m * 60) as f64) + sec).mul_add(1000.0, 0.0) as i64)
}

/// 字幕文本清理：剥离 `{\...}` 样式与 HTML 标签，`\N` 换行替换为空格
fn clean_subtitle_text(text: &str) -> String {
    let no_markup = markup_re().replace_all(text, "");
    no_markup
        .replace("\\N", " ")
        .replace("\\n", " ")
        .trim()
        .to_string()
}

/// 用下一段起点补齐每段时长（最后一段保持未知）
fn fill_durations(segments: &mut [LyricSegment]) {
    for i in 0..segments.len().saturating_sub(1) {
        let next_start = segments[i + 1].timestamp_ms;
        let duration = (next_start - segments[i].timestamp_ms).max(0);
        segments[i].duration_ms = Some(duration);
    }
}

/// 用最后一段的起点 + 时长推导整行结束时间
fn line_end(segments: &[LyricSegment]) -> Option<i64> {
    let last = segments.last()?;
    last.duration_ms.map(|d| last.timestamp_ms + d)
}

/// 由逐字片段组装整行（文本 = 各片段拼接）
fn build_line(start: i64, segments: Vec<LyricSegment>) -> RichLyricLine {
    let text = segments
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join("");
    let end = line_end(&segments);
    RichLyricLine {
        timestamp_ms: start,
        end_timestamp_ms: end,
        text,
        segments: Some(segments),
    }
}

/// XML 实体反转义（QRC 明文载荷常见 `&apos;` / `&quot;` / `&amp;`）
fn unescape_xml(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

// ---- LRC ----

/// 解析普通 LRC / 增强 LRC。
///
/// 覆盖：`[mm:ss]` / `[mm:ss.xx]` / `[mm:ss.xxx]`；一行多时间戳（`[00:12.34][00:56.78]文本`
/// 产出两条 line）；`[offset:±n]` 写入 `offset_ms`；`[ti:][ar:][al:]` 等头部忽略；
/// 同时间戳多行（翻译行）各自保留为独立 line，不丢文本。
/// 时间戳保持原样不改写，偏移由前端按 `offsetMs` 叠加。
pub fn parse_lrc(content: &str) -> Option<ParsedLines> {
    let time_re = lrc_time_re();
    let meta_re = meta_tag_re();
    let mut out = ParsedLines::default();

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let caps: Vec<_> = time_re.captures_iter(line).collect();
        if caps.is_empty() {
            if let Some(cap) = meta_re.captures(line) {
                if cap[1].eq_ignore_ascii_case("offset") {
                    if let Ok(v) = cap[2].trim().replace('+', "").parse::<i64>() {
                        out.offset_ms = v;
                    }
                }
            }
            continue;
        }
        let text = time_re.replace_all(line, "").trim().to_string();
        if text.is_empty() {
            continue;
        }
        for cap in caps {
            if let Some(ms) = clock_ms(&cap[1], &cap[2]) {
                out.lines.push(RichLyricLine {
                    timestamp_ms: ms,
                    end_timestamp_ms: None,
                    text: text.clone(),
                    segments: None,
                });
            }
        }
    }

    if out.lines.is_empty() {
        return None;
    }
    out.lines.sort_by_key(|l| l.timestamp_ms);
    Some(out)
}

/// 行内逐字片段（`<mm:ss.xx>字` 写法）：标签在前、文字在后
fn segments_from_angle(body: &str, line_start: i64) -> Option<Vec<LyricSegment>> {
    let caps: Vec<_> = lrc_word_re().captures_iter(body).collect();
    if caps.is_empty() {
        return None;
    }
    let mut segments: Vec<LyricSegment> = Vec::new();
    // 首个标签之前的文字按整行起点计时（否则会丢字）
    let prefix_end = caps[0].get(0).map(|m| m.start()).unwrap_or(0);
    let prefix = body[..prefix_end].trim();
    if !prefix.is_empty() {
        segments.push(LyricSegment {
            text: prefix.to_string(),
            timestamp_ms: line_start,
            duration_ms: None,
        });
    }
    for (i, cap) in caps.iter().enumerate() {
        let Some(whole) = cap.get(0) else { continue };
        let text_end = if i + 1 < caps.len() {
            caps[i + 1]
                .get(0)
                .map(|m| m.start())
                .unwrap_or(body.len())
        } else {
            body.len()
        };
        let text = body[whole.end()..text_end].trim().to_string();
        if text.is_empty() {
            continue;
        }
        let Some(ms) = clock_ms(&cap[1], &cap[2]) else {
            continue;
        };
        segments.push(LyricSegment {
            text,
            timestamp_ms: ms,
            duration_ms: None,
        });
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments)
    }
}

/// 行内逐字片段（`字(1200)` 卡拉OK 写法）：文字在前、时长为括号内数值
///
/// 口径判定：数值 > 1000 视为毫秒，否则视为 1/100 秒（×10 转毫秒）。
fn segments_from_karaoke(body: &str, line_start: i64) -> Option<Vec<LyricSegment>> {
    let caps: Vec<_> = karaoke_dur_re().captures_iter(body).collect();
    if caps.len() < 2 {
        // 单个括号不足以判定为卡拉OK，避免误伤正常歌词里的 (1) 之类写法
        return None;
    }
    let mut segments: Vec<LyricSegment> = Vec::new();
    let mut cursor = line_start;
    let mut pos = 0usize;
    for cap in &caps {
        let Some(whole) = cap.get(0) else { continue };
        let text = body[pos..whole.start()].trim().to_string();
        pos = whole.end();
        let Ok(raw) = cap[1].parse::<i64>() else {
            continue;
        };
        let duration = if raw > 1000 { raw } else { raw * 10 };
        if text.is_empty() {
            cursor += duration;
            continue;
        }
        segments.push(LyricSegment {
            text,
            timestamp_ms: cursor,
            duration_ms: Some(duration),
        });
        cursor += duration;
    }
    let tail = body[pos..].trim();
    if !tail.is_empty() {
        segments.push(LyricSegment {
            text: tail.to_string(),
            timestamp_ms: cursor,
            duration_ms: None,
        });
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments)
    }
}

/// 解析逐字 LRC（卡拉OK）：行首 `[mm:ss.xx]` + 行内 `<mm:ss.xx>字` 或 `字(1200)`。
///
/// 有 segments 时 format 记为 `lrc-word`，并按下一段起点补 `durationMs`。
pub fn parse_lrc_word(content: &str) -> Option<ParsedLines> {
    let time_re = lrc_time_re();
    let meta_re = meta_tag_re();
    let mut out = ParsedLines::default();
    let mut saw_segments = false;

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let caps: Vec<_> = time_re.captures_iter(line).collect();
        if caps.is_empty() {
            if let Some(cap) = meta_re.captures(line) {
                if cap[1].eq_ignore_ascii_case("offset") {
                    if let Ok(v) = cap[2].trim().replace('+', "").parse::<i64>() {
                        out.offset_ms = v;
                    }
                }
            }
            continue;
        }
        let body = time_re.replace_all(line, "").to_string();
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        for cap in caps {
            let Some(line_start) = clock_ms(&cap[1], &cap[2]) else {
                continue;
            };
            let segments = segments_from_angle(body, line_start)
                .or_else(|| segments_from_karaoke(body, line_start));
            let Some(mut segments) = segments else {
                continue;
            };
            if segments.len() < 2 {
                // 单段等同于普通行，交回 parse_lrc 处理更稳
                continue;
            }
            saw_segments = true;
            fill_durations(&mut segments);
            out.lines.push(build_line(line_start, segments));
        }
    }

    if !saw_segments || out.lines.is_empty() {
        return None;
    }
    out.lines.sort_by_key(|l| l.timestamp_ms);
    Some(out)
}

// ---- QRC / YRC ----

/// 解析 QRC 明文体（`<LyricInfo>` + `LyricContent="[mm:ss.xx]字(start,dur)..."`）。
///
/// 只识别不解密：无 `LyricContent` 明文的由 `parse_rich` 判为 encrypted。
pub fn parse_qrc(content: &str) -> Option<ParsedLines> {
    let cap = qrc_content_re().captures(content)?;
    let body = unescape_xml(cap.get(1).map(|m| m.as_str()).unwrap_or(""));
    let time_re = lrc_time_re();
    let word_re = qrc_word_re();
    let mut out = ParsedLines::default();

    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Some(head) = time_re.captures(line) else {
            continue;
        };
        let Some(line_start) = clock_ms(&head[1], &head[2]) else {
            continue;
        };
        let rest = time_re.replace(line, "");
        let rest = rest.trim();
        let caps: Vec<_> = word_re.captures_iter(rest).collect();
        if caps.is_empty() {
            if !rest.is_empty() {
                out.lines.push(RichLyricLine {
                    timestamp_ms: line_start,
                    end_timestamp_ms: None,
                    text: rest.to_string(),
                    segments: None,
                });
            }
            continue;
        }
        let mut segments: Vec<LyricSegment> = Vec::new();
        let prefix_end = caps[0].get(0).map(|m| m.start()).unwrap_or(0);
        let prefix = rest[..prefix_end].trim();
        if !prefix.is_empty() {
            segments.push(LyricSegment {
                text: prefix.to_string(),
                timestamp_ms: line_start,
                duration_ms: None,
            });
        }
        for (i, cap) in caps.iter().enumerate() {
            let Some(whole) = cap.get(0) else { continue };
            let text_end = if i + 1 < caps.len() {
                caps[i + 1].get(0).map(|m| m.start()).unwrap_or(rest.len())
            } else {
                rest.len()
            };
            let text = rest[whole.end()..text_end].trim().to_string();
            if text.is_empty() {
                continue;
            }
            let w_start: i64 = cap[1].parse().unwrap_or(line_start);
            let w_dur: i64 = cap[2].parse().unwrap_or(0);
            segments.push(LyricSegment {
                text,
                timestamp_ms: w_start,
                duration_ms: if w_dur > 0 { Some(w_dur) } else { None },
            });
        }
        if segments.is_empty() {
            continue;
        }
        out.lines.push(build_line(line_start, segments));
    }

    if out.lines.is_empty() {
        return None;
    }
    out.lines.sort_by_key(|l| l.timestamp_ms);
    Some(out)
}

/// 解析明文 YRC 逐字歌词（网易云）：`[起始毫秒,持续毫秒](起始,持续,标志)字...`
pub fn parse_yrc(content: &str) -> Option<ParsedLines> {
    let line_re = yrc_line_re();
    let word_re = yrc_word_re();
    let mut out = ParsedLines::default();

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Some(head) = line_re.captures(line) else {
            continue;
        };
        let Ok(start) = head[1].parse::<i64>() else {
            continue;
        };
        let dur: i64 = head[2].parse().unwrap_or(0);
        let rest = head.get(3).map(|m| m.as_str()).unwrap_or("").trim();
        if rest.is_empty() {
            continue;
        }
        let caps: Vec<_> = word_re.captures_iter(rest).collect();
        if caps.is_empty() {
            out.lines.push(RichLyricLine {
                timestamp_ms: start,
                end_timestamp_ms: if dur > 0 { Some(start + dur) } else { None },
                text: rest.to_string(),
                segments: None,
            });
            continue;
        }
        let mut segments: Vec<LyricSegment> = Vec::new();
        let prefix_end = caps[0].get(0).map(|m| m.start()).unwrap_or(0);
        let prefix = rest[..prefix_end].trim();
        if !prefix.is_empty() {
            segments.push(LyricSegment {
                text: prefix.to_string(),
                timestamp_ms: start,
                duration_ms: None,
            });
        }
        for (i, cap) in caps.iter().enumerate() {
            let Some(whole) = cap.get(0) else { continue };
            let text_end = if i + 1 < caps.len() {
                caps[i + 1].get(0).map(|m| m.start()).unwrap_or(rest.len())
            } else {
                rest.len()
            };
            let text = rest[whole.end()..text_end].trim().to_string();
            if text.is_empty() {
                continue;
            }
            let w_start: i64 = cap[1].parse().unwrap_or(start);
            let w_dur: i64 = cap[2].parse().unwrap_or(0);
            segments.push(LyricSegment {
                text,
                timestamp_ms: w_start,
                duration_ms: if w_dur > 0 { Some(w_dur) } else { None },
            });
        }
        if segments.is_empty() {
            continue;
        }
        out.lines.push(build_line(start, segments));
    }

    if out.lines.is_empty() {
        return None;
    }
    out.lines.sort_by_key(|l| l.timestamp_ms);
    Some(out)
}

// ---- SRT / VTT ----

/// 冲刷当前累积的字幕块
fn flush_cue(
    current: &mut Option<(i64, i64)>,
    buffer: &mut Vec<String>,
    out: &mut ParsedLines,
) {
    if let Some((start, end)) = current.take() {
        let text = buffer.join(" ").trim().to_string();
        if !text.is_empty() {
            out.lines.push(RichLyricLine {
                timestamp_ms: start,
                end_timestamp_ms: Some(end),
                text,
                segments: None,
            });
        }
    }
    buffer.clear();
}

/// 解析 SRT / VTT 共用的 cue 结构（`时间轴 --> 时间轴` + 若干文本行）
fn parse_cues(content: &str) -> Option<ParsedLines> {
    let re = cue_timecode_re();
    let mut out = ParsedLines::default();
    let mut current: Option<(i64, i64)> = None;
    let mut buffer: Vec<String> = Vec::new();

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            flush_cue(&mut current, &mut buffer, &mut out);
            continue;
        }
        if let Some(cap) = re.captures(line) {
            flush_cue(&mut current, &mut buffer, &mut out);
            let start = cue_ms(
                cap.get(1).map(|m| m.as_str()),
                &cap[2],
                &cap[3],
                &cap[4],
            );
            let end = cue_ms(
                cap.get(5).map(|m| m.as_str()),
                &cap[6],
                &cap[7],
                &cap[8],
            );
            if let (Some(start), Some(end)) = (start, end) {
                current = Some((start, end));
            }
            continue;
        }
        // 序号行 / WEBVTT 头 / NOTE 块在无当前 cue 时自然被忽略
        if current.is_some() {
            let text = clean_subtitle_text(line);
            if !text.is_empty() {
                buffer.push(text);
            }
        }
    }
    flush_cue(&mut current, &mut buffer, &mut out);

    if out.lines.is_empty() {
        return None;
    }
    out.lines.sort_by_key(|l| l.timestamp_ms);
    Some(out)
}

/// 解析 SRT（`HH:MM:SS,mmm --> HH:MM:SS,mmm`，逗号毫秒；忽略序号行与空行）
pub fn parse_srt(content: &str) -> Option<ParsedLines> {
    if !content.contains("-->") {
        return None;
    }
    parse_cues(content)
}

/// 解析 WebVTT（`WEBVTT` 头；`HH:MM:SS.mmm` 或 `MM:SS.mmm`，点号毫秒）
pub fn parse_vtt(content: &str) -> Option<ParsedLines> {
    if !content.trim_start().starts_with("WEBVTT") && !content.contains("WEBVTT") {
        return None;
    }
    parse_cues(content)
}

// ---- ASS / SSA ----

/// 解析 ASS / SSA：仅取 `[Events]` 段内 `Dialogue:` 行。
///
/// 字段：第 2 个逗号字段为起始时间、第 3 个为结束时间（`H:MM:SS.cc`，厘秒→毫秒），
/// 第 10 个字段起为文本；剥离 `{\...}` 样式与 `\N` 换行；忽略 `Comment:` 与特效信息。
pub fn parse_ass(content: &str) -> Option<ParsedLines> {
    if !content.contains("Dialogue:") {
        return None;
    }
    let mut out = ParsedLines::default();
    let mut in_events = !content.contains("[Events]");

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_events = line.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        let Some(rest) = line
            .strip_prefix("Dialogue:")
            .or_else(|| {
                // 兼容不同大小写写法
                let lower = line.to_ascii_lowercase();
                lower.starts_with("dialogue:").then(|| &line["dialogue:".len()..])
            })
        else {
            continue;
        };
        let fields: Vec<&str> = rest.splitn(10, ',').collect();
        if fields.len() < 10 {
            continue;
        }
        let (Some(start), Some(end)) = (ass_ms(fields[1]), ass_ms(fields[2])) else {
            continue;
        };
        let text = clean_subtitle_text(fields[9]);
        if text.is_empty() {
            continue;
        }
        out.lines.push(RichLyricLine {
            timestamp_ms: start,
            end_timestamp_ms: Some(end),
            text,
            segments: None,
        });
    }

    if out.lines.is_empty() {
        return None;
    }
    out.lines.sort_by_key(|l| l.timestamp_ms);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_handles_two_and_three_decimal_digits() {
        assert_eq!(clock_ms("00", "12.34"), Some(12_340));
        assert_eq!(clock_ms("01", "02.345"), Some(62_345));
        assert_eq!(clock_ms("00", "05"), Some(5_000));
        assert_eq!(clock_ms("00", "05,5"), Some(5_500));
    }

    #[test]
    fn ass_time_is_centisecond_based() {
        assert_eq!(ass_ms("0:00:12.34"), Some(12_340));
        assert_eq!(ass_ms("1:02:03.05"), Some(3_723_050));
    }

    #[test]
    fn cue_fraction_is_right_padded() {
        assert_eq!(cue_ms(None, "00", "12", "34"), Some(12_340));
        assert_eq!(cue_ms(Some("01"), "00", "00", "5"), Some(3_600_500));
    }
}
